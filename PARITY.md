# Parity with the Khronos glTF-Validator

Measured 2026-12-15 against **gltf_validator 2.0.0-dev.3.10** (official win64 release) and the
expected reports in its own repository. Issues are compared as `(code, JSON pointer or byte offset)`
multisets, so a code reported at a different pointer counts as one miss and one extra.

## Results

| Corpus | Files | Crashes | Same pass/fail | Identical error lists | Identical full reports |
|---|---:|---:|---:|---:|---:|
| Khronos test suite, `test/base` (expected `.report.json` files) | 263 | 0 | 255 (97%) | 245 (93%) | 229 (87%) |
| glTF-Sample-Assets, every `glTF-Binary/*.glb`, run through both tools | 127 | 0 | **127 (100%)** | **127 (100%)** | 45 (35%) |
| Kenney asset kits, 200 random `.glb` files, run through both tools | 200 | 0 | **200 (100%)** | **200 (100%)** | — |

"Full report" includes warnings, infos and hints. On real-world models every remaining
difference is below error level.

Before this alignment pass the test-suite numbers were 240 / 139 / 108: issue codes had been
written from memory, and pointers, offsets and severities did not follow the official tool.

## Severity

Every code Khronos defines (170) takes its severity from a table generated from the validator's
`errors.dart` ([src/codes.rs](src/codes.rs)), so a nitpick report cannot rate an issue differently.

## Known differences

On the sample models (warning and info level only):

- **Extensions.** nitpick validates `KHR_mesh_quantization` and lists the others as
  `UNSUPPORTED_EXTENSION` (info). Khronos validates 18 extensions and reports
  `INCOMPLETE_EXTENSION_SUPPORT` for some of them. nitpick does mark textures, images and materials
  referenced from inside extensions as used.
- `UNUSED_MESH_TANGENT`: 51 not reported, `UNUSED_OBJECT`: 26 not reported (TEXCOORD sets and
  textures referenced in ways nitpick does not trace yet).
- `IMAGE_FEATURES_UNSUPPORTED` and `NODE_SKINNED_MESH_NON_ROOT`: 4 each, not implemented.

From the Khronos test suite, checks nitpick does not have yet:

- Vertex data checks: JOINTS/WEIGHTS influences (`ACCESSOR_JOINTS_*`, `ACCESSOR_WEIGHTS_*`), unit
  NORMAL/TANGENT (`ACCESSOR_VECTOR3_NON_UNIT`, `ACCESSOR_INVALID_SIGN`), COLOR range
  (`ACCESSOR_NON_CLAMPED`), inverse bind matrices (`ACCESSOR_INVALID_IBM`).
- Skinned-node rules: `NODE_SKINNED_MESH_*`, `NODE_SKIN_NO_SCENE`, `ANIMATION_CHANNEL_TARGET_NODE_SKIN`.
- Image decoding beyond PNG/JPEG headers: `IMAGE_DATA_INVALID`, `IMAGE_UNEXPECTED_EOS`.
- `MULTIPLE_EXTENSIONS`, `MESH_PRIMITIVE_INDEXED_SEMANTIC_CONTINUITY`,
  `MESH_PRIMITIVE_ACCESSOR_WITHOUT_BYTESTRIDE`, `UNUSED_MESH_WEIGHTS`, and stride checks on sparse
  accessors.
- The extension test suite (`test/ext`) was not run, because nitpick does not validate extensions.

## Observed in the official Windows build

Given an **absolute** path, gltf_validator 2.0.0-dev.3.10 (win64) reported `IO_ERROR "Resource not
found"` for textures that were present next to the model. Run from the model's folder with a
relative path, it found them. The Kenney comparison above uses the relative form. nitpick resolves
external files against the model's folder either way.

## Size

| | nitpick 0.1 | gltf_validator 2.0.0-dev.3.10 |
|---|---:|---:|
| Windows binary | 573 KB | 5.5 MB |
| Runtime dependencies | none | none (Dart AOT) |

Speed: nitpick is 11–25× faster than gltf_validator when both validate the same folder. See
[SPEED.md](SPEED.md).

## Reproduce

```
gltf_validator -c unlimited.yaml <models dir>     # unlimited.yaml: "max-issues: 0"
python -I parity.py <nitpick.exe> <models dir> out.json
```

`parity.py` runs nitpick on every `<file>.report.json` found and compares the two reports.
