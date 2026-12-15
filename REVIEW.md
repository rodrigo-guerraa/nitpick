# Independent review of nitpick at 41e758b

Reviewed and fixed 2026-12-15 on Windows 10, rustc/cargo 1.100.1. Nothing is committed: the
fixes are uncommitted changes in the working tree (23 files changed; this file and ten test
models added).

## Verdict

At 41e758b the core was sound in the common case: the speed numbers reproduced, both Khronos
suites matched on code and pointer, and a structured fuzzer found no native panic. But three
README claims were false, each with a small reproducer:

- "Never panics on bad input" / "0 crashes": a 130-byte `.gltf` aborted the process (B1), and a
  430-byte `.glb` made it allocate gigabytes (B2).
- "Native == WASM": a 56-byte `.glb` trapped the WASM build (B3), and WASM called an invalid
  file valid (B8).
- "Every report identical": true for (code, pointer) pairs only (E1).

All of these are fixed. State now:

| Check | Result |
|---|---|
| `cargo test --release` and `cargo test` (debug, overflow checks) | 45 pass (12 unit, 32 integration, 1 doc) |
| clippy `-D warnings`, native and `wasm32-unknown-unknown` | clean |
| `parity.py --require-exact`, `test/base` / `test/ext` | 263/263, 119/119 |
| Whole reports against Khronos on those 382 files | code, pointer, severity, message text and `info` block identical in all 382; issue order differs in 19 |
| Kenney, 500 models, against Khronos 3.10 | 500/500 identical issue lists |
| glTF-Sample-Assets, 127 models, against Khronos 3.10 | 119/127; the other 8 are the 3.10-vs-3.11 differences PARITY.md lists |
| Native vs WASM (`wasm/parity.mjs`) | identical on 127 samples, 500 Kenney, 11 repo models (9 of them with sizes above 4 GiB) |
| Structured fuzzer, overflow checks on, after the fixes | 120,300 mutations, no panic |
| Binary size | 757 KiB native, 419 KiB WASM (154 KiB gzipped); CI budgets are 1 MiB and 512 KiB |
| bench, validate only, 1 thread | samples 218–237 ms (was 212), Kenney 18.6–19.7 ms (was 18.5); both inside the noise. An earlier reading of 20.3 ms on Kenney did not repeat |

## What is still open

1. **The CI changes are untested.** I cannot run GitHub Actions from here. The pinned sample
   fetch is new shell, and the two new jobs (32-bit tests, Miri) are marked
   `continue-on-error` until someone sees them green.
2. **Issue order differs from Khronos in 19 of 382 suite reports.** Phases now match (JSON, then
   resources, then accessor data). Inside the JSON phase Khronos parses every object and then
   links every object; nitpick does both per object. Matching that means splitting each
   collection's pass in two.
3. **`Cargo.toml` has no `rust-version`, by choice.** This follows the wrong.systems projects:
   of the three read on 2026-12-15, BoneDry and Hullyeah declare none and Sculta declares 1.82;
   none has a toolchain file, and all three run CI on `dtolnay/rust-toolchain@stable`. nitpick
   needs a recent compiler (let-chains, `is_multiple_of`, `as_chunks`); the minimum was not
   measured.
4. **Two messages are reproduced for common cases only**, because Khronos quotes the Dart
   runtime: malformed URIs (three scheme errors, `data:` parameter errors, a bad base64
   character) and malformed JSON (`Unexpected character` / `Unexpected end of input` at
   nitpick's own offset). Other failures of those two kinds will read differently.
5. **A giant node loop is still slow.** `transformed_above` walks each node that leads into a
   loop separately (`src/validate/skinning.rs`). Such a file is already invalid.
6. **`--root` has a narrow check-then-read gap** if a folder is swapped between the two, and
   symlink handling is untested (creating symlinks needs privileges on Windows).
7. **The command-line timings against Khronos were not repeated** after the fixes.

## What I did not cover

- `src/validate/ext.rs` (694 lines) and about half of `src/validate.rs` (materials, mesh
  primitives, cameras, animations) were fuzzed and compared against Khronos, but not read line
  by line.
- No profiler run. The "possible cheap wins" below are read from the code, not measured.
- No 32-bit native build, no Miri, no Linux or macOS run (not installed here).
- Testing stopped being aggressive after a memory stress test (B2's reproducer) took the machine
  down. The B2 reproducers were not run again; the fix is covered by a test that declares 10^15
  elements, which fails at once if it regresses.

## Findings and fixes

### Bugs

**B1. Panic on a short WebP image.** `src/image.rs` read `b[15]`, but `detect` only guarantees
14 bytes. A `.gltf` whose image is `data:image/webp;base64,` + 14 bytes gave `index out of
bounds: the len is 14 but the index is 15`, exit 127. With `panic = "abort"` one such file kills
a batch run or the MCP server. Fixed; nitpick now reports `IMAGE_UNEXPECTED_EOS`, as Khronos does.

**B2. A tiny file could take all the machine's memory.** `src/validate/vertex.rs` allocated
`count × components × 8` bytes for a sparse accessor before checking that any data backs
`count`. A 428-byte GLB declaring `count: 10^12` aborted on a 24 TB allocation; with
`count: 3×10^8` the process held about 7 GB for 51 s.
Fixed: the base view is checked before allocating, and an accessor with no buffer view is not
expanded above 2^24 components. This is a deviation: above that size the per-element checks are
skipped silently. I did not run Khronos on such a file.

**B3. WASM trap on a GLB chunk length near 2^32.** `src/glb.rs` computed `pos + chunk_len` in
`usize`, which wraps on wasm32. Fixed with 64-bit comparison and `checked_add`;
`tests/models/chunk-wraps-u32.glb` runs through the CI WASM job.

**B4. Pass/fail depended on the issue limit.** `nitpick --max-issues 0 tests/models/robot.glb`
printed `0 errors` and exited 0 for a file with an error; with the default limit, a file whose
only error is issue 101 would pass. Fixed: the sink counts errors and warnings dropped by the
limit, `Report::passes` includes them, and `--max-issues 0` means no limit, as in Khronos.

**B5. Duplicate JSON keys flipped the verdict against Khronos.** `{"asset":{"version":"1.0",
"version":"2.0"}}` — Khronos: no issues; nitpick: `UNKNOWN_ASSET_MAJOR_VERSION`. Fixed:
`Value::get` returns the last match, as Dart does.

**B6. `parity.py` passed on nothing.** Zero report pairs gave exit 0. Fixed: exit 1.

**B7. MCP reply could be invalid JSON.** `"id": 1e400` was echoed as `inf`. Fixed.

**B8. WASM silently accepted files native rejects.** JSON integers were cast `u64 as usize`,
which wraps on wasm32: accessor `count: 4294967299` gave `ACCESSOR_TOO_LONG` natively and
nothing in WASM. Fixed: sizes and counts stay `u64` until they slice real data, and indices
saturate. Nine models with values above 4 GiB (count, offsets, lengths, stride, references,
sparse) are in `tests/models/above-4gib-*.glb`; native and WASM reports are identical on all.

**B9. Quadratic time on small hostile files.** Before and after (Git Bash timing, about 0.1 s
launch overhead included; reports unchanged):

| File | Size | Before | After |
|---|---:|---:|---:|
| 200,000-node chain, one skin listing every node | 6.2 MB | 37.5 s | 0.27 s |
| 3,000 skins × 3,000 joints | 50.8 MB | 24.5 s | 0.7 s |
| 100,000-node chain, every node a joint and a skinned mesh | 6.1 MB | over 40 s (stopped) | 0.28 s |
| 50,000 names in `extensionsUsed` | 0.8 MB | 7.0 s | 0.11 s |
| 200,000-node chain, no skin | 4.7 MB | 1.0 s | 0.23 s |

Causes: a walk to the root per joint (`root_of`), per-node ancestor walks in the skinned-node
checks, a linear search per extension name, and a bitmap the size of the node list cleared for
every node's `children`. Each node's root is now computed once (`compute_roots`), the skinned-
node checks use one pass from the roots down, and names go through hash sets.
Evidence of unchanged behaviour: `compute_roots` is tested against the old definition on 2,000
random graphs with loops, and the old and new binaries gave byte-identical reports on 400 random
node/skin/scene graphs (2,934 skin and loop issues among them) and on all 382 suite files at
two issue limits.

**B10. A byte order mark stopped validation.** Khronos reports it and validates the rest;
nitpick returned after the one error, so further problems in such a file went unreported. Found
while comparing `info` blocks. Fixed.

**B11. Validation went on past an unusable asset object.** Khronos reads nothing further unless
the asset declares glTF 2.x; nitpick carried on and could report issues Khronos never would.
Fixed, and the report then has no `info` block, as in Khronos.

**B12. A buffer data URI with the wrong media type was still used.** Khronos reports it and
drops the data; nitpick reported it and validated accessors against the data. Also, a bad base64
payload now gives `INVALID_URI` alone, as in Khronos (nitpick used to add a media type error).

**B13. Images with any `extensions` member were not looked at.** Khronos skips an image only
for extensions it reads on images, and none of the supported ones is valid there. Fixed: images
are always decoded.

### Risks

**R3. `--root` sandbox.**
- An external URI that is absolute or UNC was passed to `canonicalize`, which opens it; on
  Windows opening a UNC path logs in to that server before the root check ran. Now refused by
  its text. The same for a UNC model path under a non-network root.
- `--mcp` without `--root` read any path the client named. The root now defaults to the folder
  the server starts in. This is a behaviour change.
- One message for "outside the root" and "does not exist", so a client cannot probe for files.
- The file read is the resolved path that was checked.
- Unchanged, and now stated in the README: on the command line without `--root`, a `.gltf` can
  make nitpick open any path it names.

**R4. `fastalloc` wasted memory on 1–64 KB requests.** The class after 1024 bytes was 64 KiB, so
a 1,025-byte request took and kept a 64 KiB block. Fixed with power-of-two classes from 2 KiB
(a block is at most twice the request). Sending those sizes to the system allocator instead
measured about 5% slower on Kenney. No unsoundness found; the allocator now has unit tests.

**R5. Messages built and thrown away.** 2,000,000 non-unit normals took 1,482 ms against 145 ms
for unit normals. Fixed for every check that can fire once per vertex, index or keyframe
(`Sink::lazy` builds the text only if the issue will be kept): now 153 ms. Checks that fire
once per JSON object still format eagerly; their count is bounded by the JSON size.

**R6. `mmap` on a network or removable drive.** A read error while paging in a mapped file
kills the process. Fixed: only files on local fixed disks are mapped; others are read.

### Doc claims

**E1. "Every report identical."** `parity.py` compares (code, pointer). Whole reports on the two
suites, before and after:

| | Differs at 41e758b | Differs now |
|---|---:|---:|
| Code and pointer | 0 | 0 |
| Severity | 0 | 0 |
| Message text | 79 | 0 |
| `info` block | 382 | 0 |
| Issue order | 46 | 19 |

About 45 messages were reworded to Khronos's templates (taken from its `errors.dart` at the
pinned commit), with its value formatting (`('a', 'b')`, `Infinity`, `{VEC3, FLOAT}`, Dart's
printing of JSON values) and its lists of valid accessor formats. The `info` block gained
`minVersion`, `maxUVs`, `maxInfluences`, `maxAttributes` and the `resources` list (storage, URI,
byte length, image size, format, colour information, bits). Issues are ordered by Khronos's
phases. README and PARITY.md state what matches and what does not.

**E2–E3.** The "never panics" and "native == WASM" paragraphs in the README are reworded to
what is tested.

**E4.** SCOPE.md no longer says "(working name: glTF + lint)".

**E5. SCOPE.md's facts about wrong.systems**, checked against the site on 2026-12-15 (home page
and two project pages): the five engine names are right, the site calls them "headless Rust
engines", and Sculta and BoneDry export `.glb`. Not supported by the site: "no external crates"
and "`pygltflib` + `trimesh` in BoneDry's CI". Both statements are removed.

**E6.** SPEED.md says that Khronos writes a report file per model while nitpick's output was
discarded, and gives the benchmark figures after the fixes.

### Nits fixed

Dead `uri::sniff_image`; a stray doc comment and the `SAFETY-free` comment; MCP answers a
non-object message with -32600 and an unknown tool with -32602, agrees only to protocol
revisions it knows, and caps a request line at 1 MiB; a read error on one file no longer
discards the other files' reports (exit 2 at the end); `wasm/nitpick.mjs` sniffs the bytes for
a name with neither extension, like the CLI.

Not changed: `accessor()` clones the `Accessor` on every lookup; `texture_info` only forwards to
`texture_ref`; the WASM runner does not catch a trap; the working tree has CRLF in some files
while the index is LF (harmless).

### API changes a library user would notice

`Report.info` is now `Option<Info>`; `Report` has `dropped_errors` and `dropped_warnings`;
`Info` has `min_version`, `resources`, `max_uvs`, `max_influences`, `max_attributes`;
`uri::sniff_image` and `uri::ImageHeader` are gone; the issue limit applies to the ordered list,
so which 100 issues a truncated report keeps can differ from before.

## Performance

**The documented numbers are honest.** Re-measured at 41e758b, best of 5 (Khronos best of 2),
PowerShell `Measure-Command`, on copies of the two corpora:

| | SPEED.md | Measured |
|---|---:|---:|
| nitpick samples, 1 thread / all cores | 347 / 186 ms | 328 / 172 ms |
| nitpick Kenney, 1 thread / all cores | 95 / 28 ms | 99 / 29 ms |
| Khronos samples, 1 thread / all cores | 6,815 / 1,874 ms | 6,510 / 1,841 ms |
| Khronos Kenney, 1 thread / all cores | 2,383 / 746 ms | 2,514 / 898 ms |
| `nitpick -V` | 8.5 ms | 8.2 ms |
| bench: samples validate only, 1 / 12 threads | 217 / 133 ms | 212 / 122 ms |
| bench: Kenney validate only, 1 / 12 threads | 18.8 / 4.3 ms | 18.5 / 4.5 ms |

That is 20× and 11× on the samples and 25× and 30× on Kenney, so "10–27×" held. The 100×
reasoning is sound: the floors are arithmetic on measured quantities and the conclusion is
stated as an estimate.

**Possible cheap wins, not measured:** return `&Accessor` instead of a clone; avoid
`material_uvs.get(mi).cloned()` per primitive; check JOINTS/WEIGHTS straight from the buffer
instead of expanding to `Vec<f64>`; `influences` scans every node per skinned mesh; external
images are read whole though only the header is needed.

## Measured pass over the parts outside the validator core

Done after the fixes, with a small timing harness outside the repo.

| Stage | Measured | Verdict |
|---|---|---|
| CLI: walking a 500-file folder | 1.5 ms | nothing to gain |
| CLI: building and writing 500 JSON reports | 1.8 ms (603 KB) | nothing to gain |
| CLI: opening 500 small files, map against plain read | 81 ms either way for open + validate | no difference; a size threshold was tried and reverted |
| Models with an external texture | about 36 µs per model for the lookup, found or not | file system cost |
| MCP request against the validation it runs | 110 µs against 102 µs; 205 µs with `--root` | 8 µs of protocol; `--root` costs one path resolution |
| WASM: copy in, read report, `JSON.parse` | 1.3 + 0.9 + 3.7 ms of 41 ms for 500 files | small |
| WASM: validation, default allocator against nitpick's | 42 ms against 34 ms (500 small files); 283 against 280 ms (samples) | **changed**: the WASM build now uses `fastalloc` |

Two things I tried made no measurable difference and were reverted: reading small files
instead of mapping them, and skipping the skin bookkeeping for files without skins. My first
reading of the map-versus-read numbers was wrong: the gap I saw came from external texture
lookups that one of the two timings skipped.

## Tests added

| Test | Covers |
|---|---|
| `short_webp_header_is_an_error_not_a_panic`, `truncated_image_headers_never_panic` | B1; every prefix and byte flip of PNG, JPEG, WebP, KTX2 headers |
| `glb_chunk_length_near_u32_max` + `tests/models/chunk-wraps-u32.glb` | B3, natively and in WASM |
| `tests/models/above-4gib-*.glb` (9 models, via `wasm/parity.mjs`) | B8 |
| `duplicate_keys_last_one_wins` | B5 |
| `huge_unbacked_sparse_accessor_is_not_expanded` | B2 |
| `many_bad_normals_stop_at_the_issue_limit`, `errors_past_the_issue_limit_still_fail` | R5, B4 |
| `bom_is_reported_and_validation_goes_on`, `stops_at_an_unusable_asset` | B10, B11 |
| `root_refuses_everything_outside_it`, `root_applies_to_external_buffers`, `root_refusal_does_not_reveal_what_exists` | R3 |
| `mcp_replies_are_valid_json`, `mcp_protocol_errors_and_version` | B7 and the MCP nits |
| `structured_fuzz_never_panics`, `rich_model_is_valid_enough_to_exercise_the_validator` | 12,000 mutations of three seeds, one of them a model with skin, animation, sparse accessor, morph target, textures, extensions |
| `deep_skeletons_and_long_lists_stay_fast` | B9 |
| `validate::tests::roots_match_the_slow_walk` | B9 |
| `fastalloc::tests::size_classes`, `realloc_and_reuse`; `mmap::tests::open_reads_the_file` | R4, R6 |

Checked by hand through the real binary, not automated: the MCP `serve` loop (initialize,
notification, blank line, tool call, refusal, an oversized line) and the exit code after a read
error.

Still worth adding: a full-report comparison against Khronos in CI (message text and `info`,
which `parity.py` does not compare); a symlink test for `--root` on Unix; automated CLI
exit-code tests; an MCP test over real pipes.

## CI

Changed: a debug-build test step; the sample models fetched at a pinned commit (6927e3f, the
default branch head on 2026-12-15); the Khronos job renamed to say what it compares; a 32-bit
test job and a Miri job, both `continue-on-error`; `parity.py` fails on zero files.

Not changed: the toolchain is unpinned `stable`, as in the wrong.systems projects, so a new
compiler's lints can turn clippy red with no code change; actions are pinned by tag, not commit; no `cargo fmt --check` (the code is not
rustfmt-formatted, so adding it means reformatting everything); no MSRV job.
