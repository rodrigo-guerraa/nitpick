# nitpick

[![CI](https://github.com/rodrigo-guerraa/nitpick/actions/workflows/ci.yml/badge.svg)](https://github.com/rodrigo-guerraa/nitpick/actions/workflows/ci.yml)

A zero-dependency, pure-Rust glTF 2.0 validator for AI agents and asset pipelines: native CLI
(~680 KB), MCP server, and a 380 KB WASM build (140 KB gzipped).

```
$ nitpick robot.glb
robot.glb
  ERROR ACCESSOR_INDEX_OOB          /meshes/0/primitives/0/indices  Indices accessor element at index 2 has value 5 that is greater than the maximum vertex index available (2).
  WARN  MESH_PRIMITIVE_NO_POSITION  /meshes/1/primitives/0/attributes  No POSITION attribute found.
  INFO  UNUSED_OBJECT               /meshes/1/primitives/0/attributes/TEXCOORD_0  This object may be unused.
1 errors, 1 warnings, 1 infos, 0 hints
```

The Khronos validator reports the same three issues, with the same pointers and severities.

## Why

Every engine in a modern asset pipeline hands `.glb` files to the next one. Checking them today
means Python (`pygltflib`, `trimesh`) or the Khronos validator (Dart). nitpick is a single small
binary with no runtime, so an agent can check its own output in the loop.

## Use

```
nitpick model.glb                 # human-readable report, exit 1 on errors
nitpick model.glb --json          # Khronos-style JSON report (same field names)
nitpick *.glb --strict            # warnings fail too
nitpick assets/                   # every .gltf/.glb under a folder, on all cores
nitpick --mcp --root ./assets     # MCP server on stdio, tool: gltf_validate
```

MCP client config:

```json
{ "mcpServers": { "nitpick": { "command": "nitpick", "args": ["--mcp", "--root", "/path/to/assets"] } } }
```

`--root` refuses to read any file outside that folder, including buffers a `.gltf` points to.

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

GLB container, strict JSON, the glTF 2.0 schema for every core object, index references,
buffer/accessor bounds and alignment, declared min/max against the real data, NaN/Inf, index
ranges, attribute formats, unit-length normals and tangents, color ranges, skinning weights and
joints, morph targets, node loops, skins and skinned nodes, animation timing and output counts,
materials, image decoding (PNG, JPEG, WebP), cameras, and the 22 extensions Khronos validates. See [SCOPE.md](SCOPE.md) for the
full list and what v1 leaves out.

## Design

- **No dependencies.** JSON parser, base64, PNG/JPEG header reader and MCP transport are written here.
- **Zero-copy.** JSON strings and GLB data are borrowed from the input, never copied.
- **No file system in the core.** External files go through a `Resolver` trait, so the same
  validator runs in a CLI, an MCP server or a browser.
- **Never panics on bad input.** Tests feed every truncation and thousands of single-byte
  corruptions of a valid file.

## Status

v0.1. Issue codes, JSON pointers and severities follow the Khronos glTF-Validator. Measured
against it ([PARITY.md](PARITY.md)):

- **Khronos's own test suites, 382 files (`test/base` and `test/ext`):** every report identical,
  down to infos and hints. CI checks this on every push.
- **500 real game assets:** every report identical to the Khronos validator's.
- **glTF-Sample-Assets, 127 GLB files:** same pass/fail and identical error lists on all 127.
  The 8 full reports that differ are changes between Khronos 3.10 and 3.11, explained in PARITY.md.
- **0 crashes** on those files, on 2,687 real game assets, and on fuzzed corruptions.
- **10–27× faster** than the Khronos validator on the same folders ([SPEED.md](SPEED.md)).
- **Native == WASM:** identical reports from both builds on 665 models (the samples, the test
  suites' GLB files, 500 game assets and the repo's test model). CI checks this on every push,
  with the 127 samples.

## Build and test

```
cargo build --release
cargo test
cargo rustc --release --lib --target wasm32-unknown-unknown --crate-type cdylib
node wasm/parity.mjs target/release/nitpick target/wasm32-unknown-unknown/release/nitpick.wasm tests/models
```

CI runs clippy, the tests and a CLI smoke test on Linux, macOS and Windows, then the Khronos
test suites and the native == WASM check on Linux. Binary sizes have budgets: 1 MiB native, 512 KiB WASM.

License: MIT OR Apache-2.0.
