# nitpick v1 scope

`nitpick` (working name: glTF + lint) is a zero-dependency, pure-Rust glTF 2.0 validator.
It is the Rust counterpart of the Khronos glTF-Validator (Dart), built in the style of the
wrong.systems stack: headless, no external crates, small binary, CLI + MCP, WASM-ready core.

## Why

The wrong.systems engines (Sculta, Hullyeah, BoneDry, Rootcause, Jolteon) all exchange `.glb`.
Today that output is checked with Python (`pygltflib` + `trimesh` in BoneDry's CI) and,
optionally, the Khronos validator (Dart). nitpick lets an agent check its own `.glb` in-loop with
one small binary, an MCP tool, or in the browser.

## In v1

| Area | What is checked |
|---|---|
| GLB container | magic, version, declared length, chunk headers, chunk order/types, 4-byte alignment, missing/duplicate chunks |
| JSON | strict RFC 8259 parser written from scratch, root object, depth limit |
| Schema | required properties, types, enums, ranges, unexpected properties, index references for every core object |
| Buffers | GLB BIN chunk, `data:` URIs (own base64 decoder), external files via a pluggable resolver, byteLength mismatches |
| Buffer views / accessors | bounds, strides, alignment, matrix column padding, `normalized` rules, declared min/max vs. actual data, NaN/Inf |
| Meshes | attribute semantics and formats, equal counts, index format, out-of-range and restart indices, mode vs. count, morph target counts, missing TEXCOORD sets used by materials |
| Nodes / scenes | node loops, multiple parents, matrix vs. TRS, non-unit rotations, skins vs. skinned meshes, non-root nodes in scenes |
| Skins | inverse bind matrix format/count, common root, skeleton ancestry |
| Animations | sampler input/output formats, increasing non-negative times, output counts (incl. CUBICSPLINE), duplicate targets, rotation outputs unit length |
| Vertex data | unit-length NORMAL/TANGENT, tangent sign, COLOR_0 range, inverse bind matrices, JOINTS/WEIGHTS influences, sparse indices |
| Materials / textures / images / samplers / cameras | ranges, enums, alphaCutoff mode, image decoding (PNG chunks, JPEG frames, WebP) vs. mimeType |
| Extensions | declared vs. used vs. required, and the 22 extensions Khronos validates (materials, lights, variants, texture transform, WebP, node visibility/hoverability/selectability, animation pointer, mesh quantization); others reported as info |
| Report | Khronos-style JSON report (same field names), plain-text report, exit code |
| Interfaces | CLI (`nitpick file.glb [--json] [--strict]`), MCP stdio server (`nitpick --mcp`) |

## Not checked (Khronos does not check these either)

- Extensions the Khronos validator does not validate either: KTX2 images (`KHR_texture_basisu`),
  Draco and meshopt-compressed data. Both tools report them as `UNSUPPORTED_EXTENSION`.

## Issue codes

Codes, pointers and severities match the Khronos glTF-Validator. Every code it defines takes
its severity from [src/codes.rs](src/codes.rs), generated from the validator's `errors.dart`.

## Proof

Done: see [PARITY.md](PARITY.md) for correctness and [SPEED.md](SPEED.md) for speed. Still to
measure: peak memory.
