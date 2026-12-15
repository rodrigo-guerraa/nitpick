# glint

A zero-dependency, pure-Rust glTF 2.0 validator. One ~570 KB binary: CLI, MCP server, WASM-ready core.

```
$ glint robot.glb
robot.glb
  ERROR ACCESSOR_INDEX_OOB          /meshes/0/primitives/0/indices  1 index value(s) are >= the vertex count 3 (first: element 2 = 5).
  WARN  MESH_PRIMITIVE_NO_POSITION  /meshes/1/primitives/0/attributes  No POSITION attribute found.
1 errors, 1 warnings, 0 infos, 0 hints
```

## Why

Every engine in a modern asset pipeline hands `.glb` files to the next one. Checking them today
means Python (`pygltflib`, `trimesh`) or the Khronos validator (Dart). glint is a single small
binary with no runtime, so an agent can check its own output in the loop.

## Use

```
glint model.glb                 # human-readable report, exit 1 on errors
glint model.glb --json          # Khronos-style JSON report (same field names)
glint *.glb --strict            # warnings fail too
glint assets/                   # every .gltf/.glb under a folder, on all cores
glint --mcp --root ./assets     # MCP server on stdio, tool: gltf_validate
```

MCP client config:

```json
{ "mcpServers": { "glint": { "command": "glint", "args": ["--mcp", "--root", "/path/to/assets"] } } }
```

`--root` refuses to read any file outside that folder, including buffers a `.gltf` points to.

## What it checks

GLB container, strict JSON, the glTF 2.0 schema for every core object, index references,
buffer/accessor bounds and alignment, declared min/max against the real data, NaN/Inf, index
ranges, attribute formats, morph targets, node loops, skins, animation timing and output counts,
materials, image headers, cameras, and extension declarations. See [SCOPE.md](SCOPE.md) for the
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

- **glTF-Sample-Assets, 127 GLB files:** same pass/fail and identical error lists on all 127.
- **Khronos's own test suite, 263 files:** 255 same pass/fail, 229 identical reports.
- **0 crashes** on those files, on 2,687 real game assets, and on fuzzed corruptions.
- **11–25× faster** than the Khronos validator on the same folders ([SPEED.md](SPEED.md)).

What glint does not check yet is listed in PARITY.md.

## Build

```
cargo build --release
cargo test
```

License: MIT OR Apache-2.0.
