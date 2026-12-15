# nitpick

[![CI](https://github.com/rodrigo-guerraa/nitpick/actions/workflows/ci.yml/badge.svg)](https://github.com/rodrigo-guerraa/nitpick/actions/workflows/ci.yml)

A zero-dependency, pure-Rust glTF 2.0 validator for AI agents and asset pipelines: native CLI
(~815 KB), MCP server, and a 460 KB WASM build (168 KB gzipped).

```
$ nitpick robot.glb
robot.glb
  WARN  MESH_PRIMITIVE_NO_POSITION                    /meshes/1/primitives/0/attributes  No POSITION attribute found.
  INFO  UNUSED_OBJECT                                 /meshes/1/primitives/0/attributes/TEXCOORD_0  This object may be unused.
  ERROR ACCESSOR_INDEX_OOB                            /meshes/0/primitives/0/indices  Indices accessor element at index 2 has value 5 that is greater than the maximum vertex index available (2).
1 errors, 1 warnings, 1 infos, 0 hints
```

The Khronos validator reports the same three issues, with the same pointers, severities and
messages. (`robot.glb` is in `tests/models`.)

## Why

Every engine in a modern asset pipeline hands `.glb` files to the next one. Checking them today
means Python (`pygltflib`, `trimesh`) or the Khronos validator (Dart). nitpick is a single small
binary with no runtime, so an agent can check its own output in the loop.

## Install

```
cargo install --git https://github.com/rodrigo-guerraa/nitpick
```

Or clone the repository and run `cargo build --release`; the binary is `target/release/nitpick`.
There is nothing else to install: the crate has no dependencies.

## Use

```
nitpick model.glb                 # human-readable report, exit 1 on errors
nitpick model.glb --json          # Khronos-style JSON report (same field names)
nitpick *.glb --strict            # warnings fail too
nitpick model.glb --max-issues 0  # list every issue (default: the first 100)
nitpick assets/                   # every .gltf/.glb under a folder, on all cores
nitpick --mcp --root ./assets     # MCP server on stdio, tool: gltf_validate
```

MCP client config:

```json
{ "mcpServers": { "nitpick": { "command": "nitpick", "args": ["--mcp", "--root", "/path/to/assets"] } } }
```

`--root` refuses to read any file outside that folder, including buffers a `.gltf` points to.
The tool takes an absolute path or one relative to the root.
The MCP server always has a root: without `--root` it is the folder the server was started in.
On the command line there is no limit unless you pass `--root`, so a `.gltf` from an untrusted
source can make nitpick open any path it names (on Windows that includes network paths).

WASM (browser or Node), from
`cargo rustc --release --lib --target wasm32-unknown-unknown --crate-type cdylib`:

```
node wasm/nitpick.mjs nitpick.wasm model.glb      # prints the same JSON report as --json
```

From JavaScript, `validate(bytes, name)` in `wasm/nitpick.mjs` returns the report. The name's
extension (`.glb` or `.gltf`) decides how the bytes are read, as on the command line.

The WASM build has no file system: it validates one GLB (or self-contained `.gltf`) from memory,
and external files are the caller's job.

## What it checks

The same rules as the Khronos glTF-Validator, with its issue codes, JSON pointers, severities
and messages:

| Area | What is checked |
|---|---|
| GLB container | magic, version, declared length, chunk headers, chunk order and types, 4-byte alignment, missing or duplicate chunks |
| JSON | strict RFC 8259, root object, depth limit |
| Schema | required properties, types, enums, ranges, unexpected properties, index references for every core object |
| Buffers | GLB BIN chunk, `data:` URIs, external files through a pluggable resolver, byteLength mismatches |
| Buffer views and accessors | bounds, strides, alignment, matrix column padding, `normalized` rules, declared min/max against the real data, NaN/Inf |
| Meshes | attribute semantics and formats, equal counts, index format, out-of-range and restart indices, mode against count, morph targets, TEXCOORD sets a material needs |
| Vertex data | unit-length NORMAL and TANGENT, tangent sign, COLOR_0 range, inverse bind matrices, JOINTS/WEIGHTS influences, sparse indices |
| Nodes and scenes | node loops, multiple parents, matrix against TRS, non-unit rotations, skinned meshes, non-root nodes in scenes |
| Skins | inverse bind matrix format and count, common root, skeleton ancestry |
| Animations | sampler input and output formats, increasing non-negative times, output counts (CUBICSPLINE included), duplicate targets, unit-length rotations |
| Materials, textures, images, samplers, cameras | ranges, enums, alphaCutoff mode, image headers (PNG, JPEG, WebP) against mimeType |
| Extensions | declared, used and required lists, and the 22 extensions Khronos validates: materials, lights, variants, texture transform, WebP, node visibility, hoverability and selectability, animation pointer, mesh quantization |

Like Khronos, nitpick does not look inside KTX2 images (`KHR_texture_basisu`) or Draco and
meshopt-compressed data; both tools report those extensions as `UNSUPPORTED_EXTENSION`.

## Design

- **No dependencies.** JSON parser, base64, PNG/JPEG header reader and MCP transport are written here.
- **Zero-copy.** JSON strings and GLB data are borrowed from the input, never copied.
- **No file system in the core.** External files go through a `Resolver` trait, so the same
  validator runs in a CLI, an MCP server or a browser.
- **Bad input is reported, not crashed on.** Tests feed every truncation and single-byte
  corruption of a valid model and of each image header, and a structured fuzz test (JSON
  numbers and strings swapped for boundary values, binary bytes flipped; 12,000 mutations,
  integer overflow checks on in debug builds) runs in CI, on 64-bit and 32-bit targets. The
  same mutator ran about a million times over the Khronos suite files, natively and in WASM,
  without a panic. The `unsafe` code (JSON arena, allocator) passes its tests under Miri.

## Status

v0.1. Issue codes, JSON pointers and severities follow the Khronos glTF-Validator. Measured
against it ([PARITY.md](PARITY.md)):

- **Khronos's own test suites, 382 files (`test/base` and `test/ext`):** the same issues in
  every report, down to infos and hints: same code, pointer, severity and message text, and the
  same `info` block. CI checks code and pointer on every push. What still differs is the order
  of the issues, in 16 of the 382 reports.
- **Randomly broken models:** on 550 models made by breaking a valid one at random, the Khronos
  binary crashes on 13; on the other 537 nitpick gives the same report for 521. The 16 that
  differ are listed, with their causes, in PARITY.md.
- **500 real game assets:** the same issues (code and pointer) as the Khronos validator in
  every report.
- **glTF-Sample-Assets, 127 GLB files:** same pass/fail and identical error lists on all 127.
  The 8 full reports that differ are changes between Khronos 3.10 and 3.11, explained in PARITY.md.
- **0 crashes** on those files and on 2,687 real game assets.
- **11–26× faster** than the Khronos validator on the same folders ([SPEED.md](SPEED.md)).
- **Native == WASM:** identical reports from both builds on 639 models: the 127 samples, the
  500 game assets and the 12 models in `tests/models`, ten of which carry sizes and counts
  above 4 GiB that a 32-bit build must not truncate. CI checks the samples and the test models
  on every push.

## Build and test

```
cargo build --release
cargo test
cargo rustc --release --lib --target wasm32-unknown-unknown --crate-type cdylib
node wasm/parity.mjs target/release/nitpick target/wasm32-unknown-unknown/release/nitpick.wasm tests/models
```

CI runs clippy, the tests (release and debug) and a CLI smoke test on Linux, macOS and Windows,
the Khronos test suites and the native == WASM check on Linux, the tests on a 32-bit target,
and the `unsafe` code's tests under Miri. Binary sizes have budgets: 1 MiB native, 512 KiB WASM.

License: MIT OR Apache-2.0.
