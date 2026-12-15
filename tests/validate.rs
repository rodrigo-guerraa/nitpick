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
    assert_eq!(r.info.total_triangle_count, 1);
    assert_eq!(r.info.total_vertex_count, 3);
    assert!(r.info.has_default_scene);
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
        r#""nodes":[{"mesh":0,"rotation":[0,0,0,2]}]"#,
    );
    assert_has(&run(&rotated, &bin), "ROTATION_NON_UNIT");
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
