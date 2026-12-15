# Parity with the Khronos glTF-Validator

Measured 2026-12-15. Issues are compared as `(code, JSON pointer or byte offset)` multisets, so a
code reported at a different pointer counts as one miss and one extra. A report is "identical"
only if every issue, down to infos and hints, matches.

"Identical" in the table means the issue list. Comparing whole reports on the two Khronos
suites (382 files), run from each model's folder as the expected reports were:

| | Same in | Differs in |
|---|---:|---:|
| Issue code and pointer | 382 | 0 |
| Severity | 382 | 0 |
| Message text | 382 | 0 |
| `info` block (statistics and resource list) | 382 | 0 |
| Order of the issues | 366 | 16 |

Like Khronos, nitpick lists what it found in the JSON first, then problems loading buffers and
images, then problems in the accessor data. Inside the first group the two tools walk the
document in a different order in places, which is the 16.

Two kinds of message are reproduced only for the common cases, because Khronos quotes the Dart
runtime there: a malformed URI (`FormatException: ...`) and malformed JSON, where nitpick says
`Unexpected character` or `Unexpected end of input` at its own offset.

## Randomly broken models

The suites test each rule once. To see what happens off that path, `scripts/diffgen.py` takes
one valid model (skin, animation, morph target, material, cameras) and breaks it at random, one
to three changes per copy: a value swapped for another of any type, a property added or
removed, an array element duplicated or dropped. `scripts/kdiff.py` then runs both validators
on every copy and compares whole reports: code, pointer, severity, message text and `info`.

Against gltf_validator 2.0.0-dev.3.10, on 550 such models (seeds 1 and 2):

| | Models |
|---|---:|
| Khronos crashes (uncaught runtime error) or prints no report | 13 |
| Identical reports | 521 |
| Different reports | 16 |

The 16, by cause:

- **10: a pointer bug in Khronos.** After a channel without a usable `sampler`, Khronos leaves
  part of the animation's path behind, and later issues carry it (`/animations/nodes/4` for
  `/nodes/4`). nitpick reports the real pointer.
- **5: a skinned node inside a node loop.** Khronos 3.10 has no
  `NODE_SKINNED_MESH_PARENT_TRANSFORMS` (3.11 added it), and the two tools walk a loop
  differently.
- **1: an index written as `1e21`.** Khronos reads it as the largest 64-bit integer and calls
  the reference unresolved; nitpick calls it an invalid index.

This comparison is how most of nitpick's handling of malformed files was brought in line: before
it was used, the 250 models of seed 1 gave 143 identical reports.

## Results

| Corpus | Compared against | Files | Crashes | Same pass/fail | Identical error lists | Identical full reports |
|---|---|---:|---:|---:|---:|---:|
| Khronos test suite, `test/base` | expected `.report.json` files at 3.11 ([40a561d]) | 263 | 0 | **263** | **263** | **263** |
| Khronos test suite, `test/ext` | expected `.report.json` files at 3.11 ([40a561d]) | 119 | 0 | **119** | **119** | **119** |
| glTF-Sample-Assets, every `glTF-Binary/*.glb` | gltf_validator 2.0.0-dev.3.10 (win64 release) | 127 | 0 | **127** | **127** | 119 |
| Kenney asset kits, 500 random `.glb` files | gltf_validator 2.0.0-dev.3.10 (win64 release) | 500 | 0 | **500** | **500** | **500** |

[40a561d]: https://github.com/KhronosGroup/glTF-Validator/tree/40a561dad1bfaee4f1adbcb3d0fb0718fdf6b200

CI fetches both test suites at that commit and fails unless all 382 reports are identical.

nitpick follows 3.11, the current source. The 8 sample reports that differ from the 3.10 binary
are all changes between 3.10 and 3.11:

- **4 files** (BrainStem, CesiumMan, RiggedFigure, RiggedSimple): nitpick reports
  `NODE_SKINNED_MESH_PARENT_TRANSFORMS` (warning). 3.11 does too: its expected report for
  `skin/ignored_parent_transform.gltf` contains it. 3.10 did not check it.
- **4 files** (CubeVisibility, LightVisibility, NodeVisibilityTest, TrafficCone): 3.10 lists
  `KHR_node_visibility` and `KHR_materials_retroreflection` as `UNSUPPORTED_EXTENSION`. 3.11
  validates both, and so does nitpick. In TrafficCone, 3.10 also calls the texture that only the
  retroreflection extension uses unused.

## What is checked

Every code Khronos defines (170) takes its severity from a table generated from the validator's
`errors.dart` ([src/codes.rs](src/codes.rs)), so a nitpick report cannot rate an issue differently.

Beyond the core schema, this includes the per-element data checks (unit-length NORMAL and
TANGENT, tangent sign, COLOR range, inverse bind matrices, JOINTS/WEIGHTS influences, sparse
indices), the skinned-node rules, image decoding (PNG chunks, JPEG frames, WebP), and the 22
extensions Khronos 3.11 validates, KHR_animation_pointer included.

Extensions Khronos does not validate, nitpick does not validate either. Both report them as
`UNSUPPORTED_EXTENSION`: for example `KHR_texture_basisu` (KTX2 images),
`KHR_draco_mesh_compression` and `EXT_meshopt_compression`. Where Khronos reports
`INCOMPLETE_EXTENSION_SUPPORT` for KHR_animation_pointer targets, nitpick reports it too.

## Observed in the official Windows build

Given an **absolute** path, gltf_validator 2.0.0-dev.3.10 (win64) reported `IO_ERROR "Resource not
found"` for textures that were present next to the model. Run from the model's folder with a
relative path, it found them. The Kenney comparison above uses the relative form. nitpick resolves
external files against the model's folder either way.

## Size

| | nitpick 0.1 | gltf_validator 2.0.0-dev.3.10 |
|---|---:|---:|
| Windows binary | 813 KB | 5.5 MB |
| WASM build | 462 KB (168 KB gzipped) | — |
| Runtime dependencies | none | none (Dart AOT) |

Speed: nitpick is 11–26× faster than gltf_validator when both validate the same folder. See
[SPEED.md](SPEED.md).

## Reproduce

```
python3 -I scripts/parity.py <nitpick> <glTF-Validator>/test/base base.json --require-exact
python3 -I scripts/parity.py <nitpick> <glTF-Validator>/test/ext ext.json --require-exact
gltf_validator -c unlimited.yaml <models dir>     # unlimited.yaml: "max-issues: 0"
python3 -I scripts/parity.py <nitpick> <models dir> out.json
```

`parity.py` runs nitpick on every `<file>.report.json` it finds and compares the two reports.
