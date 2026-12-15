# Speed

Measured 2026-12-15 on one Windows 10 machine with 12 logical cores, file cache warm. Each time
is the best of 5 runs (2 for Khronos). All of nitpick's checks are on, including the per-vertex
checks that read every NORMAL, TANGENT and COLOR_0 value, so its reports match Khronos's
([PARITY.md](PARITY.md)).

Two sets of models:

- **Samples:** the 127 `.glb` files of glTF-Sample-Assets, 473 MB. One file, NodePerformanceTest
  (38 MB, of which 12.4 MB is JSON), is far heavier than the rest.
- **Kenney:** 500 small game assets, 13.5 MB in total. This is what most real use looks like.

## Command line against command line

Each tool gets the folder and validates every model in it, with no issue limit. Process start-up
is included.

| | nitpick, 1 thread | Khronos, 1 thread | nitpick, all cores | Khronos, all cores |
|---|---:|---:|---:|---:|
| Samples | 336 ms | 6,418 ms | 173 ms | 1,873 ms |
| Kenney | 95 ms | 2,471 ms | 29 ms | 704 ms |
| nitpick is faster by | 19× / 26× | | 11× / 24× | |

Both tools use all cores by default, so the last two columns are what a user sees. Khronos is
gltf_validator 2.0.0-dev.3.10, the official Windows build. One difference in the work done:
Khronos writes a `.report.json` file next to every model, while nitpick's reports went to a
discarded stdout.

Run-to-run noise on this machine is about ±7%.

## Where the time goes

In process, without start-up (`examples/bench.rs`):

| | 1 thread | 12 threads |
|---|---:|---:|
| Samples, validation only | 218–237 ms | 121–137 ms |
| Kenney, validation only | 18.6–19.7 ms | 4.2–5.5 ms |

On the samples, NodePerformanceTest takes about 105 ms on its own core, so the all-cores time
cannot drop below that: the other 126 files finish around it.

On Kenney, validation is the small part. Starting any process on this machine takes 8.5 ms, and
opening one file costs 65–80 µs (the antivirus check on open included), which for 500 files is
about 7 ms on 12 threads. That is roughly 15 ms no command-line tool here can avoid, out of
nitpick's 29 ms.

The other stages, measured on the 500 Kenney files:

| Stage | Time |
|---|---:|
| Walking the folder | 1.5 ms |
| Building and writing all 500 JSON reports | 1.8 ms |
| One MCP request, on top of the validation it runs | 8 µs (about 0.1 ms more with `--root`) |
| WASM in Node: copying files in, reading reports, `JSON.parse` | about 6 ms of 41 ms |

Validation in WASM is about 1.8× slower than native on small files (34 ms against 19 ms for the
500) and 1.25× on the large samples.

## What made it fast

Each found by profiling first:

1. **Typed scanning loops for accessor data.** The min/max and index checks run in loops
   specialised for each component type and count, so the compiler vectorises them. Index
   statistics are cached, because many primitives share one index buffer.
2. **`opt-level = 3` instead of `"s"`.** Twice as fast for a binary 40% bigger (about 815 KB
   now).
3. **An arena for the JSON tree.** Arrays and objects are bump-allocated in 256 KB chunks: a few
   hundred allocations instead of one per array or object (220,000 in the big file).
4. **A small-object allocator** (`src/fastalloc.rs`, in the CLI and the WASM build). The Windows
   heap costs about 80 ns per allocate and free; per-thread free lists cost a few. It also keeps
   released blocks of 2–256 KB, so arena chunks are not handed back to the OS and faulted in
   again.
5. **Lazy JSON pointers and messages.** A pointer string (`/meshes/3/...`) is built only when an
   issue is reported, and a per-vertex message only if the report will keep it. The extension
   walk keeps a stack of borrowed path segments instead of strings.
6. **Memory-mapped input** (`src/mmap.rs`, Windows, local disks). Only the pages validation
   touches are read: the JSON, the accessor data and image headers, less than half of the sample
   files' bytes.
7. **Several files at once.** The CLI validates files on all cores and prints the reports in the
   order given.
8. **A direct loop for the vertex checks.** Unit-length and color checks on float data read the
   buffer in place and skip the square root when the squared length is clearly inside Khronos's
   tolerance.
9. **Linear passes over the node tree.** Each node's root is found once, and the skin and
   skinned-mesh checks walk the tree once, so a 200,000-node skeleton takes 0.3 s.

## Reproduce

```
cargo build --release --examples
target/release/examples/bench <list.txt> 5          # list: one model path per line
nitpick --threads 1 --json --max-issues 0 <folder>   # vs: gltf_validator -h 1 -c unlimited.yaml <folder>
```

`unlimited.yaml` holds `max-issues: 0`, so Khronos reports every issue too.
