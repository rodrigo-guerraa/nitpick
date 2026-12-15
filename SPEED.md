# Speed

Measured on one Windows 10 machine with 12 logical cores, with the file cache warm. Each time is the
best of 5 runs (2 for Khronos). All of nitpick's checks are on, including the per-vertex data
checks that read every NORMAL, TANGENT and COLOR_0 value, so its reports match Khronos's
([PARITY.md](PARITY.md)). Adding those checks cost about 15% on the samples and nothing
measurable on Kenney.

Two sets of models:

- **Samples:** the 127 `.glb` files of glTF-Sample-Assets, 473 MB. One file, NodePerformanceTest
  (38 MB, of which 12.4 MB is JSON), is far heavier than the rest.
- **Kenney:** 500 small game assets, 13.5 MB in total. This is what most real use looks like.

## Results

### Command line against command line

Each tool gets the folder and validates every model in it. Process start-up is included.

| | nitpick, 1 thread | Khronos, 1 thread | nitpick, all cores | Khronos, all cores |
|---|---:|---:|---:|---:|
| Samples | 347 ms | 6,815 ms | 186 ms | 1,874 ms |
| Kenney | 95 ms | 2,383 ms | 28 ms | 746 ms |
| nitpick is faster by | 20× / 25× | | 10× / 27× | |

Both tools use all cores by default, so the last two columns are what a user sees. One
difference in the work done: Khronos writes a `.report.json` file next to every model, while
nitpick's reports went to a discarded stdout.

### nitpick against its own first version

These numbers come from the in-process harness (`examples/bench.rs`), the same one used for the
first version.

| | First version | Now, 1 thread | Now, 12 threads |
|---|---:|---:|---:|
| Samples, validation only | 1,175 ms | 217 ms (5.4×) | 133 ms (8.8×) |
| Samples, reading the files included | 1,464 ms | 334 ms (4.4×) | 169 ms (8.7×) |
| Kenney, validation only | 110 ms | 18.8 ms (5.9×) | 4.3 ms (26×) |
| Kenney, reading the files included | 212 ms | 105 ms (2.0×) | 16.1 ms (13×) |

The first version checked less: it had no per-vertex data checks and no extension validation.
The tables above were measured before the December 2026 review ([REVIEW.md](REVIEW.md)). After
its fixes (issue ordering, the resource list, Khronos's message text, 64-bit sizes) the same
harness reads 218–237 ms on the samples and 18.6–19.7 ms on Kenney, both inside the run-to-run
noise of this machine. The command-line timings were not repeated.

Other stages, measured on the 500 Kenney files: walking the folder takes 1.5 ms and writing all
500 JSON reports 1.8 ms, so validation and opening files are the whole cost. An MCP request
costs 8 µs more than the validation it runs (about 0.1 ms more with `--root`, for resolving the
path). In WASM (Node), copying the file in, reading the report and `JSON.parse` are about 6 ms of
41 ms; validation itself is about 1.8× slower than native on small files (34 ms against 19 ms)
and 1.25× on the large samples.
The single-thread "reading the files included" times are first runs in a fresh process, as the
first version's were. Repeat runs are faster (321 ms and 87 ms). The 12-thread times are the best
of 5.

## What made it faster

In the order found, each by profiling first:

1. **Typed scanning loops for accessor data.** The min/max and index checks were generic, one
   element at a time. They now run in loops specialised for each component type and count, so
   the compiler vectorises them. Index statistics are cached, because many primitives share one
   index buffer.
2. **`opt-level = 3` instead of `"s"`.** This made nitpick twice as fast and the binary 40% bigger
   (about 760 KB now, with all the checks).
3. **An arena for the JSON tree.** Arrays and objects are bump-allocated in 256 KB chunks, so the
   tree is built with a few hundred allocations instead of one per array or object (220,000 in the
big file), and freed at once.
4. **A small-object allocator** (`src/fastalloc.rs`, binaries only). The Windows heap costs about
   80 ns per allocate and free. This allocator keeps per-thread free lists and costs a few
   nanoseconds. It also keeps released blocks of 2–256 KB, so arena chunks are not handed back to
   the OS and faulted in again. Validating the big file a second time in the same process now
causes 800 page faults instead of 8,700.
5. **Lazy JSON pointers.** Every reference used to build its pointer string (`/meshes/3/...`)
   eagerly, in case of an error. Pointers are now built only when an issue is reported. The
   extension walk keeps a stack of borrowed path segments instead of strings.
6. **Small fixes found by a sampling profiler:** a bitmap instead of `Vec::contains` for duplicate
   indices (a scene can list 10,000 roots), and inlined comparisons for short object keys.
7. **Memory-mapped input** (`src/mmap.rs`, Windows; other systems read the file). Only the pages
   validation touches are read. That is the JSON, the accessor data and image headers: less than
   half of the sample files' bytes.
8. **Several files at once.** The CLI validates files on all cores and prints the reports in the
   order given.
9. **A direct loop for the vertex checks.** Unit-length and color checks on float data read the
   buffer in place, with one bounds check per vertex, and skip the square root when the squared
   length is clearly inside Khronos's tolerance. This cut those checks from about 250 ms to 45 ms
   on the samples.

## Is 100× possible?

The machine's limits, measured with `examples/bw.rs` and `examples/openfloor.rs`:

| Limit | Measured |
|---|---|
| Starting any process (`nitpick -V`, which does nothing) | 8.5 ms (`hostname.exe` takes 13 ms) |
| Opening and mapping one file | 65–80 µs per file per thread. 500 files on 12 threads take 6.9 ms, 127 take 3.6 ms |
| Memory read bandwidth | 13.0 GB/s on one core, 31.4 GB/s on all cores |
| Bytes the samples must have read | 14.7 MB of JSON + 197.7 MB of accessor data ≈ 212 MB (only image headers are needed) |

### Ruled out by the measurements

- **100× Khronos on Kenney, all cores:** 746 ms ÷ 100 = 7.5 ms. Starting the process alone takes
  8.5 ms. Add 6.9 ms to open the 500 files and no command-line tool on this machine can finish in
  less than about 15.4 ms. The ceiling is 746 ÷ 15.4 ≈ **48×**. nitpick is at 27×.
- **100× Khronos on Kenney, one thread:** 2,383 ms ÷ 100 = 24 ms. One thread needs
  8.5 ms + 500 × 65 µs = 41 ms just to start and open the files. The ceiling is about **58×**.
  nitpick is at 25×.

These limits come from the operating system: the time to create a process and open a file, which
includes the antivirus check on open. No validator code can get under them.

### Not ruled out, but one file blocks it

On the samples, NodePerformanceTest takes about 106 ms on its own core. The other 126 files finish around
it on the other cores. So the all-cores time can never be shorter than that one file, which is
Amdahl's law: a part that runs on one core bounds the whole.

- **100× nitpick's first version (1,175 ms → 11.75 ms):** the bandwidth floor allows it.
  212 MB ÷ 31.4 GB/s = 6.8 ms. But NodePerformanceTest would have to finish in 11.75 ms, 9× faster
  than now. Its JSON alone takes 29 ms to parse (427 MB/s). Its 40,000 accessors, 10,000 meshes and
  10,000 nodes take about 60 ms to check.
- **100× Khronos on the samples, all cores (1,874 ms → 18.7 ms):** the floor is about
  8.5 ms (process) + 3.6 ms (opening files) + the parse time of that 12.4 MB of JSON. At the few GB/s
  of SIMD JSON parsers that is about 5 ms, which leaves about 1.5 ms for everything else. That is
  at the limit of the hardware, not a target.

Reaching these would take two changes nitpick does not have. One is a SIMD JSON parser, about 6×
faster than the current one. The other is splitting a single file's validation across cores.
Validation now runs as ordered passes over a shared state, so the second change means rebuilding
the core. Even with both done perfectly, the samples would bottom out near the 10.4 ms floor
(opening plus bandwidth), only just under the 11.75 ms target. My estimate for what that work
would really give is about 40× the first version, not 100×. That is an estimate, not a
measurement.

## Reproduce

```
cargo build --release --examples
target/release/examples/bench <list.txt> 5          # list: one model path per line
target/release/examples/bw <list.txt>               # memory bandwidth and file read speed
target/release/examples/openfloor <list.txt> 12     # open + map only, no validation
target/release/examples/jsonbench <file.glb> 10     # JSON parse speed
nitpick --threads 1 --json <folder>                   # vs: gltf_validator -h 1 -c unlimited.yaml <folder>
```

`unlimited.yaml` holds `max-issues: 0`, so Khronos reports every issue, as nitpick does with
`--max-issues 0`.
