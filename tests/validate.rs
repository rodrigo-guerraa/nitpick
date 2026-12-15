//! Each test builds a small GLB in memory, breaks one rule, and checks nitpick reports exactly that.

use nitpick::{NoResolver, Options, Report, Severity, validate};

/// Little-endian binary payload builder; every block is 4-byte aligned.
#[derive(Default)]
struct Bin(Vec<u8>);
impl Bin {
    fn f32s(&mut self, v: &[f32]) -> (usize, usize) {
        let start = self.0.len();
        v.iter()
            .for_each(|x| self.0.extend_from_slice(&x.to_le_bytes()));
        self.end(start)
    }
    fn u16s(&mut self, v: &[u16]) -> (usize, usize) {
        let start = self.0.len();
        v.iter()
            .for_each(|x| self.0.extend_from_slice(&x.to_le_bytes()));
        self.end(start)
    }
    fn end(&mut self, start: usize) -> (usize, usize) {
        let len = self.0.len() - start;
        while !self.0.len().is_multiple_of(4) {
            self.0.push(0);
        }
        (start, len)
    }
}

fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let mut j = json.as_bytes().to_vec();
    while !j.len().is_multiple_of(4) {
        j.push(b' ');
    }
    let mut b = bin.to_vec();
    while !b.len().is_multiple_of(4) {
        b.push(0);
    }
    let total = 12 + 8 + j.len() + if b.is_empty() { 0 } else { 8 + b.len() };
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(j.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&j);
    if !b.is_empty() {
        out.extend_from_slice(&(b.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&b);
    }
    out
}

/// A valid one-triangle asset. `{POS}` and `{IDX}` let tests swap in other data.
const TRIANGLE: &str = r#"{"asset":{"version":"2.0","generator":"nitpick tests"},"scene":0,
"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],
"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],
"buffers":[{"byteLength":BUFLEN}],
"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36,"target":34962},
               {"buffer":0,"byteOffset":36,"byteLength":6,"target":34963}],
"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
             {"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}]}"#;

fn triangle_bin(pos: &[f32], idx: &[u16]) -> Vec<u8> {
    let mut b = Bin::default();
    b.f32s(pos);
    b.u16s(idx);
    b.0
}

const POS: [f32; 9] = [0., 0., 0., 1., 0., 0., 0., 1., 0.];

fn run(json: &str, bin: &[u8]) -> Report {
    let json = json.replace("BUFLEN", &bin.len().to_string());
    validate(
        &glb(&json, bin),
        "test.glb",
        &mut NoResolver,
        &Options::default(),
    )
}

fn codes(r: &Report) -> Vec<&'static str> {
    r.issues.iter().map(|i| i.code).collect()
}

fn assert_has(r: &Report, code: &str) {
    assert!(
        codes(r).contains(&code),
        "expected {code}, got:\n{}",
        r.to_text()
    );
}

#[test]
fn valid_triangle_has_no_issues() {
    let r = run(TRIANGLE, &triangle_bin(&POS, &[0, 1, 2]));
    assert!(r.issues.is_empty(), "{}", r.to_text());
    assert_eq!(r.info.as_ref().unwrap().total_triangle_count, 1);
    assert_eq!(r.info.as_ref().unwrap().total_vertex_count, 3);
    assert!(r.info.as_ref().unwrap().has_default_scene);
}

#[test]
fn glb_container_errors() {
    let good = glb(
        &TRIANGLE.replace("BUFLEN", "44"),
        &triangle_bin(&POS, &[0, 1, 2]),
    );
    let mut bad_magic = good.clone();
    bad_magic[0] = b'X';
    // Not "glTF" -> parsed as JSON text, which fails.
    assert_has(
        &validate(&bad_magic, "x", &mut NoResolver, &Options::default()),
        "INVALID_JSON",
    );

    let mut bad_version = good.clone();
    bad_version[4] = 1;
    assert_has(
        &validate(&bad_version, "x", &mut NoResolver, &Options::default()),
        "GLB_INVALID_VERSION",
    );

    let truncated = &good[..good.len() - 8];
    let r = validate(truncated, "x", &mut NoResolver, &Options::default());
    assert_has(&r, "GLB_UNEXPECTED_END_OF_CHUNK_DATA");
}

#[test]
fn reports_out_of_range_indices() {
    let r = run(TRIANGLE, &triangle_bin(&POS, &[0, 1, 5]));
    assert_has(&r, "ACCESSOR_INDEX_OOB");
}

#[test]
fn reports_bounds_that_do_not_match_data() {
    let r = run(
        &TRIANGLE.replace(r#""max":[1,1,0]"#, r#""max":[2,1,0]"#),
        &triangle_bin(&POS, &[0, 1, 2]),
    );
    assert_has(&r, "ACCESSOR_MAX_MISMATCH");
    let r = run(
        &TRIANGLE.replace(r#""max":[1,1,0]"#, r#""max":[0.5,1,0]"#),
        &triangle_bin(&POS, &[0, 1, 2]),
    );
    assert_has(&r, "ACCESSOR_ELEMENT_OUT_OF_MAX_BOUND");
}

#[test]
fn reports_nan_positions() {
    let mut pos = POS;
    pos[4] = f32::NAN;
    assert_has(
        &run(TRIANGLE, &triangle_bin(&pos, &[0, 1, 2])),
        "ACCESSOR_INVALID_FLOAT",
    );
}

#[test]
fn reports_accessor_past_its_buffer_view() {
    let json = TRIANGLE.replace(r#""count":3,"type":"VEC3""#, r#""count":4,"type":"VEC3""#);
    assert_has(
        &run(&json, &triangle_bin(&POS, &[0, 1, 2])),
        "ACCESSOR_TOO_LONG",
    );
}

#[test]
fn reports_wrong_attribute_format() {
    let json = TRIANGLE
        .replace(r#""type":"VEC3""#, r#""type":"VEC2""#)
        .replace("[0,0,0]", "[0,0]")
        .replace("[1,1,0]", "[1,1]");
    assert_has(
        &run(&json, &triangle_bin(&POS, &[0, 1, 2])),
        "MESH_PRIMITIVE_ATTRIBUTES_ACCESSOR_INVALID_FORMAT",
    );
}

#[test]
fn reports_schema_problems() {
    let bin = triangle_bin(&POS, &[0, 1, 2]);
    assert_has(
        &run(&TRIANGLE.replace(r#""mesh":0"#, r#""mesh":5"#), &bin),
        "UNRESOLVED_REFERENCE",
    );
    assert_has(
        &run(
            &TRIANGLE.replace(r#""version":"2.0""#, r#""version":"3.0""#),
            &bin,
        ),
        "UNKNOWN_ASSET_MAJOR_VERSION",
    );
    assert_has(
        &run(
            &TRIANGLE.replace(
                r#""asset":{"version":"2.0","generator":"nitpick tests"},"#,
                "",
            ),
            &bin,
        ),
        "UNDEFINED_PROPERTY",
    );
    assert_has(
        &run(
            &TRIANGLE.replace(
                r#""count":3,"type":"SCALAR""#,
                r#""count":"3","type":"SCALAR""#,
            ),
            &bin,
        ),
        "TYPE_MISMATCH",
    );
    assert_has(
        &run(
            &TRIANGLE.replace(
                r#""nodes":[{"mesh":0}]"#,
                r#""nodes":[{"mesh":0,"colour":1}]"#,
            ),
            &bin,
        ),
        "UNEXPECTED_PROPERTY",
    );
}

#[test]
fn reports_node_loops_and_bad_rotations() {
    let bin = triangle_bin(&POS, &[0, 1, 2]);
    let looped = TRIANGLE.replace(
        r#""nodes":[{"mesh":0}]"#,
        r#""nodes":[{"mesh":0,"children":[1]},{"children":[2]},{"children":[1]}]"#,
    );
    assert_has(&run(&looped, &bin), "NODE_LOOP");
    let rotated = TRIANGLE.replace(
        r#""nodes":[{"mesh":0}]"#,
        r#""nodes":[{"mesh":0,"rotation":[0.5,0,0,0.5]}]"#,
    );
    assert_has(&run(&rotated, &bin), "ROTATION_NON_UNIT");
    // A component outside [-1, 1] is a range error and, as in Khronos, nothing more.
    let out_of_range = TRIANGLE.replace(r#""nodes":[{"mesh":0}]"#, r#""nodes":[{"mesh":0,"rotation":[0,0,0,2]}]"#);
    let r = run(&out_of_range, &bin);
    assert_has(&r, "VALUE_NOT_IN_RANGE");
    assert!(!codes(&r).contains(&"ROTATION_NON_UNIT"));
}

#[test]
fn reports_undeclared_extensions() {
    let json = TRIANGLE.replace(
        r#""nodes":[{"mesh":0}]"#,
        r#""nodes":[{"mesh":0,"extensions":{"KHR_lights_punctual":{"light":0}}}]"#,
    );
    assert_has(
        &run(&json, &triangle_bin(&POS, &[0, 1, 2])),
        "UNDECLARED_EXTENSION",
    );
}

#[test]
fn reports_bad_animation_times() {
    let mut b = Bin::default();
    b.f32s(&POS);
    b.u16s(&[0, 1, 2]);
    let (t_off, t_len) = b.f32s(&[0.0, 1.0, 1.0]); // not strictly increasing
    let (o_off, o_len) = b.f32s(&[0.; 9]);
    let json = TRIANGLE
        .replace(
            r#"{"buffer":0,"byteOffset":36,"byteLength":6,"target":34963}]"#,
            &format!(r#"{{"buffer":0,"byteOffset":36,"byteLength":6,"target":34963}},{{"buffer":0,"byteOffset":{t_off},"byteLength":{t_len}}},{{"buffer":0,"byteOffset":{o_off},"byteLength":{o_len}}}]"#),
        )
        .replace(
            r#"{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}]"#,
            r#"{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"},{"bufferView":2,"componentType":5126,"count":3,"type":"SCALAR","min":[0],"max":[1]},{"bufferView":3,"componentType":5126,"count":3,"type":"VEC3"}],
"animations":[{"samplers":[{"input":2,"output":3}],"channels":[{"sampler":0,"target":{"node":0,"path":"translation"}}]}]"#,
        );
    let r = run(&json, &b.0);
    assert_has(&r, "ACCESSOR_ANIMATION_INPUT_NON_INCREASING");
    assert_eq!(r.count(Severity::Error), 1, "{}", r.to_text());
}

#[test]
fn gltf_json_with_data_uri() {
    let bin = triangle_bin(&POS, &[0, 1, 2]);
    let uri = format!("data:application/octet-stream;base64,{}", b64(&bin));
    let json = TRIANGLE.replace(
        r#"{"byteLength":BUFLEN}"#,
        &format!(r#"{{"byteLength":{},"uri":"{uri}"}}"#, bin.len()),
    );
    let r = validate(
        json.as_bytes(),
        "t.gltf",
        &mut NoResolver,
        &Options::default(),
    );
    assert!(r.issues.is_empty(), "{}", r.to_text());
    assert_eq!(r.mime_type, "model/gltf+json");

    let wrong_len = TRIANGLE.replace(
        r#"{"byteLength":BUFLEN}"#,
        &format!(r#"{{"byteLength":48,"uri":"{uri}"}}"#),
    );
    let r = validate(
        wrong_len.as_bytes(),
        "t.gltf",
        &mut NoResolver,
        &Options::default(),
    );
    assert_has(&r, "BUFFER_BYTE_LENGTH_MISMATCH");
}

/// Robustness: no prefix and no single corrupted byte of a valid file may crash the validator.
#[test]
fn never_panics_on_corrupt_input() {
    let good = glb(
        &TRIANGLE.replace("BUFLEN", "44"),
        &triangle_bin(&POS, &[0, 1, 2]),
    );
    for n in 0..good.len() {
        validate(&good[..n], "x", &mut NoResolver, &Options::default());
    }
    for i in 0..good.len() {
        for flip in [0xFF, 0x01, 0x80] {
            let mut bad = good.clone();
            bad[i] ^= flip;
            validate(&bad, "x", &mut NoResolver, &Options::default());
        }
    }
}

#[test]
fn mcp_server_lists_and_runs_the_tool() {
    let init = nitpick::mcp::handle(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#, None).unwrap();
    assert!(init.contains(r#""serverInfo":{"name":"nitpick""#));
    assert!(
        nitpick::mcp::handle(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            None
        )
        .is_none()
    );
    let list =
        nitpick::mcp::handle(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, None).unwrap();
    assert!(list.contains("gltf_validate"));
    let missing = nitpick::mcp::handle(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"gltf_validate","arguments":{"path":"nope.glb"}}}"#, None).unwrap();
    assert!(missing.contains(r#""isError":true"#));
    let unknown = nitpick::mcp::handle(r#"{"jsonrpc":"2.0","id":4,"method":"bogus"}"#, None).unwrap();
    assert!(unknown.contains("-32601"));
}

#[test]
fn json_report_is_valid_json() {
    let r = run(TRIANGLE, &triangle_bin(&POS, &[0, 1, 9]));
    let json = r.to_json();
    let arena = nitpick::json::Arena::default();
    let parsed = nitpick::json::parse(&json, &arena).expect("report must be valid JSON");
    let n = parsed
        .get("issues")
        .and_then(|i| i.get("numErrors"))
        .and_then(|v| v.as_uint());
    assert_eq!(n, Some(r.count(Severity::Error) as u64));
}

fn b64(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                s.push(A[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

// ---- regression tests -------------------------------------------------------------------------

fn image_gltf(bytes: &[u8], mime: &str) -> String {
    format!(
        r#"{{"asset":{{"version":"2.0"}},"extensionsUsed":["EXT_texture_webp"],"images":[{{"uri":"data:{mime};base64,{}"}}]}}"#,
        b64(bytes)
    )
}

fn run_gltf(json: &str) -> Report {
    let opts = Options { glb: Some(false), ..Default::default() };
    validate(json.as_bytes(), "test.gltf", &mut NoResolver, &opts)
}

/// A WebP header cut after 14 or 15 bytes used to index past the end (`b[15]`) and abort.
#[test]
fn short_webp_header_is_an_error_not_a_panic() {
    let r = run_gltf(&image_gltf(b"RIFF\0\0\0\0WEBPVP", "image/webp"));
    assert_has(&r, "IMAGE_UNEXPECTED_EOS");
}

/// Every prefix of every image header, with and without a flipped byte: no panic.
#[test]
fn truncated_image_headers_never_panic() {
    let png: Vec<u8> = [
        &b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x04\0\0\0\x02\x08\x06\0\0\0"[..],
        &[0; 4],
        b"\0\0\0\x04gAMA\0\0\xb1\x8f",
        &[0; 4],
        b"\0\0\0\x09pHYs\0\0\0\x01\0\0\0\x02\0",
        &[0; 4],
        b"\0\0\0\0IDAT",
        &[0; 4],
    ]
    .concat();
    let jpeg: Vec<u8> = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 8, 8, 0, 3, 0, 5, 3, 0, 0];
    let mut webps = Vec::new();
    for tag in [b"VP8 ", b"VP8L", b"VP8X"] {
        let mut w = b"RIFF\0\0\0\0WEBP".to_vec();
        w.extend_from_slice(tag);
        w.extend_from_slice(&[0x2F; 20]);
        webps.push(w);
    }
    let ktx = b"\xABKTX 20\xBB\r\n\x1a\n\0\0\0\0\0\0\0\0".to_vec();
    let mut cases = vec![(png, "image/png"), (jpeg, "image/jpeg"), (ktx, "image/ktx2")];
    cases.extend(webps.into_iter().map(|w| (w, "image/webp")));
    for (bytes, mime) in cases {
        for n in 0..=bytes.len() {
            run_gltf(&image_gltf(&bytes[..n], mime));
            for i in 0..n {
                let mut bad = bytes[..n].to_vec();
                bad[i] ^= 0xFF;
                run_gltf(&image_gltf(&bad, mime));
            }
        }
    }
}

/// A chunk length near u32::MAX must not wrap the end offset (it did on 32-bit targets such as
/// wasm32, where the slice then panicked). `tests/models/chunk-wraps-u32.glb` is the same
/// file, so the CI job that compares native and WASM runs it through the WASM build too.
#[test]
fn glb_chunk_length_near_u32_max() {
    let mut g = glb(r#"{"asset":{"version":"2.0"}}"#, &[]);
    g.extend_from_slice(&0xFFFF_FFFCu32.to_le_bytes());
    g.extend_from_slice(b"BIN\0");
    let total = g.len() as u32;
    g[8..12].copy_from_slice(&total.to_le_bytes());
    let r = validate(&g, "x.glb", &mut NoResolver, &Options::default());
    assert_has(&r, "GLB_CHUNK_TOO_BIG");
    assert_has(&r, "GLB_UNEXPECTED_END_OF_CHUNK_DATA");
    let committed = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/models/chunk-wraps-u32.glb")).unwrap();
    assert_eq!(committed, g, "tests/models/chunk-wraps-u32.glb is out of date");
}

/// Dart's JSON decoder, and so Khronos, keeps the last of two equal keys.
#[test]
fn duplicate_keys_last_one_wins() {
    let ok = run_gltf(r#"{"asset":{"version":"1.0","version":"2.0"}}"#);
    assert!(ok.issues.is_empty(), "{}", ok.to_text());
    assert_has(&run_gltf(r#"{"asset":{"version":"2.0","version":"1.0"}}"#), "UNKNOWN_ASSET_MAJOR_VERSION");
}

/// A sparse accessor without a buffer view has no data behind its `count`. Expanding it for
/// the NORMAL check used to allocate count * 24 bytes: 10^15 elements from a 400-byte file.
#[test]
fn huge_unbacked_sparse_accessor_is_not_expanded() {
    let mut bin = vec![0u8; 4];
    bin.extend_from_slice(&[0.0f32, 0.0, 1.0].map(f32::to_le_bytes).concat());
    let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":BUFLEN}],
"bufferViews":[{"buffer":0,"byteLength":1},{"buffer":0,"byteOffset":4,"byteLength":12}],
"accessors":[{"componentType":5126,"count":1000000000000000,"type":"VEC3",
  "sparse":{"count":1,"indices":{"bufferView":0,"componentType":5121},"values":{"bufferView":1}}}],
"meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":0}}]}]}"#;
    run(json, &bin); // must return
}

/// With the sink full, the per-vertex checks stop building messages; the report is the same.
#[test]
fn many_bad_normals_stop_at_the_issue_limit() {
    let n = 5000;
    let mut b = Bin::default();
    let (p_off, p_len) = b.f32s(&vec![0.0; n * 3]);
    let (n_off, n_len) = b.f32s(&vec![0.5; n * 3]);
    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"buffers":[{{"byteLength":{}}}],
"bufferViews":[{{"buffer":0,"byteOffset":{p_off},"byteLength":{p_len},"target":34962}},{{"buffer":0,"byteOffset":{n_off},"byteLength":{n_len},"target":34962}}],
"accessors":[{{"bufferView":0,"componentType":5126,"count":{n},"type":"VEC3","min":[0,0,0],"max":[0,0,0]}},
             {{"bufferView":1,"componentType":5126,"count":{n},"type":"VEC3"}}],
"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1}},"mode":0}}]}}],
"nodes":[{{"mesh":0}}],"scenes":[{{"nodes":[0]}}],"scene":0}}"#,
        b.0.len()
    );
    let g = glb(&json, &b.0);
    let limited = validate(&g, "x.glb", &mut NoResolver, &Options { max_issues: 7, glb: None });
    assert_eq!(limited.issues.len(), 7);
    assert!(limited.truncated);
    let all = validate(&g, "x.glb", &mut NoResolver, &Options { max_issues: usize::MAX, glb: None });
    assert_eq!(all.issues.iter().filter(|i| i.code == "ACCESSOR_VECTOR3_NON_UNIT").count(), n);
    assert!(!all.truncated);
    assert_eq!(limited.issues[..], all.issues[..7]);
}

/// A scratch folder under the system temp dir, removed on drop.
struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("nitpick-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("root/sub")).unwrap();
        TempDir(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn root_refuses_everything_outside_it() {
    use nitpick::Resolver;
    let t = TempDir::new("root");
    let root = t.0.join("root").canonicalize().unwrap();
    std::fs::write(root.join("sub/in.bin"), [1, 2, 3]).unwrap();
    std::fs::write(t.0.join("secret.bin"), [9; 8]).unwrap();
    let secret = t.0.join("secret.bin").canonicalize().unwrap();

    let mut r = nitpick::FsResolver::for_file(&root.join("sub/model.gltf"), Some(root.clone()));
    assert_eq!(r.load("in.bin"), Some(Ok(vec![1, 2, 3])));
    assert_eq!(r.load("../sub/in.bin"), Some(Ok(vec![1, 2, 3])));
    let refused = |r: &mut nitpick::FsResolver, uri: &str| match r.load(uri) {
        Some(Err(e)) => assert!(e.contains("outside the allowed root"), "{uri}: {e}"),
        other => panic!("{uri} was not refused: {other:?}"),
    };
    refused(&mut r, "../../secret.bin");
    refused(&mut r, secret.to_str().unwrap());
    refused(&mut r, "/etc/passwd");
    // Refused by its text, without contacting the (non-existent) server.
    refused(&mut r, "//nitpick-no-such-host.invalid/share/x.bin");
    if cfg!(windows) {
        refused(&mut r, r"\\nitpick-no-such-host.invalid\share\x.bin");
    }

    // The model itself, through the path API and through the MCP tool.
    let err = nitpick::validate_path(&secret, Some(root.clone()), &Options::default()).unwrap_err();
    assert!(err.contains("outside the allowed root"), "{err}");
    let call = format!(
        r#"{{"jsonrpc":"2.0","id":"a\"b","method":"tools/call","params":{{"name":"gltf_validate","arguments":{{"path":{}}}}}}}"#,
        nitpick::report::q(secret.to_str().unwrap())
    );
    let reply = nitpick::mcp::handle(&call, Some(&root)).unwrap();
    assert!(reply.contains("outside the allowed root") && reply.contains(r#""isError":true"#), "{reply}");
    assert!(reply.contains(r#""id":"a\"b""#), "{reply}");
}

/// A model inside the root whose buffer points outside it: IO_ERROR, and the bytes are not read.
#[test]
fn root_applies_to_external_buffers() {
    let t = TempDir::new("ext");
    let root = t.0.join("root").canonicalize().unwrap();
    std::fs::write(t.0.join("secret.bin"), [0; 4]).unwrap();
    let model = root.join("sub/model.gltf");
    std::fs::write(&model, r#"{"asset":{"version":"2.0"},"buffers":[{"uri":"../../secret.bin","byteLength":4}]}"#).unwrap();
    let root_copy = root.clone();
    let r = nitpick::validate_path(&model, Some(root), &Options::default()).unwrap();
    let io: Vec<_> = r.issues.iter().filter(|i| i.code == "IO_ERROR").collect();
    assert_eq!(io.len(), 1, "{}", r.to_text());
    assert!(io[0].message.contains("outside the allowed root"));
    // A relative path that stays inside the root still loads.
    std::fs::write(root_copy.join("data.bin"), [0; 4]).unwrap();
    std::fs::write(&model, r#"{"asset":{"version":"2.0"},"buffers":[{"uri":"../data.bin","byteLength":4}]}"#).unwrap();
    let r = nitpick::validate_path(&model, Some(root_copy.clone()), &Options::default()).unwrap();
    assert!(!codes(&r).contains(&"IO_ERROR"), "{}", r.to_text());
    std::fs::write(&model, r#"{"asset":{"version":"2.0"},"buffers":[{"uri":"../../secret.bin","byteLength":4}]}"#).unwrap();
    // Without a root the same file loads.
    let r = nitpick::validate_path(&model, None, &Options::default()).unwrap();
    assert!(!codes(&r).contains(&"IO_ERROR"), "{}", r.to_text());
}

/// Every reply must be one line of valid JSON, whatever the request's id looks like.
#[test]
fn mcp_replies_are_valid_json() {
    for req in [
        r#"{"jsonrpc":"2.0","id":1e400,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":-0.5,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":"x\ny","method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":[1],"method":"nope"}"#,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"other"}}"#,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"gltf_validate","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":7,"method":"initialize","params":{"protocolVersion":"\"}"}}"#,
        "not json",
        "[]",
        "5",
    ] {
        let reply = nitpick::mcp::handle(req, None).expect("a request with an id gets a reply");
        assert!(!reply.contains('\n'), "{reply}");
        let arena = nitpick::json::Arena::default();
        let v = nitpick::json::parse(&reply, &arena).unwrap_or_else(|e| panic!("{req} -> {reply}: {e:?}"));
        assert_eq!(v.get("jsonrpc").and_then(|j| j.as_str()), Some("2.0"));
    }
}

/// The verdict must not depend on the issue limit: an error past the limit still fails.
#[test]
fn errors_past_the_issue_limit_still_fail() {
    let bad = glb(&TRIANGLE.replace("BUFLEN", "44"), &triangle_bin(&POS, &[0, 1, 9]));
    for max_issues in [0, 1, 100] {
        let r = validate(&bad, "x.glb", &mut NoResolver, &Options { max_issues, glb: None });
        assert!(!r.passes(false), "max_issues = {max_issues}");
    }
    let hidden = validate(&bad, "x.glb", &mut NoResolver, &Options { max_issues: 0, glb: None });
    assert!(hidden.issues.is_empty() && hidden.truncated && hidden.dropped_errors > 0);
}

/// MCP protocol details: unknown tools and non-requests are protocol errors, and the server
/// only agrees to protocol revisions it knows.
#[test]
fn mcp_protocol_errors_and_version() {
    let h = |req: &str| nitpick::mcp::handle(req, None).unwrap();
    assert!(h(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"other"}}"#).contains("-32602"));
    assert!(h("[]").contains("-32600"));
    assert!(h(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#).contains(r#""protocolVersion":"2024-11-05""#));
    assert!(h(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#).contains(r#""protocolVersion":"2025-06-18""#));
}

/// The same message for a file outside the root and for one that does not exist.
#[test]
fn root_refusal_does_not_reveal_what_exists() {
    let t = TempDir::new("oracle");
    let root = t.0.join("root").canonicalize().unwrap();
    std::fs::write(t.0.join("secret.glb"), [0; 4]).unwrap();
    let there = nitpick::validate_path(&t.0.join("secret.glb"), Some(root.clone()), &Options::default()).unwrap_err();
    let missing = nitpick::validate_path(&t.0.join("nothing.glb"), Some(root), &Options::default()).unwrap_err();
    assert_eq!(there.replace("secret", "X"), missing.replace("nothing", "X"));
}

/// Khronos reports a byte order mark and still validates the rest of the file.
#[test]
fn bom_is_reported_and_validation_goes_on() {
    let mut bytes = b"\xEF\xBB\xBF".to_vec();
    bytes.extend_from_slice(br#"{"asset":{"version":"2.0"},"scene":7}"#);
    let r = validate(&bytes, "x.gltf", &mut NoResolver, &Options { glb: Some(false), ..Default::default() });
    assert_has(&r, "INVALID_JSON");
    assert_has(&r, "UNRESOLVED_REFERENCE");
    assert!(r.info.is_some());
}

/// Like Khronos, nothing past the asset object is read unless it declares glTF 2.x, and the
/// report then has no `info` block.
#[test]
fn stops_at_an_unusable_asset() {
    for json in [
        r#"{"asset":{"version":"1.0"},"scene":7}"#,
        r#"{"asset":{"version":"two"},"scene":7}"#,
        r#"{"asset":[],"scene":7}"#,
        r#"{"scene":7}"#,
    ] {
        let r = run_gltf(json);
        assert!(!codes(&r).contains(&"UNRESOLVED_REFERENCE"), "{json}: {}", r.to_text());
        assert!(r.info.is_none(), "{json}");
        assert!(!r.to_json().contains("\"info\""), "{json}");
        assert!(!r.passes(false), "{json}");
    }
    assert!(run_gltf(r#"{"asset":{"version":"2.1"}}"#).info.is_some());
}

// ---- structured fuzzing ---------------------------------------------------------------------

/// A model that touches most of the validator: skin, animation, sparse accessor, morph
/// target, material with textures and extensions, images as data URIs, camera, lights.
fn rich_model() -> (String, Vec<u8>) {
    let mut b = Bin::default();
    let mut views = Vec::new();
    let mut view = |r: (usize, usize)| {
        views.push(format!(r#"{{"buffer":0,"byteOffset":{},"byteLength":{}}}"#, r.0, r.1));
        views.len() - 1
    };
    let pos = view(b.f32s(&POS));
    let nrm = view(b.f32s(&[0., 0., 1., 0., 0., 1., 0., 0., 1.]));
    let tan = view(b.f32s(&[1., 0., 0., 1., 1., 0., 0., 1., 1., 0., 0., -1.]));
    let uv = view(b.f32s(&[0., 0., 1., 0., 0., 1.]));
    let joints = {
        let start = b.0.len();
        b.0.extend_from_slice(&[0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        view(b.end(start))
    };
    let weights = view(b.f32s(&[0.5, 0.5, 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.]));
    let idx = view(b.u16s(&[0, 1, 2]));
    let ibm = view(b.f32s(&[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.]));
    let times = view(b.f32s(&[0., 1.]));
    let moves = view(b.f32s(&[0., 0., 0., 1., 0., 0.]));
    let turns = view(b.f32s(&[0., 0., 0., 1., 0., 0., 0., 1.]));
    let sparse_idx = view(b.u16s(&[1]));
    let sparse_val = view(b.f32s(&[0., 0., 2.]));
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x04\0\0\0\x02\x08\x06\0\0\0\0\0\0\0\0\0\0\0IDAT\0\0\0\0";
    let png = b64(PNG);
    let image = {
        let start = b.0.len();
        b.0.extend_from_slice(PNG);
        view(b.end(start))
    };
    let json = format!(
        r#"{{"asset":{{"version":"2.0","minVersion":"2.0","generator":"fuzz seed"}},"scene":0,
"extensionsUsed":["KHR_lights_punctual","KHR_materials_emissive_strength","KHR_texture_transform","KHR_materials_variants"],
"scenes":[{{"nodes":[0,3]}}],
"nodes":[{{"mesh":0,"skin":0,"children":[1]}},{{"children":[2],"translation":[0,1,0]}},{{"rotation":[0,0,0,1],"scale":[1,1,1]}},
         {{"camera":0,"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1],"extensions":{{"KHR_lights_punctual":{{"light":0}}}}}}],
"cameras":[{{"type":"perspective","perspective":{{"yfov":1,"znear":0.1,"zfar":10,"aspectRatio":1.5}}}}],
"skins":[{{"joints":[1,2],"skeleton":1,"inverseBindMatrices":7}}],
"meshes":[{{"weights":[0.5],"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1,"TANGENT":2,"TEXCOORD_0":3,"JOINTS_0":4,"WEIGHTS_0":5}},
  "indices":6,"material":0,"mode":4,"targets":[{{"POSITION":11}}],"extensions":{{"KHR_materials_variants":{{"mappings":[{{"material":0,"variants":[0]}}]}}}}}}]}}],
"materials":[{{"alphaMode":"MASK","alphaCutoff":0.5,"doubleSided":true,"emissiveFactor":[1,1,1],
  "pbrMetallicRoughness":{{"baseColorFactor":[1,1,1,1],"metallicFactor":1,"roughnessFactor":1,"baseColorTexture":{{"index":0,"texCoord":0,
    "extensions":{{"KHR_texture_transform":{{"offset":[0,0],"scale":[1,1],"rotation":0}}}}}}}},
  "normalTexture":{{"index":0,"scale":1}},"occlusionTexture":{{"index":0,"strength":1}},
  "extensions":{{"KHR_materials_emissive_strength":{{"emissiveStrength":2}}}}}}],
"textures":[{{"sampler":0,"source":0}}],"samplers":[{{"magFilter":9729,"minFilter":9987,"wrapS":10497,"wrapT":33071}}],
"images":[{{"uri":"data:image/png;base64,{png}"}},{{"bufferView":{image},"mimeType":"image/png"}}],
"animations":[{{"samplers":[{{"input":8,"output":9,"interpolation":"LINEAR"}},{{"input":8,"output":10,"interpolation":"STEP"}}],
  "channels":[{{"sampler":0,"target":{{"node":1,"path":"translation"}}}},{{"sampler":1,"target":{{"node":2,"path":"rotation"}}}}]}}],
"extensions":{{"KHR_lights_punctual":{{"lights":[{{"type":"spot","color":[1,1,1],"intensity":1,"spot":{{"innerConeAngle":0,"outerConeAngle":0.5}}}}]}},
  "KHR_materials_variants":{{"variants":[{{"name":"a"}}]}}}},
"buffers":[{{"byteLength":{len}}}],
"bufferViews":[{views}],
"accessors":[{{"bufferView":{pos},"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}},
  {{"bufferView":{nrm},"componentType":5126,"count":3,"type":"VEC3"}},{{"bufferView":{tan},"componentType":5126,"count":3,"type":"VEC4"}},
  {{"bufferView":{uv},"componentType":5126,"count":3,"type":"VEC2"}},{{"bufferView":{joints},"componentType":5121,"count":3,"type":"VEC4"}},
  {{"bufferView":{weights},"componentType":5126,"count":3,"type":"VEC4"}},{{"bufferView":{idx},"componentType":5123,"count":3,"type":"SCALAR"}},
  {{"bufferView":{ibm},"componentType":5126,"count":2,"type":"MAT4"}},
  {{"bufferView":{times},"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]}},
  {{"bufferView":{moves},"componentType":5126,"count":2,"type":"VEC3"}},{{"bufferView":{turns},"componentType":5126,"count":2,"type":"VEC4"}},
  {{"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[0,0,2],
    "sparse":{{"count":1,"indices":{{"bufferView":{sparse_idx},"componentType":5123}},"values":{{"bufferView":{sparse_val}}}}}}}]}}"#,
        len = b.0.len(),
        views = views.join(",")
    );
    (json, b.0)
}

#[test]
fn rich_model_is_valid_enough_to_exercise_the_validator() {
    let (json, bin) = rich_model();
    let r = validate(&glb(&json, &bin), "rich.glb", &mut NoResolver, &Options { max_issues: usize::MAX, glb: None });
    // The seed must parse and reach the data checks; a seed that is rejected at the door
    // would make the fuzz test below test nothing.
    let info = r.info.as_ref().expect("seed stops at the asset object");
    assert_eq!((info.draw_call_count, info.total_vertex_count, info.animation_count), (1, 3, 1), "{}", r.to_text());
    assert_eq!(r.count(Severity::Error), 0, "{}", r.to_text());
}

/// Structured fuzzing: swap numbers and strings in the JSON for boundary values and flip
/// bytes in the binary chunk, then validate. Nothing may panic, including on integer overflow
/// in debug builds, and every report must be valid JSON. Runs a fixed sequence, so a failure
/// is reproducible; the message names the seed and the step.
#[test]
fn structured_fuzz_never_panics() {
    const NUMBERS: &[&str] = &[
        "0", "-1", "1", "2", "3", "4", "7", "255", "256", "65535", "65536", "2147483647", "4294967295", "4294967296", "4294967299",
        "9007199254740992", "9007199254740993", "18446744073709551616", "1e308", "-1e308", "1e400", "0.5", "-0.0", "1e-320", "5120",
        "5121", "5123", "5125", "5126", "34962", "34963",
    ];
    const VALUES: &[&str] = &[
        "null", "true", "[]", "{}", "[0]", "[-1]", "[[]]", "\"\"", "\"VEC4\"", "\"MAT4\"", "\"SCALAR\"", "\"MAT2\"", "\"CUBICSPLINE\"",
        "\"weights\"", "\"rotation\"", "\"BLEND\"", "\"spot\"", "\"image/webp\"", "\"data:,\"", "\"data:image/png;base64,AAAA\"",
        "\"data:application/octet-stream;base64,AAAAAAAAAAAAAAAA\"", "\"..\"", "\":\"", "\"a%zz b\"",
    ];
    // Tokens worth replacing: numbers and strings (start, end).
    fn tokens(s: &[u8]) -> Vec<(usize, usize)> {
        let (mut out, mut i) = (Vec::new(), 0);
        while i < s.len() {
            let start = i;
            if s[i] == b'"' {
                i += 1;
                while i < s.len() && s[i] != b'"' {
                    i += 1 + (s[i] == b'\\') as usize;
                }
                i = (i + 1).min(s.len());
                out.push((start, i));
            } else if s[i] == b'-' || s[i].is_ascii_digit() {
                while i < s.len() && (s[i].is_ascii_digit() || b"+-.eE".contains(&s[i])) {
                    i += 1;
                }
                out.push((start, i));
            } else {
                i += 1;
            }
        }
        out
    }
    let robot = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/models/robot.glb")).unwrap();
    let robot_json_len = u32::from_le_bytes(robot[12..16].try_into().unwrap()) as usize;
    let (rich_json, rich_bin) = rich_model();
    let seeds: Vec<(&str, Vec<u8>, Vec<u8>)> = vec![
        ("triangle", TRIANGLE.replace("BUFLEN", "44").into_bytes(), triangle_bin(&POS, &[0, 1, 2])),
        ("robot", robot[20..20 + robot_json_len].to_vec(), robot[28 + robot_json_len..].to_vec()),
        ("rich", rich_json.into_bytes(), rich_bin),
    ];
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move |k: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % k.max(1) as u64) as usize
    };
    for (name, json, bin) in &seeds {
        for step in 0..4000 {
            let mut j = json.clone();
            for _ in 0..1 + rnd(4) {
                let t = tokens(&j);
                let (a, b) = t[rnd(t.len())];
                let new = if rnd(3) == 0 { VALUES[rnd(VALUES.len())] } else { NUMBERS[rnd(NUMBERS.len())] };
                j.splice(a..b, new.bytes());
            }
            let mut bin = bin.clone();
            if rnd(3) == 0 {
                for _ in 0..1 + rnd(8) {
                    let at = rnd(bin.len());
                    bin[at] = rnd(256) as u8;
                }
            }
            let text = String::from_utf8(j).unwrap();
            let max_issues = [usize::MAX, 100, 3][step % 3];
            let r = validate(&glb(&text, &bin), "fuzz.glb", &mut NoResolver, &Options { max_issues, glb: None });
            let arena = nitpick::json::Arena::default();
            let out = r.to_json();
            assert!(nitpick::json::parse(&out, &arena).is_ok(), "seed {name}, step {step}: report is not JSON\n{text}");
            assert!(r.issues.len() <= max_issues, "seed {name}, step {step}");
        }
    }
}

/// Shapes that once took quadratic time: a long chain of nodes that are all joints and all
/// carry the skinned mesh, and a long list of extension names. Generous bound, debug included.
#[test]
fn deep_skeletons_and_long_lists_stay_fast() {
    let n = 30_000;
    let nodes: Vec<String> = (0..n)
        .map(|i| if i + 1 < n { format!(r#"{{"children":[{}],"skin":0,"mesh":0,"translation":[1,0,0]}}"#, i + 1) } else { r#"{"skin":0,"mesh":0}"#.to_string() })
        .collect();
    let joints: Vec<String> = (0..n).map(|i| i.to_string()).collect();
    let exts: Vec<String> = (0..n).map(|i| format!("\"VENDOR_x{i}\"")).collect();
    let json = format!(
        r#"{{"asset":{{"version":"2.0"}},"extensionsUsed":[{}],"nodes":[{}],"skins":[{{"joints":[{}],"skeleton":0}}],
"scenes":[{{"nodes":[0]}}],"meshes":[{{"primitives":[{{"attributes":{{}}}}]}}]}}"#,
        exts.join(","),
        nodes.join(","),
        joints.join(",")
    );
    let start = std::time::Instant::now();
    let r = run_gltf(&json);
    let took = start.elapsed();
    assert!(r.truncated);
    assert!(took.as_secs() < 20, "took {took:?}");
}

// ---- rules found by comparing against the Khronos binary on randomly broken models --------------

/// One accessor must not serve two purposes (here: vertex attribute and indices).
#[test]
fn accessor_used_two_ways_is_reported() {
    let json = TRIANGLE.replace(r#""indices":1"#, r#""indices":0"#);
    assert_has(&run(&json, &triangle_bin(&POS, &[0, 1, 2])), "ACCESSOR_USAGE_OVERRIDE");
}

/// A reference to a collection element that is not an object is unresolved, like one past
/// the end: Khronos never read that element.
#[test]
fn reference_to_a_non_object_is_unresolved() {
    let r = run_gltf(r#"{"asset":{"version":"2.0"},"scenes":[[1,2]],"scene":0}"#);
    let unresolved: Vec<_> = r.issues.iter().filter(|i| i.code == "UNRESOLVED_REFERENCE").map(|i| i.pointer.as_str()).collect();
    assert_eq!(unresolved, ["/scene"], "{}", r.to_text());
}

/// An accessor without a usable `componentType` is still an accessor: what uses it is
/// checked against what it does declare, and no data is read through it.
#[test]
fn incomplete_accessor_is_still_checked_where_used() {
    let json = TRIANGLE.replace(r#""componentType":5126,"count":3,"type":"VEC3""#, r#""componentType":"x","count":3,"type":"VEC3""#);
    let r = run(&json, &triangle_bin(&POS, &[0, 1, 2]));
    let format = r.issues.iter().find(|i| i.code == "MESH_PRIMITIVE_ATTRIBUTES_ACCESSOR_INVALID_FORMAT").unwrap_or_else(|| panic!("{}", r.to_text()));
    assert!(format.message.contains("'{VEC3, null}'"), "{}", format.message);
    assert!(!codes(&r).contains(&"ACCESSOR_MIN_MISMATCH"));
}

/// A draw mode outside 0..=6 is a range error and switches off the count-against-mode check.
#[test]
fn unknown_draw_mode() {
    let json = TRIANGLE.replace(r#""indices":1"#, r#""indices":1,"mode":7"#);
    let r = run(&json, &triangle_bin(&POS, &[0, 1, 2]));
    assert_has(&r, "VALUE_NOT_IN_RANGE");
    assert!(!codes(&r).contains(&"MESH_PRIMITIVE_INCOMPATIBLE_MODE"), "{}", r.to_text());
}

/// Khronos holds a node matrix as 32-bit floats and tests it by splitting it into
/// translation, rotation and scale and putting it back together.
#[test]
fn node_matrix_must_decompose() {
    let with = |m: &str| run_gltf(&format!(r#"{{"asset":{{"version":"2.0"}},"nodes":[{{"matrix":[{m}],"children":[1]}},{{"name":"x","mesh":0}}],"meshes":[{{"primitives":[{{"attributes":{{"_A":0}}}}]}}]}}"#));
    assert_has(&with("1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1.00000000001"), "NODE_MATRIX_DEFAULT");
    assert_has(&with("1,1,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1"), "NODE_MATRIX_NON_TRS"); // shear
    assert_has(&with("0,0,0,0, 0,0,0,0, 0,0,0,0, 0,0,0,1"), "NODE_MATRIX_NON_TRS"); // determinant 0
    let scaled = with("2,0,0,0, 0,-1,0,0, 0,0,3,0, 1,2,3,1");
    assert!(!codes(&scaled).iter().any(|c| c.starts_with("NODE_MATRIX")), "{}", scaled.to_text());
}

/// A relative path given to the MCP tool is looked up inside the root, and the report names
/// the file as the client did.
#[test]
fn mcp_relative_paths_are_inside_the_root() {
    let models = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/models").canonicalize().unwrap();
    let call = |path: &str| {
        let req = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"gltf_validate","arguments":{{"path":"{path}"}}}}}}"#);
        nitpick::mcp::handle(&req, Some(&models)).unwrap()
    };
    let found = call("robot.glb");
    assert!(found.contains("ACCESSOR_INDEX_OOB") && found.contains(r#"\"uri\":\"robot.glb\""#), "{found}");
    let escape = call("../validate.rs");
    assert!(escape.contains("outside the allowed root") && !escape.contains("tests"), "{escape}");
}
