//! The glTF 2.0 rules. The extension lists are read first, then one pass per top-level
//! collection in dependency order: buffers -> bufferViews -> accessors -> samplers -> images ->
//! textures -> materials -> meshes -> cameras -> nodes -> skins -> scenes -> animations. The
//! checks that read accessor data and the "unused object" passes come last.

use crate::data::*;
use crate::image;
use crate::json::Value;
use crate::report::{Info, Optional, Req, Required, Sink};
use crate::uri::{self, Uri};
use std::borrow::Cow;

/// Loads external resources (`"uri": "scene.bin"`). The core never touches the file system
/// itself, so the same code runs in a CLI, an MCP server or a browser.
pub trait Resolver {
    /// `None` means this host cannot load files at all (data checks are then skipped).
    fn load(&mut self, uri: &str) -> Option<Result<Vec<u8>, String>>;
}

pub struct NoResolver;
impl Resolver for NoResolver {
    fn load(&mut self, _: &str) -> Option<Result<Vec<u8>, String>> {
        None
    }
}

#[derive(Clone, Copy)]
enum Coll {
    Accessors,
    Animations,
    Buffers,
    BufferViews,
    Cameras,
    Images,
    Materials,
    Meshes,
    Nodes,
    Samplers,
    Scenes,
    Skins,
    Textures,
}
use Coll::*;

const NAMES: [&str; 13] = [
    "accessors",
    "animations",
    "buffers",
    "bufferViews",
    "cameras",
    "images",
    "materials",
    "meshes",
    "nodes",
    "samplers",
    "scenes",
    "skins",
    "textures",
];

const ROOT_PROPS: [&str; 17] = [
    "asset",
    "accessors",
    "animations",
    "buffers",
    "bufferViews",
    "cameras",
    "images",
    "materials",
    "meshes",
    "nodes",
    "samplers",
    "scene",
    "scenes",
    "skins",
    "textures",
    "extensionsUsed",
    "extensionsRequired",
];

/// One step of a JSON pointer, kept borrowed until a message needs the text.
#[derive(Clone, Copy)]
enum Seg<'a> {
    Raw(&'a str),
    Key(&'a str),
    Idx(usize),
}

/// `base + "/" + key` without the `format!` machinery (this runs for every object).
fn join(base: &str, key: &str) -> String {
    let mut s = String::with_capacity(base.len() + key.len() + 1);
    s.push_str(base);
    s.push('/');
    s.push_str(key);
    s
}

/// `base + "/" + i`, with a hand-rolled integer writer.
fn join_idx(base: &str, i: usize) -> String {
    let mut digits = [0u8; 20];
    let mut n = i;
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let mut s = String::with_capacity(base.len() + 21);
    s.push_str(base);
    s.push('/');
    // ASCII digits are always valid UTF-8, so this cannot fail.
    s.push_str(std::str::from_utf8(&digits[at..]).unwrap());
    s
}

/// The properties of the object at `path` that hold further objects in the glTF schema, for
/// the extension walk. None inside an extension body, where everything is walked.
fn known_children(path: &[Seg]) -> Option<&'static [&'static str]> {
    let mut keys = ["", ""];
    let mut n = 0;
    for seg in path {
        match seg {
            Seg::Idx(_) => {}
            Seg::Raw(_) | Seg::Key("extensions") => return None,
            Seg::Key(k) => {
                if n < 2 {
                    keys[n] = k;
                }
                n += 1;
            }
        }
    }
    Some(match (n, keys[0], keys[1]) {
        (0, ..) => &ROOT_PROPS,
        (1, "accessors", _) => &["sparse"],
        (1, "animations", _) => &["channels", "samplers"],
        (1, "cameras", _) => &["orthographic", "perspective"],
        (1, "materials", _) => &["pbrMetallicRoughness", "normalTexture", "occlusionTexture", "emissiveTexture"],
        (1, "meshes", _) => &["primitives"],
        (2, "accessors", "sparse") => &["indices", "values"],
        (2, "animations", "channels") => &["target"],
        (2, "materials", "pbrMetallicRoughness") => &["baseColorTexture", "metallicRoughnessTexture"],
        _ => &[],
    })
}

fn render(path: &[Seg]) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    for seg in path {
        let _ = match seg {
            Seg::Raw(r) => write!(s, "{r}"),
            Seg::Key(k) => write!(s, "/{}", crate::report::esc(k)),
            Seg::Idx(i) => write!(s, "/{i}"),
        };
    }
    s
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Usage {
    Vertex,
    Index,
    Ibm,
    Image,
    Other,
}

/// What an accessor is used for. One accessor must not serve two of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccUse {
    VertexAttribute,
    PrimitiveIndices,
    AnimationInput,
    AnimationOutput,
    Ibm,
}

impl AccUse {
    /// The name Khronos uses in messages.
    fn name(self) -> &'static str {
        match self {
            AccUse::VertexAttribute => "VertexAttribute",
            AccUse::PrimitiveIndices => "PrimitiveIndices",
            AccUse::AnimationInput => "AnimationInput",
            AccUse::AnimationOutput => "AnimationOutput",
            AccUse::Ibm => "IBM",
        }
    }

    /// How the accessor's buffer view is used as a result.
    fn view(self) -> Usage {
        match self {
            AccUse::VertexAttribute => Usage::Vertex,
            AccUse::PrimitiveIndices => Usage::Index,
            AccUse::Ibm => Usage::Ibm,
            AccUse::AnimationInput | AccUse::AnimationOutput => Usage::Other,
        }
    }
}

impl Usage {
    /// The name Khronos uses in messages.
    fn name(self) -> &'static str {
        match self {
            Usage::Vertex => "VertexBuffer",
            Usage::Index => "IndexBuffer",
            Usage::Ibm => "IBM",
            Usage::Image => "Image",
            Usage::Other => "Other",
        }
    }
}


const IDENTITY: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

struct BufferView {
    buffer: usize,
    offset: u64,
    length: u64,
    stride: Option<u64>,
}

#[derive(Default, Clone, Copy)]
struct MeshFacts {
    skinned: bool,
    /// Morph targets of the first primitive; None if it has no usable `targets` list.
    first_targets: Option<usize>,
    /// The mesh has a usable `primitives` list. Without one, nodes check nothing against it.
    has_prims: bool,
    /// The mesh has a readable `weights` list.
    has_weights: bool,
}

/// What a mesh primitive contributes to its mesh: JOINTS sets that count (0 when they do not
/// pair up with WEIGHTS) and morph targets.
#[derive(Default, Clone, Copy)]
struct PrimFacts {
    joints: usize,
    targets: Option<usize>,
}

/// Every element of a top-level collection with its JSON pointer.
fn items<'r, 'd>(
    root: &'r Value<'d>,
    c: Coll,
) -> impl Iterator<Item = (usize, &'r Value<'d>, String)> {
    let name = NAMES[c as usize];
    root.get(name)
        .and_then(Value::as_array)
        .unwrap_or(&[])
        .iter()
        .enumerate()
        .map(move |(i, v)| (i, v, join_idx(&join("", name), i)))
}

/// Khronos's `isTrsDecomposable`, on the matrix as it stores it (32-bit floats, column-major):
/// last row 0 0 0 1, a non-zero determinant, and a matrix that comes back the same after being
/// split into translation, rotation and scale and put together again. The steps follow the
/// Dart `vector_math` package (`Matrix4.decompose`, `Quaternion.setFromRotation`,
/// `setFromTranslationRotationScale`, `absoluteError`), including its rounding to f32 at
/// every store, because the verdict on a borderline matrix depends on them.
fn trs_decomposable(m: &[f32; 16]) -> bool {
    if m[3] != 0.0 || m[7] != 0.0 || m[11] != 0.0 || m[15] != 1.0 {
        return false;
    }
    let d = |k: usize| m[k] as f64;
    let determinant = {
        let det2_01_01 = d(0) * d(5) - d(1) * d(4);
        let det2_01_02 = d(0) * d(6) - d(2) * d(4);
        let det2_01_03 = d(0) * d(7) - d(3) * d(4);
        let det2_01_12 = d(1) * d(6) - d(2) * d(5);
        let det2_01_13 = d(1) * d(7) - d(3) * d(5);
        let det2_01_23 = d(2) * d(7) - d(3) * d(6);
        let det3_201_012 = d(8) * det2_01_12 - d(9) * det2_01_02 + d(10) * det2_01_01;
        let det3_201_013 = d(8) * det2_01_13 - d(9) * det2_01_03 + d(11) * det2_01_01;
        let det3_201_023 = d(8) * det2_01_23 - d(10) * det2_01_03 + d(11) * det2_01_02;
        let det3_201_123 = d(9) * det2_01_23 - d(10) * det2_01_13 + d(11) * det2_01_12;
        -det3_201_123 * d(12) + det3_201_023 * d(13) - det3_201_013 * d(14) + det3_201_012 * d(15)
    };
    if determinant == 0.0 {
        return false;
    }
    let len = |a: usize| (d(a) * d(a) + d(a + 1) * d(a + 1) + d(a + 2) * d(a + 2)).sqrt();
    let (mut sx, sy, sz) = (len(0), len(4), len(8));
    if determinant < 0.0 {
        sx = -sx;
    }
    // Rotation matrix: the three columns divided by their scale, stored as f32.
    let mut r = [0f32; 9];
    for (col, s) in [sx, sy, sz].into_iter().enumerate() {
        for row in 0..3 {
            r[col * 3 + row] = (d(col * 4 + row) * (1.0 / s)) as f32;
        }
    }
    let rr = |row: usize, col: usize| r[col * 3 + row] as f64;
    // Quaternion from the rotation matrix, stored as f32.
    let mut q = [0f32; 4];
    let trace = rr(0, 0) + rr(1, 1) + rr(2, 2);
    if trace > 0.0 {
        let mut s = (trace + 1.0).sqrt();
        q[3] = (s * 0.5) as f32;
        s = 0.5 / s;
        q[0] = ((rr(2, 1) - rr(1, 2)) * s) as f32;
        q[1] = ((rr(0, 2) - rr(2, 0)) * s) as f32;
        q[2] = ((rr(1, 0) - rr(0, 1)) * s) as f32;
    } else {
        let i = if rr(0, 0) < rr(1, 1) { if rr(1, 1) < rr(2, 2) { 2 } else { 1 } } else if rr(0, 0) < rr(2, 2) { 2 } else { 0 };
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let mut s = (rr(i, i) - rr(j, j) - rr(k, k) + 1.0).sqrt();
        q[i] = (s * 0.5) as f32;
        s = 0.5 / s;
        q[3] = ((rr(k, j) - rr(j, k)) * s) as f32;
        q[j] = ((rr(j, i) + rr(i, j)) * s) as f32;
        q[k] = ((rr(k, i) + rr(i, k)) * s) as f32;
    }
    let (x, y, z, w) = (q[0] as f64, q[1] as f64, q[2] as f64, q[3] as f64);
    let (sx, sy, sz) = (sx as f32 as f64, sy as f32 as f64, sz as f32 as f64);
    let (x2, y2, z2) = (x + x, y + y, z + z);
    let (xx, xy, xz, yy, yz, zz) = (x * x2, x * y2, x * z2, y * y2, y * z2, z * z2);
    let (wx, wy, wz) = (w * x2, w * y2, w * z2);
    let back: [f32; 16] = [
        ((1.0 - (yy + zz)) * sx) as f32,
        ((xy + wz) * sx) as f32,
        ((xz - wy) * sx) as f32,
        0.0,
        ((xy - wz) * sy) as f32,
        ((1.0 - (xx + zz)) * sy) as f32,
        ((yz + wx) * sy) as f32,
        0.0,
        ((xz + wy) * sz) as f32,
        ((yz - wx) * sz) as f32,
        ((1.0 - (xx + yy)) * sz) as f32,
        0.0,
        m[12],
        m[13],
        m[14],
        1.0,
    ];
    // `absoluteError` compares the two matrices' infinity norms (largest column sum).
    let norm = |a: &[f32; 16]| (0..4).map(|c| (0..4).map(|row| (a[c * 4 + row] as f64).abs()).sum::<f64>()).fold(0.0, f64::max);
    (norm(&back) - norm(m)).abs() < 0.00005
}

fn parse_version(s: &str) -> Option<(u64, u64)> {
    let (a, b) = s.split_once('.')?;
    let num = |x: &str| {
        (!x.is_empty() && x.bytes().all(|c| c.is_ascii_digit()))
            .then(|| x.parse().ok())
            .flatten()
    };
    Some((num(a)?, num(b)?))
}

/// `TEXCOORD_1` -> ("TEXCOORD", Some(1)); `POSITION` -> ("POSITION", None); `_CUSTOM` -> ("_", None);
/// None for a name Khronos calls invalid. The set number is read the way Khronos reads it,
/// in wrapping 64-bit arithmetic, so absurdly long numbers behave the same in both tools.
fn semantic(name: &str) -> Option<(&str, Option<i64>)> {
    if name.starts_with('_') {
        return Some(("_", None));
    }
    if matches!(name, "POSITION" | "NORMAL" | "TANGENT") {
        return Some((name, None));
    }
    let mut parts = name.split('_');
    let (base, set) = (parts.next()?, parts.next()?);
    if parts.next().is_some() || !matches!(base, "COLOR" | "JOINTS" | "TEXCOORD" | "WEIGHTS") {
        return None;
    }
    if set.is_empty() || (set.len() > 1 && set.starts_with('0')) || !set.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let index = set.bytes().fold(0i64, |n, c| n.wrapping_mul(10).wrapping_add((c - b'0') as i64));
    (index != -1).then_some((base, Some(index)))
}

/// Position of a string in a root-level string array.
fn items_index(root: &Value, key: &str, want: &str) -> Option<usize> {
    root.get(key)?.as_array()?.iter().position(|v| v.as_str() == Some(want))
}

/// A JSON value the way Dart prints it in Khronos's messages: a string in quotes, a list as
/// `[a, b]`, a map as `{k: v}`, a whole number without a fraction.
pub(crate) fn dart_value(v: &Value) -> String {
    fn inner(v: &Value, out: &mut String) {
        match v {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) if n.is_integer && n.value.abs() < 9.3e18 => out.push_str(&format!("{}", n.value as i64)),
            Value::Number(n) => out.push_str(&vertex::dart(n.value)),
            Value::String(s) => out.push_str(s),
            Value::Array(items) => {
                out.push('[');
                for (i, it) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    inner(it, out);
                }
                out.push(']');
            }
            Value::Object(members) => {
                out.push('{');
                for (i, (k, it)) in members.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(k);
                    out.push_str(": ");
                    inner(it, out);
                }
                out.push('}');
            }
        }
    }
    match v {
        Value::String(s) => format!("'{s}'"),
        _ => {
            let mut out = String::new();
            inner(v, &mut out);
            out
        }
    }
}

const F: u64 = FLOAT;
/// Khronos's lists of valid accessor formats, in its order: (type, component type, normalized).
type Formats = &'static [(&'static str, u64, bool)];
const ATTRIBUTE_FORMATS: [(&str, Formats, Formats); 7] = [
    ("POSITION", &[("VEC3", F, false)], &[("VEC3", BYTE, false), ("VEC3", BYTE, true), ("VEC3", UNSIGNED_BYTE, false), ("VEC3", UNSIGNED_BYTE, true), ("VEC3", SHORT, false), ("VEC3", SHORT, true), ("VEC3", UNSIGNED_SHORT, false), ("VEC3", UNSIGNED_SHORT, true)]),
    ("NORMAL", &[("VEC3", F, false)], &[("VEC3", BYTE, true), ("VEC3", SHORT, true)]),
    ("TANGENT", &[("VEC4", F, false)], &[("VEC4", BYTE, true), ("VEC4", SHORT, true)]),
    ("TEXCOORD", &[("VEC2", F, false), ("VEC2", UNSIGNED_BYTE, true), ("VEC2", UNSIGNED_SHORT, true)], &[("VEC2", BYTE, false), ("VEC2", BYTE, true), ("VEC2", UNSIGNED_BYTE, false), ("VEC2", SHORT, false), ("VEC2", SHORT, true), ("VEC2", UNSIGNED_SHORT, false)]),
    ("COLOR", &[("VEC3", F, false), ("VEC3", UNSIGNED_BYTE, true), ("VEC3", UNSIGNED_SHORT, true), ("VEC4", F, false), ("VEC4", UNSIGNED_BYTE, true), ("VEC4", UNSIGNED_SHORT, true)], &[]),
    ("JOINTS", &[("VEC4", UNSIGNED_BYTE, false), ("VEC4", UNSIGNED_SHORT, false)], &[]),
    ("WEIGHTS", &[("VEC4", F, false), ("VEC4", UNSIGNED_BYTE, true), ("VEC4", UNSIGNED_SHORT, true)], &[]),
];
/// Morph target attributes: (name, core formats, formats KHR_mesh_quantization adds).
const MORPH_FORMATS: [(&str, Formats, Formats); 5] = [
    ("POSITION", &[("VEC3", F, false)], &[("VEC3", BYTE, false), ("VEC3", BYTE, true), ("VEC3", SHORT, false), ("VEC3", SHORT, true)]),
    ("NORMAL", &[("VEC3", F, false)], &[("VEC3", BYTE, true), ("VEC3", SHORT, true)]),
    ("TANGENT", &[("VEC3", F, false)], &[("VEC3", BYTE, true), ("VEC3", SHORT, true)]),
    ("TEXCOORD", &[("VEC2", F, false), ("VEC2", BYTE, true), ("VEC2", UNSIGNED_BYTE, true), ("VEC2", SHORT, true), ("VEC2", UNSIGNED_SHORT, true)], &[("VEC2", BYTE, false), ("VEC2", SHORT, false)]),
    ("COLOR", &[("VEC3", F, false), ("VEC3", BYTE, true), ("VEC3", UNSIGNED_BYTE, true), ("VEC3", SHORT, true), ("VEC3", UNSIGNED_SHORT, true), ("VEC4", F, false), ("VEC4", BYTE, true), ("VEC4", UNSIGNED_BYTE, true), ("VEC4", SHORT, true), ("VEC4", UNSIGNED_SHORT, true)], &[]),
];

/// The formats Khronos accepts for an attribute name, looked up by the part of the name before
/// the first underscore (so `TEXCOORD_x` is still held to the TEXCOORD formats). None when it
/// has no list for that name (custom and unknown attributes).
fn formats_for(table: &[(&str, Formats, Formats)], name: &str, quantized: bool) -> Option<Vec<(&'static str, u64, bool)>> {
    let key = name.split('_').next().unwrap_or("");
    let &(_, core, extra) = table.iter().find(|(n, ..)| *n == key)?;
    let mut all = core.to_vec();
    if quantized {
        all.extend_from_slice(extra);
    }
    Some(all)
}

const ROTATION_FORMATS: Formats = &[("VEC4", F, false), ("VEC4", UNSIGNED_BYTE, true), ("VEC4", BYTE, true), ("VEC4", UNSIGNED_SHORT, true), ("VEC4", SHORT, true)];
const WEIGHTS_FORMATS: Formats = &[("SCALAR", F, false), ("SCALAR", UNSIGNED_BYTE, true), ("SCALAR", BYTE, true), ("SCALAR", UNSIGNED_SHORT, true), ("SCALAR", SHORT, true)];

fn format_name(ty: &str, ct: u64, normalized: bool) -> String {
    let ct = match ct {
        BYTE => "BYTE",
        UNSIGNED_BYTE => "UNSIGNED_BYTE",
        SHORT => "SHORT",
        UNSIGNED_SHORT => "UNSIGNED_SHORT",
        UNSIGNED_INT => "UNSIGNED_INT",
        FLOAT => "FLOAT",
        _ => "null",
    };
    format!("{{{ty}, {ct}{}}}", if normalized { " normalized" } else { "" })
}

/// `('{VEC3, FLOAT}', '{VEC3, BYTE}')`: a list of formats as Khronos prints it.
fn format_list(list: &[(&str, u64, bool)]) -> String {
    let names: Vec<String> = list.iter().map(|&(ty, ct, n)| format_name(ty, ct, n)).collect();
    crate::report::one_of(&names, true)
}

fn describe(a: &Accessor) -> String {
    format_name(a.odd_type.as_deref().unwrap_or(a.ty), a.ct, a.normalized)
}

mod ext;
mod skinning;
mod vertex;
use vertex::{Check, ElemCheck};

pub(crate) struct Ctx<'r, 'd> {
    root: &'r Value<'d>,
    pub sink: Sink,
    pub info: Info,
    /// Set when the root or the asset object is unusable and nothing else was read.
    aborted: bool,
    len: [usize; 13],
    /// The top-level collections themselves, for "does this index name an object?".
    colls: [&'r [Value<'d>]; 13],
    used: [Vec<bool>; 13],
    is_glb: bool,
    bin: Option<&'d [u8]>,
    /// GLB data is borrowed; data: URIs and external files are owned. `Cow` holds either.
    buffers: Vec<Option<Cow<'d, [u8]>>>,
    buffer_len: Vec<Option<u64>>,
    views: Vec<Option<BufferView>>,
    /// How each bufferView is used: from its `target`, else from its first use.
    view_usage: Vec<Option<Usage>>,
    /// What each accessor was first used for.
    acc_usage: Vec<Option<AccUse>>,
    accessors: Vec<Option<Accessor>>,
    index_cache: std::collections::HashMap<usize, crate::scan::IndexStats>,
    /// Per material: (JSON pointer of each texture binding, its texCoord).
    material_uvs: Vec<Vec<(String, u64)>>,
    /// Per material: (needs a tangent space, can generate one from a normal texture).
    material_tangent: Vec<(bool, bool)>,
    meshes: Vec<MeshFacts>,
    /// Per mesh: some node shows it without weights of its own.
    mesh_weights_used: Vec<bool>,
    node_matrix: Vec<bool>,
    node_mesh: Vec<Option<usize>>,
    parents: Vec<Option<usize>>,
    children: Vec<Vec<usize>>,
    ext_used: Vec<String>,
    /// The same names as `ext_used`, for lookups (a file may declare tens of thousands).
    ext_set: std::collections::HashSet<String>,
    /// Per node: the node its parent links end at (see `compute_roots`).
    node_roots: Vec<usize>,
    /// Per node: true if its parent links run into a loop instead of ending at a root.
    node_cyclic: Vec<bool>,
    /// Per node: the nodes whose parent link points at it.
    parent_kids: Vec<Vec<usize>>,
    quantized: bool,
    /// Element checks scheduled while reading the JSON, run at the end (see `vertex`).
    elem_checks: Vec<ElemCheck>,
    /// Vertex accessors seen per buffer view without byteStride, in first-use order.
    view_accessors: Vec<std::collections::HashSet<usize>>,
    root_ext: ext::RootExt,
    /// Declared mimeType, else the detected one, per image.
    image_mime: Vec<Option<&'static str>>,
}

impl<'r, 'd> Ctx<'r, 'd> {
    pub fn new(root: &'r Value<'d>, sink: Sink, is_glb: bool, bin: Option<&'d [u8]>) -> Self {
        Ctx {
            root,
            sink,
            info: Info::default(),
            aborted: false,
            len: [0; 13],
            colls: [&[]; 13],
            used: std::array::from_fn(|_| Vec::new()),
            is_glb,
            bin,
            buffers: Vec::new(),
            buffer_len: Vec::new(),
            views: Vec::new(),
            view_usage: Vec::new(),
            acc_usage: Vec::new(),
            index_cache: Default::default(),
            elem_checks: Vec::new(),
            view_accessors: Vec::new(),
            root_ext: ext::RootExt::default(),
            image_mime: Vec::new(),
            accessors: Vec::new(),
            material_uvs: Vec::new(),
            material_tangent: Vec::new(),
            meshes: Vec::new(),
            mesh_weights_used: Vec::new(),
            node_matrix: Vec::new(),
            node_mesh: Vec::new(),
            parents: Vec::new(),
            children: Vec::new(),
            ext_used: Vec::new(),
            ext_set: Default::default(),
            node_roots: Vec::new(),
            node_cyclic: Vec::new(),
            parent_kids: Vec::new(),
            quantized: false,
        }
    }

    pub fn run(&mut self, resolver: &mut dyn Resolver) {
        let root = self.root;
        if root.as_object().is_none() {
            self.sink.error(
                "TYPE_MISMATCH",
                "",
                format!("Type mismatch. Property value {} is not a 'object'.", dart_value(root)),
            );
            self.aborted = true;
            return;
        }
        self.sink.props(root, "", &ROOT_PROPS);
        if !self.asset() {
            self.aborted = true;
            return;
        }
        for (c, name) in NAMES.iter().enumerate() {
            if let Some(items) = self.sink.array(root, "", name, Optional) {
                self.len[c] = items.len();
                self.colls[c] = items;
            }
            self.used[c] = vec![false; self.len[c]];
        }
        self.extension_lists();
        self.buffers(resolver);
        self.buffer_views();
        self.accessors();
        self.samplers();
        self.images(resolver);
        self.textures();
        self.materials();
        self.meshes();
        self.cameras();
        self.nodes();
        self.skins();
        let mut joints = vec![false; self.len[Nodes as usize]];
        for (_, sk, _) in items(root, Skins) {
            for j in sk.get("joints").and_then(Value::as_array).unwrap_or(&[]) {
                if let Some(slot) = j.as_uint().and_then(|j| joints.get_mut(us(j))) {
                    *slot = true;
                }
            }
        }
        self.node_empty(&joints);
        self.scenes();
        self.skinned_nodes();
        self.animations();
        self.walk_extensions(root, "");
        // Data checks run last, as in the Khronos validator.
        self.sparse_data();
        self.element_checks();
        self.influences();
        self.unused_mesh_weights();
        self.unused();
        self.unused_root_extensions();
        self.info.material_count = self.len[Materials as usize];
        self.info.animation_count = self.len[Animations as usize];
        self.info.has_textures = self.len[Textures as usize] > 0;
        self.info.has_skins = self.len[Skins as usize] > 0;
    }

    // ---- references ----------------------------------------------------------------------

    fn idx(&mut self, o: &Value, ptr: &str, key: &str, c: Coll, req: Req) -> Option<usize> {
        if let Some(Value::Number(n)) = o.get(key)
            && n.value < 0.0
            && n.value.fract() == 0.0
        {
            self.sink.error(
                "INVALID_INDEX",
                format!("{ptr}/{key}"),
                "Index must be a non-negative integer.",
            );
            return None;
        }
        let n = self.sink.uint(o, ptr, key, req)?;
        self.check_idx(n, || format!("{ptr}/{key}"), c)
    }

    /// The first half of `idx`: the index as written, reported if it is not an index at all.
    /// Whether it points at something is checked later, with `check_idx`.
    fn idx_value(&mut self, o: &Value, ptr: &str, key: &str, req: Req) -> Option<u64> {
        if let Some(Value::Number(n)) = o.get(key)
            && n.value < 0.0
            && n.value.fract() == 0.0
        {
            self.sink.error("INVALID_INDEX", format!("{ptr}/{key}"), "Index must be a non-negative integer.");
            return None;
        }
        self.sink.uint(o, ptr, key, req)
    }

    /// `ptr` is only evaluated if the reference is broken: no string is built for the
    /// hundreds of thousands of good references in a big file.
    fn check_idx(&mut self, n: u64, ptr: impl FnOnce() -> String, c: Coll) -> Option<usize> {
        let ci = c as usize;
        // An element that is not an object was never read by Khronos: a reference to it is
        // as unresolved as one past the end.
        if !self.is_object(c, n) {
            self.sink.error(
                "UNRESOLVED_REFERENCE",
                ptr(),
                format!("Unresolved reference: {n}."),
            );
            return None;
        }
        self.used[ci][n as usize] = true;
        Some(n as usize)
    }

    /// True if `n` is the index of an object in collection `c`.
    fn is_object(&self, c: Coll, n: u64) -> bool {
        matches!(usize::try_from(n).ok().and_then(|k| self.colls[c as usize].get(k)), Some(Value::Object(_)))
    }

    /// A list of references: every entry that resolves, with its position in the JSON array.
    /// Like Khronos's `getIndicesList`, a repeated entry is reported and still kept, and an
    /// entry that is not a non-negative integer is INVALID_INDEX.
    fn idx_list(&mut self, o: &Value, ptr: &str, key: &str, c: Coll, req: Req) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let Some(items) = self.sink.array(o, ptr, key, req) else {
            return out;
        };
        out.reserve(items.len());
        // A bitmap, not a search of the list: a scene may list 10,000 root nodes. But only for
        // long lists: the bitmap is as big as the whole collection, and clearing one per node
        // for its two or three children made 200,000 nodes cost 40 GB of memset.
        let short = items.len() <= 16;
        let mut seen = vec![false; if short { 0 } else { self.len[c as usize] }];
        let mut seen_big: std::collections::HashSet<u64> = Default::default();
        for (j, it) in items.iter().enumerate() {
            let p = || format!("{ptr}/{key}/{j}");
            let Some(n) = it.as_uint() else {
                self.sink.error("INVALID_INDEX", p(), "Index must be a non-negative integer.");
                continue;
            };
            // Duplicates are judged on the value, resolved or not.
            let duplicate = match usize::try_from(n).ok().filter(|&k| k < self.len[c as usize]) {
                Some(k) if short => out.iter().any(|&(_, x)| x == k),
                Some(k) => std::mem::replace(&mut seen[k], true),
                None => !seen_big.insert(n),
            };
            if duplicate {
                self.sink.error("DUPLICATE_ELEMENTS", p(), "Duplicate element.");
            }
            if let Some(k) = self.check_idx(n, p, c) {
                out.push((j, k));
            }
        }
        out
    }

    /// The distinct resolved references of a list, in order.
    fn idx_array(&mut self, o: &Value, ptr: &str, key: &str, c: Coll, req: Req) -> Vec<usize> {
        let list = self.idx_list(o, ptr, key, c, req);
        let mut out: Vec<usize> = Vec::with_capacity(list.len());
        if list.len() <= 16 {
            for (_, k) in list {
                if !out.contains(&k) {
                    out.push(k);
                }
            }
        } else {
            let mut seen = vec![false; self.len[c as usize]];
            for (_, k) in list {
                if !std::mem::replace(&mut seen[k], true) {
                    out.push(k);
                }
            }
        }
        out
    }

    /// Zero-copy view of an accessor's data, or `None` if it can't be read safely.
    fn view(&self, i: usize) -> Option<View<'_>> {
        let a = self.accessors.get(i)?.as_ref()?;
        if !a.in_bounds || a.sparse {
            return None;
        }
        let bv = self.views.get(a.buffer_view?)?.as_ref()?;
        Self::view_over(self.view_slice(bv, a.byte_offset)?, bv.stride, a)
    }

    /// Bytes of a buffer view from `offset` to its end, if the buffer really holds them all.
    /// This is where 64-bit sizes from the JSON become `usize`: one that does not fit cannot
    /// be backed by data, so there is no slice.
    fn view_slice(&self, v: &BufferView, offset: u64) -> Option<&[u8]> {
        let buf = self.buffers.get(v.buffer)?.as_deref()?;
        let start = usize::try_from(v.offset.checked_add(offset)?).ok()?;
        let end = usize::try_from(v.offset.checked_add(v.length)?).ok()?;
        buf.get(start..end)
    }

    /// A typed view of `a`'s elements over `bytes`, if every element lies inside them.
    fn view_over<'b>(bytes: &'b [u8], stride: Option<u64>, a: &Accessor) -> Option<View<'b>> {
        let stride = match stride {
            Some(s) => usize::try_from(s).ok()?,
            None => a.layout.element_size,
        };
        // An accessor missing its component type, type or count has no readable elements.
        if !a.complete() {
            return None;
        }
        let count = usize::try_from(a.count).ok()?;
        let needed = stride.checked_mul(count.checked_sub(1)?)?.checked_add(a.layout.last_size)?;
        (bytes.len() >= needed).then_some(View { bytes, stride, count, layout: a.layout, normalized: a.normalized })
    }

    /// Records how an accessor's bufferView is used. A first vertex/index use without a `target`
    /// gets a hint; a use that conflicts with an earlier one is an error (as in Khronos).
    /// Records what an accessor, and through it its buffer view, is used for. A second,
    /// different use of either is an error.
    fn use_accessor(&mut self, accessor: usize, usage: AccUse, ptr: &str) {
        if self.acc_usage.len() <= accessor {
            self.acc_usage.resize(accessor + 1, None);
        }
        match self.acc_usage[accessor] {
            None => self.acc_usage[accessor] = Some(usage),
            Some(first) if first != usage => self.sink.error(
                "ACCESSOR_USAGE_OVERRIDE",
                ptr,
                format!("Override of previously set accessor usage. Initial: '{}', new: '{}'.", first.name(), usage.name()),
            ),
            _ => {}
        }
        if let Some(bv) = self.accessor(accessor).and_then(|a| a.buffer_view) {
            self.use_view_direct(bv, usage.view(), ptr);
        }
    }

    fn use_view_direct(&mut self, bv: usize, usage: Usage, ptr: &str) {
        // Being used for something is what makes a buffer view "used".
        if let Some(used) = self.used[BufferViews as usize].get_mut(bv) {
            *used = true;
        }
        let Some(slot) = self.view_usage.get_mut(bv) else {
            return;
        };
        match *slot {
            None => {
                *slot = Some(usage);
                if matches!(usage, Usage::Vertex | Usage::Index) {
                    self.sink.hint("BUFFER_VIEW_TARGET_MISSING", ptr, "bufferView.target should be set for vertex or index data.");
                }
            }
            Some(u) if u != usage => self.sink.error(
                "BUFFER_VIEW_TARGET_OVERRIDE",
                ptr,
                format!("Override of previously set bufferView target or usage. Initial: '{}', new: '{}'.", u.name(), usage.name()),
            ),
            _ => {}
        }
    }

    /// True when the accessor's bufferView declares a byteStride.
    fn strided(&self, accessor: usize) -> bool {
        self.accessor(accessor)
            .and_then(|a| a.buffer_view)
            .and_then(|b| self.views.get(b)?.as_ref())
            .is_some_and(|v| v.stride.is_some())
    }

    fn accessor(&self, i: usize) -> Option<Accessor> {
        self.accessors.get(i).cloned().flatten()
    }

    fn load_uri(
        &mut self,
        u: &str,
        ptr: &str,
        resolver: &mut dyn Resolver,
        mimes: &[&str],
        mime_code: &'static str,
    ) -> Option<(Vec<u8>, bool)> {
        let parsed = uri::classify(u);
        if self.is_glb {
            self.sink
                .info("URI_GLB", ptr, "URI is used in GLB container.");
        }
        match parsed {
            Uri::Invalid => {
                self.sink
                    .error("INVALID_URI", ptr, uri::invalid_message(u));
                None
            }
            Uri::Data { mime, bytes } => {
                if self.is_glb {
                    self.sink
                        .warn("DATA_URI_GLB", ptr, "Data URI is used in GLB container.");
                }
                // Khronos parses the URI first, so a bad payload is the only thing reported.
                let Ok(decoded) = bytes else {
                    self.sink.error("INVALID_URI", ptr, uri::invalid_message(u));
                    return None;
                };
                // Images pass no list: Khronos checks their data URIs by content instead.
                // A buffer with the wrong media type is reported and its data is not used.
                if !mimes.is_empty() && !mimes.iter().any(|m| m.eq_ignore_ascii_case(mime)) {
                    self.sink.error(
                        mime_code,
                        ptr,
                        format!("Data URI media type must be 'application/octet-stream' or 'application/gltf-buffer'. Found '{mime}' instead."),
                    );
                    return None;
                }
                Some((decoded, true))
            }
            Uri::Absolute => {
                self.sink.warn(
                    "NON_RELATIVE_URI",
                    ptr,
                    format!("Non-relative URI found: '{u}'."),
                );
                None
            }
            Uri::Relative(path) => match resolver.load(&path) {
                None => None,
                Some(Ok(b)) => Some((b, false)),
                Some(Err(e)) => {
                    self.sink.error("IO_ERROR", ptr, e);
                    None
                }
            },
        }
    }

    // ---- asset and extension lists ---------------------------------------------------------

    /// Returns false when validation cannot go on: like Khronos, nitpick only reads the rest
    /// of a file whose asset object declares a version it understands (2.x).
    fn asset(&mut self) -> bool {
        let root = self.root;
        let Some(a) = self.sink.field(root, "", "asset", Required) else {
            return false;
        };
        if !self.sink.props(
            a,
            "/asset",
            &["copyright", "generator", "version", "minVersion"],
        ) {
            return false;
        }
        self.sink.string(a, "/asset", "copyright", Optional);
        if let Some(g) = self.sink.string(a, "/asset", "generator", Optional) {
            self.info.generator = Some(g.to_string());
        }
        let mut version = None;
        if let Some(v) = self.sink.string(a, "/asset", "version", Required) {
            self.info.version = Some(v.to_string());
            version = parse_version(v);
            match version {
                None => self.sink.error(
                    "PATTERN_MISMATCH",
                    "/asset/version",
                    format!("Value '{v}' does not match regexp pattern '^([0-9]+)\\.([0-9]+)$'."),
                ),
                Some((major, _)) if major != 2 => self.sink.error(
                    "UNKNOWN_ASSET_MAJOR_VERSION",
                    "/asset/version",
                    format!("Unknown glTF major asset version: {major}."),
                ),
                Some((_, minor)) if minor > 0 => self.sink.warn(
                    "UNKNOWN_ASSET_MINOR_VERSION",
                    "/asset/version",
                    format!("Unknown glTF minor asset version: {minor}."),
                ),
                _ => {}
            }
        }
        if let Some(m) = self.sink.string(a, "/asset", "minVersion", Optional) {
            self.info.min_version = Some(m.to_string());
            match (parse_version(m), version) {
                (None, _) => self.sink.error(
                    "PATTERN_MISMATCH",
                    "/asset/minVersion",
                    format!("Value '{m}' does not match regexp pattern '^([0-9]+)\\.([0-9]+)$'."),
                ),
                (Some(min), Some(v)) if min > v => self.sink.error(
                    "ASSET_MIN_VERSION_GREATER_THAN_VERSION",
                    "/asset/minVersion",
                    format!("Asset minVersion '{m}' is greater than version '{}'.", self.info.version.as_deref().unwrap_or("")),
                ),
                _ => {}
            }
        }
        matches!(version, Some((2, _)))
    }

    fn extension_lists(&mut self) {
        let root = self.root;
        let mut used: Vec<String> = Vec::new();
        // Sets for the duplicate and "is it used" checks: with a linear search per name, a
        // hostile file listing 50,000 names took seconds.
        let mut used_set: std::collections::HashSet<&str> = Default::default();
        let mut required_set: std::collections::HashSet<&str> = Default::default();
        if let Some(items) = self.sink.array(root, "", "extensionsUsed", Optional) {
            for (i, it) in items.iter().enumerate() {
                let p = format!("/extensionsUsed/{i}");
                let Some(s) = it.as_str() else {
                    self.sink.error(
                        "ARRAY_TYPE_MISMATCH",
                        p,
                        format!("Type mismatch. Array element {} is not a 'string'.", dart_value(it)),
                    );
                    continue;
                };
                if !used_set.insert(s) {
                    self.sink
                        .error("DUPLICATE_ELEMENTS", p, "Duplicate element.");
                    continue;
                }
                let prefix_ok = s.split_once('_').is_some_and(|(pre, rest)| {
                    !pre.is_empty()
                        && !rest.is_empty()
                        && pre
                            .bytes()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                });
                if !prefix_ok {
                    self.sink.warn(
                        "INVALID_EXTENSION_NAME_FORMAT",
                        p.clone(),
                        "Extension name has invalid format.",
                    );
                }
                if !ext::SUPPORTED.contains(&s) {
                    self.sink.info(
                        "UNSUPPORTED_EXTENSION",
                        p,
                        format!("Cannot validate an extension as it is not supported by the validator: '{s}'."),
                    );
                }
                used.push(s.to_string());
            }
        }
        let mut required: Vec<String> = Vec::new();
        if root.get("extensionsRequired").is_some() && root.get("extensionsUsed").is_none() {
            self.sink.error(
                "UNSATISFIED_DEPENDENCY",
                "/extensionsRequired",
                "Dependency failed. 'extensionsUsed' must be defined.",
            );
        }
        if let Some(items) = self.sink.array(root, "", "extensionsRequired", Optional) {
            for (i, it) in items.iter().enumerate() {
                let p = format!("/extensionsRequired/{i}");
                if let Some(s) = it.as_str()
                    && required_set.contains(s)
                {
                    self.sink.error("DUPLICATE_ELEMENTS", p, "Duplicate element.");
                    continue;
                }
                match it.as_str() {
                    Some(s) if !used_set.contains(s) => self.sink.error(
                        "UNUSED_EXTENSION_REQUIRED",
                        p,
                        format!("Unused extension '{s}' cannot be required."),
                    ),
                    Some(s) => {
                        required_set.insert(s);
                        required.push(s.to_string());
                    }
                    None => self.sink.error(
                        "ARRAY_TYPE_MISMATCH",
                        p,
                        format!("Type mismatch. Array element {} is not a 'string'.", dart_value(it)),
                    ),
                }
            }
        }
        // KHR_mesh_quantization changes what a file means, so it must also be required.
        if let Some(i) = used.iter().position(|u| u == "KHR_mesh_quantization")
            && !required.iter().any(|r| r == "KHR_mesh_quantization")
        {
            let at = items_index(root, "extensionsUsed", "KHR_mesh_quantization").unwrap_or(i);
            self.sink.error(
                "NON_REQUIRED_EXTENSION",
                format!("/extensionsUsed/{at}"),
                "Extension 'KHR_mesh_quantization' cannot be optional.",
            );
        }
        self.quantized = used.iter().any(|u| u == "KHR_mesh_quantization");
        self.info.extensions_used = used.clone();
        // The report lists what the file declares, also names that drew an error above.
        let mut declared: Vec<String> = Vec::new();
        for s in root.get("extensionsRequired").and_then(Value::as_array).unwrap_or(&[]).iter().filter_map(Value::as_str) {
            if !declared.iter().any(|d| d == s) {
                declared.push(s.to_string());
            }
        }
        self.info.extensions_required = declared;
        self.ext_set = used.iter().cloned().collect();
        self.ext_used = used;
        self.root_extensions();
    }

    /// Every `extensions` object anywhere must only name extensions listed in `extensionsUsed`.
    /// One reusable path buffer: walking a 12 MB JSON allocates nothing per key.
    fn walk_extensions(&mut self, v: &Value, ptr: &str) {
        let mut path: Vec<Seg> = Vec::with_capacity(16);
        if !ptr.is_empty() {
            path.push(Seg::Raw(ptr));
        }
        self.walk(v, &mut path);
    }

    /// The path is a stack of borrowed segments; it is only turned into a string when an
    /// issue is reported, so walking a 12 MB document allocates nothing per key.
    /// Like Khronos, the walk does not enter extensions it cannot read (unknown or not in
    /// `extensionsUsed`); their contents are opaque.
    fn walk<'v>(&mut self, v: &'v Value<'v>, path: &mut Vec<Seg<'v>>) {
        match v {
            Value::Object(members) => {
                let known = known_children(path);
                for (k, child) in members.iter() {
                    if k == "extras" {
                        continue;
                    }
                    if k == "extensions" {
                        let exts = child.as_object().unwrap_or(&[]);
                        let base = render(path);
                        for (name, ext) in exts {
                            let bad_type = ext.as_object().is_none();
                            let undeclared = !self.ext_set.contains(name.as_ref());
                            if bad_type || undeclared {
                                let ep = format!("{base}/extensions/{}", crate::report::esc(name));
                                if bad_type {
                                    self.sink.error(
                                        "TYPE_MISMATCH",
                                        ep.clone(),
                                        format!("Type mismatch. Property value {} is not a 'object'.", dart_value(ext)),
                                    );
                                }
                                if undeclared {
                                    self.sink.error("UNDECLARED_EXTENSION", ep, "Extension is not declared in extensionsUsed.");
                                }
                            }
                        }
                        self.ext_placement(ext::ext_kind(path), exts, &format!("{base}/extensions"));
                        path.push(Seg::Key(k));
                        for (name, ext) in exts {
                            if self.loaded(name) && matches!(ext, Value::Object(_)) {
                                path.push(Seg::Key(name));
                                self.walk(ext, path);
                                path.pop();
                            }
                        }
                        path.pop();
                        continue;
                    }
                    // Khronos never reads a property it does not know, so an `extensions`
                    // object under one is not looked at either.
                    if matches!(child, Value::Object(_) | Value::Array(_)) && known.is_none_or(|l| l.contains(&k.as_ref())) {
                        path.push(Seg::Key(k));
                        self.walk(child, path);
                        path.pop();
                    }
                }
            }
            Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    if matches!(child, Value::Object(_) | Value::Array(_)) {
                        path.push(Seg::Idx(i));
                        self.walk(child, path);
                        path.pop();
                    }
                }
            }
            _ => {}
        }
    }

    // ---- binary data -----------------------------------------------------------------------

    fn buffers(&mut self, resolver: &mut dyn Resolver) {
        let root = self.root;
        for (i, b, p) in items(root, Buffers) {
            self.buffers.push(None);
            self.buffer_len.push(None);
            if !self.sink.props(b, &p, &["uri", "byteLength", "name"]) {
                continue;
            }
            self.sink.string(b, &p, "name", Optional);
            let len = self
                .sink
                .uint_min(b, &p, "byteLength", Required, 1);
            self.buffer_len[i] = len;
            // Where the bytes come from, for the report's resource list.
            let mut storage: Option<(&'static str, Option<String>)> = None;
            let data: Option<Cow<'d, [u8]>> = match self.sink.string(b, &p, "uri", Optional) {
                None if self.is_glb && i == 0 => {
                    storage = Some(("glb", None));
                    match self.bin {
                        None => {
                            self.sink.error(
                                "BUFFER_MISSING_GLB_DATA",
                                p.clone(),
                                "Buffer refers to an unresolved GLB binary chunk.",
                            );
                            None
                        }
                        Some(bin) => {
                            if let Some(l) = len {
                                if (bin.len() as u64) < l {
                                    self.sink.error(
                                    "BUFFER_BYTE_LENGTH_MISMATCH",
                                    p.clone(),
                                    format!("Actual data byte length ({}) is less than the declared buffer byte length ({l}).", bin.len()),
                                );
                                } else if bin.len() as u64 > l + 3 {
                                    self.sink.warn(
                                    "BUFFER_GLB_CHUNK_TOO_BIG",
                                    p.clone(),
                                    format!("GLB-stored BIN chunk contains {} extra padding byte(s).", bin.len() as u64 - l.next_multiple_of(4)),
                                );
                                }
                            }
                            Some(Cow::Borrowed(bin))
                        }
                    }
                }
                None => None, // no data to check (Khronos reports nothing here either)
                Some(u) => {
                    let up = join(&p, "uri");
                    let loaded = self.load_uri(
                        u,
                        &up,
                        resolver,
                        &["application/octet-stream", "application/gltf-buffer"],
                        "BUFFER_DATA_URI_MIME_TYPE_INVALID",
                    );
                    if let (Some((bytes, _)), Some(l)) = (&loaded, len)
                        && (bytes.len() as u64) < l
                    {
                        self.sink.error(
                            "BUFFER_BYTE_LENGTH_MISMATCH",
                            p.clone(),
                            format!("Actual data byte length ({}) is less than the declared buffer byte length ({l}).", bytes.len()),
                        );
                    }
                    storage = match &loaded {
                        Some((_, true)) => Some(("data-uri", None)),
                        Some((_, false)) => Some(("external", Some(u.to_string()))),
                        // Not loaded: still an external reference unless the URI itself is bad.
                        None if !u.starts_with("data:") && !matches!(uri::classify(u), Uri::Invalid) => Some(("external", Some(u.to_string()))),
                        None => None,
                    };
                    loaded.map(|(b, _)| Cow::Owned(b))
                }
            };
            // Like Khronos, a buffer without a usable byteLength is listed but not looked into.
            let (storage, uri) = storage.filter(|_| len.is_some()).unzip();
            self.info.resources.push(crate::report::Resource {
                pointer: p.clone(),
                mime_type: Some("application/gltf-buffer"),
                storage,
                uri: uri.flatten(),
                byte_length: data.as_ref().filter(|_| len.is_some()).map(|d| d.len() as u64),
                image: None,
            });
            self.buffers[i] = data;
        }
    }

    fn buffer_views(&mut self) {
        let root = self.root;
        for (i, v, p) in items(root, BufferViews) {
            self.views.push(None);
            self.view_usage.push(None);
            if !self.sink.props(
                v,
                &p,
                &[
                    "buffer",
                    "byteOffset",
                    "byteLength",
                    "byteStride",
                    "target",
                    "name",
                ],
            ) {
                continue;
            }
            self.sink.string(v, &p, "name", Optional);
            let buffer = self.idx(v, &p, "buffer", Buffers, Required);
            let offset = self.sink.uint(v, &p, "byteOffset", Optional).unwrap_or(0);
            let length = self
                .sink
                .uint_min(v, &p, "byteLength", Required, 1);
            let stride = self
                .sink
                .uint(v, &p, "byteStride", Optional);
            if let Some(s) = stride {
                if !(4..=252).contains(&s) {
                    self.sink.error(
                        "VALUE_NOT_IN_RANGE",
                        join(&p, "byteStride"),
                        format!("Value {s} is out of range."),
                    );
                } else if s % 4 != 0 {
                    self.sink.error(
                        "VALUE_MULTIPLE_OF",
                        join(&p, "byteStride"),
                        format!("Value {s} is not a multiple of 4."),
                    );
                }
            }
            let target = self
                .sink
                .uint_in(v, &p, "target", Optional, &[34962, 34963]);
            self.view_usage[i] = match target {
                Some(34962) => Some(Usage::Vertex),
                Some(34963) => Some(Usage::Index),
                _ => None,
            };
            let (Some(buffer), Some(length)) = (buffer, length) else {
                continue;
            };
            if let Some(bl) = self.buffer_len[buffer]
                && offset.saturating_add(length) > bl
            {
                let at = if offset >= bl {
                    "byteOffset"
                } else {
                    "byteLength"
                };
                self.sink.error(
                    "BUFFER_VIEW_TOO_LONG",
                    format!("{p}/{at}"),
                    format!("BufferView does not fit buffer ({buffer}) byteLength ({bl})."),
                );
            }
            if let Some(s) = stride {
                if s > length {
                    self.sink.error(
                        "BUFFER_VIEW_TOO_BIG_BYTE_STRIDE",
                        join(&p, "byteStride"),
                        format!(
                            "Buffer view's byteStride ({s}) is greater than byteLength ({length})."
                        ),
                    );
                }
                if target == Some(34963) {
                    self.sink.error(
                        "BUFFER_VIEW_INVALID_BYTE_STRIDE",
                        join(&p, "byteStride"),
                        "Only buffer views with raw vertex data can have byteStride.",
                    );
                }
            }
            self.views[i] = Some(BufferView {
                buffer,
                offset,
                length,
                stride,
            });
        }
    }

    fn accessors(&mut self) {
        let root = self.root;
        let props = [
            "bufferView",
            "byteOffset",
            "componentType",
            "normalized",
            "count",
            "type",
            "max",
            "min",
            "sparse",
            "name",
        ];
        for (i, a, p) in items(root, Accessors) {
            self.accessors.push(None);
            if !self.sink.props(a, &p, &props) {
                continue;
            }
            self.sink.string(a, &p, "name", Optional);
            // The buffer view as written. Whether it exists is checked further down, and only
            // for an accessor that is otherwise complete (as in Khronos).
            let bv_written = self.idx_value(a, &p, "bufferView", Optional);
            let off = match bv_written {
                Some(_) => self.sink.uint(a, &p, "byteOffset", Optional).unwrap_or(0),
                None => {
                    // Without a usable bufferView, byteOffset is not read at all.
                    if a.get("byteOffset").is_some() {
                        self.sink.error(
                            "UNSATISFIED_DEPENDENCY",
                            join(&p, "byteOffset"),
                            "Dependency failed. 'bufferView' must be defined.",
                        );
                    }
                    0
                }
            };
            let ct = self
                .sink
                .uint_in(a, &p, "componentType", Required, &COMPONENT_TYPES);
            let count = self
                .sink
                .uint_min(a, &p, "count", Required, 1);
            let ty = self.sink.str_in(a, &p, "type", Required, &TYPES);
            let odd_type: Option<Box<str>> = match (ty, a.get("type").and_then(Value::as_str)) {
                (None, Some(written)) => Some(written.into()),
                _ => None,
            };
            let normalized = self.sink.boolean(a, &p, "normalized").unwrap_or(false);
            if normalized && matches!(ct, Some(FLOAT | UNSIGNED_INT)) {
                self.sink.error(
                    "ACCESSOR_NORMALIZED_INVALID",
                    join(&p, "normalized"),
                    "Only (u)byte and (u)short accessors can be normalized.",
                );
            }
            let ty: Option<&'static str> = ty.and_then(|ty| TYPES.iter().copied().find(|t| *t == ty));
            // min and max are only read when the format is known (their length depends on it).
            let (layout, min, max) = match (ct, ty) {
                (Some(ct), Some(ty)) => {
                    let layout = Layout::new(ct, ty);
                    let min = self
                        .sink
                        .num_array(a, &p, "min", Optional, Some(layout.components));
                    let max = self
                        .sink
                        .num_array(a, &p, "max", Optional, Some(layout.components));
                    (layout, min, max)
                }
                _ => {
                    // Khronos's element length for a half-known format: 4 bytes per component
                    // when only the component type is missing, 0 when the type is.
                    let components = ty.map_or(0, component_count);
                    let size = 4 * components;
                    (Layout { ct: ct.unwrap_or(0), components, rows: 0, column_stride: 0, element_size: size, last_size: size }, None, None)
                }
            };
            let sparse = match a.get("sparse") {
                Some(s) => {
                    self.sparse(s, &join(&p, "sparse"), count.unwrap_or(u64::MAX));
                    true
                }
                None => false,
            };
            let (Some(ct), Some(count), Some(ty)) = (ct, count, ty) else {
                // Kept, without data: what refers to it is still checked against what it does
                // declare (Khronos prints the missing part as `null`).
                self.accessors[i] = Some(Accessor {
                    ct: ct.unwrap_or(0),
                    ty: ty.unwrap_or("null"),
                    count: count.unwrap_or(0),
                    count_known: count.is_some(),
                    odd_type,
                    normalized,
                    // Known if it exists, but neither reported nor counted as used here.
                    buffer_view: bv_written.filter(|&n| self.is_object(BufferViews, n)).map(us),
                    byte_offset: off,
                    min,
                    max,
                    sparse: false,
                    in_bounds: false,
                    layout,
                });
                continue;
            };
            let bv = bv_written.and_then(|n| self.check_idx(n, || join(&p, "bufferView"), BufferViews));

            if layout.rows > 0 && a.get("byteOffset").is_some() && !off.is_multiple_of(4) {
                self.sink.error(
                    "ACCESSOR_MATRIX_ALIGNMENT",
                    join(&p, "byteOffset"),
                    "Matrix accessors must be aligned to 4-byte boundaries.",
                );
            }
            let mut in_bounds = false;
            if let Some(view) = bv.and_then(|b| self.views[b].as_ref()) {
                let cs = component_size(ct) as u64;
                let element_size = layout.element_size as u64;
                let stride = view.stride.unwrap_or(element_size);
                let aligned = off.is_multiple_of(cs);
                if !aligned {
                    self.sink.error(
                        "ACCESSOR_OFFSET_ALIGNMENT",
                        join(&p, "byteOffset"),
                        format!("Offset {off} is not a multiple of componentType length {cs}."),
                    );
                }
                // Checked separately, as Khronos does: both can be reported for one accessor.
                if !(view.offset + off).is_multiple_of(cs) {
                    self.sink.error(
                        "ACCESSOR_TOTAL_OFFSET_ALIGNMENT",
                        p.clone(),
                        format!("Accessor's total byteOffset {} isn't a multiple of componentType length {cs}.", view.offset + off),
                    );
                }
                if stride < element_size {
                    self.sink.error(
                        "ACCESSOR_SMALL_BYTESTRIDE",
                        p.clone(),
                        format!("Referenced bufferView's byteStride value {stride} is less than accessor element's length {}.", layout.element_size),
                    );
                }
                // Checked maths: a hostile file can declare counts and strides near 2^53.
                let needed = stride
                    .checked_mul(count - 1)
                    .and_then(|x| x.checked_add(off + layout.last_size as u64))
                    .unwrap_or(u64::MAX);
                if needed > view.length {
                    let at = if off > view.length {
                        join(&p, "byteOffset")
                    } else {
                        p.clone()
                    };
                    self.sink.error(
                        "ACCESSOR_TOO_LONG",
                        at,
                        format!("Accessor (offset: {off}, length: {}) does not fit referenced bufferView [{}] length {}.", needed.saturating_sub(off), bv.unwrap_or(0), view.length),
                    );
                } else {
                    in_bounds = aligned && stride >= element_size;
                }
            }
            self.accessors[i] = Some(Accessor {
                ct,
                ty,
                count,
                count_known: true,
                odd_type: None,
                normalized,
                buffer_view: bv,
                byte_offset: off,
                min,
                max,
                sparse,
                in_bounds,
                layout,
            });
            self.accessor_data(i, &p);
        }
    }

    fn sparse(&mut self, s: &Value, sp: &str, count: u64) {
        if !self.sink.props(s, sp, &["count", "indices", "values"]) {
            return;
        }
        if let Some(n) = self.sink.uint_min(s, sp, "count", Required, 1)
            && n > count
        {
            self.sink.error("ACCESSOR_SPARSE_COUNT_OUT_OF_RANGE", join(sp, "count"), format!("Sparse accessor overrides more elements ({n}) than the base accessor contains ({count})."));
        }
        if let Some(ix) = self.sink.field(s, sp, "indices", Required) {
            let ip = join(sp, "indices");
            if self
                .sink
                .props(ix, &ip, &["bufferView", "byteOffset", "componentType"])
            {
                if let Some(b) = self.idx(ix, &ip, "bufferView", BufferViews, Required) {
                    self.use_view_direct(b, Usage::Other, &format!("{}/bufferView", ip));
                    self.sparse_stride(b, &ip);
                }
                self.sink.uint(ix, &ip, "byteOffset", Optional);
                self.sink.uint_in(
                    ix,
                    &ip,
                    "componentType",
                    Required,
                    &[UNSIGNED_BYTE, UNSIGNED_SHORT, UNSIGNED_INT],
                );
            }
        }
        if let Some(vals) = self.sink.field(s, sp, "values", Required) {
            let vp = join(sp, "values");
            if self.sink.props(vals, &vp, &["bufferView", "byteOffset"]) {
                if let Some(b) = self.idx(vals, &vp, "bufferView", BufferViews, Required) {
                    self.use_view_direct(b, Usage::Other, &format!("{}/bufferView", vp));
                    self.sparse_stride(b, &vp);
                }
                self.sink.uint(vals, &vp, "byteOffset", Optional);
            }
        }
    }

    /// Sparse indices and values are tightly packed: their buffer views cannot have a stride.
    fn sparse_stride(&mut self, bv: usize, ptr: &str) {
        if self.views.get(bv).and_then(Option::as_ref).is_some_and(|v| v.stride.is_some()) {
            self.sink.error("BUFFER_VIEW_INVALID_BYTE_STRIDE", join(ptr, "bufferView"), "Only buffer views with raw vertex data can have byteStride.");
        }
    }

    /// Reads every element once: finite floats, and declared min/max against the real data.
    fn accessor_data(&mut self, i: usize, p: &str) {
        let Some(a) = self.accessor(i) else { return };
        // Declared bounds are JSON doubles; float data is f32, so compare at f32 precision.
        let as_stored = |d: f64| if a.ct == FLOAT { d as f32 as f64 } else { d };
        // Fast path: one typed pass. If the data is finite and matches the declared bounds,
        // there is nothing to report, which is the common case by far.
        let Some(fast) = self.view(i).map(|v| crate::scan::bounds(&v)) else { return };
        let bounds_ok = |declared: &Option<Vec<f64>>, actual: &[f64; 16]| {
            declared.as_ref().is_none_or(|d| d.iter().enumerate().all(|(c, &x)| !actual[c].is_finite() || as_stored(x) == actual[c]))
        };
        if !fast.non_finite && bounds_ok(&a.min, &fast.lo) && bounds_ok(&a.max, &fast.hi) {
            return;
        }
        let stats = self.view(i).map(|v| {
            let n = v.components();
            let mut lo = [f64::INFINITY; 16];
            let mut hi = [f64::NEG_INFINITY; 16];
            let mut below = [0usize; 16];
            let mut above = [0usize; 16];
            let mut bad_floats = Vec::new();
            for e in 0..v.count {
                for c in 0..n {
                    let x = v.raw(e, c);
                    if !x.is_finite() {
                        bad_floats.push((e * n + c, x));
                        continue;
                    }
                    lo[c] = lo[c].min(x);
                    hi[c] = hi[c].max(x);
                    if a.min.as_ref().is_some_and(|m| x < as_stored(m[c])) {
                        below[c] += 1;
                    }
                    if a.max.as_ref().is_some_and(|m| x > as_stored(m[c])) {
                        above[c] += 1;
                    }
                }
            }
            (lo, hi, below, above, bad_floats)
        });
        let Some((lo, hi, below, above, bad_floats)) = stats else {
            return;
        };
        // No point formatting more messages than the sink can still take (plus one, which
        // marks the report truncated).
        let room = self.sink.room("ACCESSOR_INVALID_FLOAT");
        for (idx, x) in bad_floats.into_iter().take(room.saturating_add(1)) {
            self.sink.error(
                "ACCESSOR_INVALID_FLOAT",
                p,
                format!("Accessor element at index {idx} is {}.", vertex::dart(x)),
            );
        }
        for (key, declared, actual, outside) in
            [("min", &a.min, &lo, &below), ("max", &a.max, &hi, &above)]
        {
            let Some(declared) = declared else { continue };
            for (c, &d) in declared.iter().enumerate() {
                let (d, x) = (as_stored(d), actual[c]);
                if !x.is_finite() || x == d {
                    continue;
                }
                let cp = format!("{p}/{key}/{c}");
                let (mismatch, out_of_bound) = if key == "min" {
                    ("ACCESSOR_MIN_MISMATCH", "ACCESSOR_ELEMENT_OUT_OF_MIN_BOUND")
                } else {
                    ("ACCESSOR_MAX_MISMATCH", "ACCESSOR_ELEMENT_OUT_OF_MAX_BOUND")
                };
                // Float accessors print as Dart doubles (`1.0`), integer ones as integers.
                let show = |v: f64| if a.ct == FLOAT { vertex::dart(v) } else { format!("{v}") };
                let (long, side) = if key == "min" { ("minimum", "less") } else { ("maximum", "greater") };
                self.sink.error(mismatch, cp.clone(), format!("Declared {long} value for this component ({}) does not match actual {long} ({}).", show(d), show(x)));
                if outside[c] > 0 {
                    self.sink.error(
                        out_of_bound,
                        cp,
                        format!(
                            "Accessor contains {} element(s) {side} than declared {long} value {}.",
                            outside[c],
                            show(d)
                        ),
                    );
                }
            }
        }
    }

    // ---- images, textures, samplers, materials -------------------------------------------

    fn samplers(&mut self) {
        let root = self.root;
        for (_, s, p) in items(root, Samplers) {
            if !self
                .sink
                .props(s, &p, &["magFilter", "minFilter", "wrapS", "wrapT", "name"])
            {
                continue;
            }
            self.sink.string(s, &p, "name", Optional);
            self.sink
                .uint_in(s, &p, "magFilter", Optional, &[9728, 9729]);
            self.sink.uint_in(
                s,
                &p,
                "minFilter",
                Optional,
                &[9728, 9729, 9984, 9985, 9986, 9987],
            );
            self.sink
                .uint_in(s, &p, "wrapS", Optional, &[33071, 33648, 10497]);
            self.sink
                .uint_in(s, &p, "wrapT", Optional, &[33071, 33648, 10497]);
        }
    }

    fn images(&mut self, resolver: &mut dyn Resolver) {
        let root = self.root;
        let mut mimes = vec!["image/jpeg", "image/png"];
        if self.loaded("EXT_texture_webp") {
            mimes.push("image/webp");
        }
        self.image_mime = vec![None; self.len[Images as usize]];
        for (ii, im, p) in items(root, Images) {
            if !self
                .sink
                .props(im, &p, &["uri", "mimeType", "bufferView", "name"])
            {
                continue;
            }
            self.sink.string(im, &p, "name", Optional);
            // Listed in the report whatever happens below; filled in as more is known.
            let ri = self.info.resources.len();
            self.info.resources.push(crate::report::Resource { pointer: p.clone(), ..Default::default() });
            let uri = self.sink.string(im, &p, "uri", Optional);
            let bv = self.idx(im, &p, "bufferView", BufferViews, Optional);
            if let Some(b) = bv {
                self.use_view_direct(b, Usage::Image, &join(&p, "bufferView"));
            }
            if bv
                .and_then(|b| self.views.get(b)?.as_ref())
                .is_some_and(|v| v.stride.is_some())
            {
                self.sink.error(
                    "IMAGE_BUFFER_VIEW_WITH_BYTESTRIDE",
                    join(&p, "bufferView"),
                    "bufferView.byteStride must not be defined for buffer views containing image data.",
                );
            }
            let mime = self.sink.string(im, &p, "mimeType", Optional);
            const KNOWN: [&str; 4] = ["image/jpeg", "image/png", "image/webp", "image/ktx2"];
            self.image_mime[ii] = mime.and_then(|m| KNOWN.iter().find(|k| **k == m).copied());
            if let Some(m) = mime
                && !mimes.contains(&m)
            {
                self.sink.error(
                    "VALUE_NOT_IN_LIST",
                    join(&p, "mimeType"),
                    format!("Invalid value '{m}'. Valid values are {}.", crate::report::one_of(&mimes, true)),
                );
            }
            if uri.is_some() == im.get("bufferView").is_some() {
                self.sink.error(
                    "ONE_OF_MISMATCH",
                    p.clone(),
                    "Exactly one of ('bufferView', 'uri') properties must be defined.",
                );
            }
            if im.get("bufferView").is_some() && im.get("mimeType").is_none() {
                self.sink.error(
                    "UNSATISFIED_DEPENDENCY",
                    join(&p, "bufferView"),
                    "Dependency failed. 'mimeType' must be defined.",
                );
            }
            // Khronos leaves an image to its extensions instead of fetching it, but only to
            // extensions it reads on image objects, and none of the supported ones is valid there.
            let has_ext = false;
            // Only the header bytes matter, so a GLB-stored image is read in place, never copied.
            let (decoded, mime_ptr) = if has_ext {
                continue;
            } else if let Some(u) = uri {
                let up = join(&p, "uri");
                let declared = match uri::classify(u) {
                    Uri::Data { mime: m, .. } => Some(m.to_ascii_lowercase()),
                    _ => None,
                };
                let external = !u.starts_with("data:") && !matches!(uri::classify(u), Uri::Invalid);
                if external {
                    self.info.resources[ri].storage = Some("external");
                    self.info.resources[ri].uri = Some(u.to_string());
                }
                let Some((bytes, _)) = self.load_uri(u, &up, resolver, &[], "") else { continue };
                if let Some(d) = declared
                    && image::detect(&bytes) != Some(d.as_str())
                {
                    self.sink.error(
                        "INVALID_URI",
                        up,
                        format!("Invalid URI '{u}'. Parser output:\nThe declared mediatype does not match the embedded content."),
                    );
                    continue;
                }
                if !external {
                    self.info.resources[ri].storage = Some("data-uri");
                }
                (image::decode(&bytes), up)
            } else if let Some(b) = bv {
                self.info.resources[ri].storage = Some("buffer-view");
                let slice = self.views[b].as_ref().and_then(|v| self.view_slice(v, 0));
                let Some(slice) = slice else { continue };
                (image::decode(slice), join(&p, "bufferView"))
            } else {
                continue;
            };
            match decoded {
                Err(image::Error::Unrecognized) => {
                    self.sink.warn("IMAGE_UNRECOGNIZED_FORMAT", p.clone(), "Image format not recognized.");
                }
                Err(image::Error::Eos) => {
                    self.sink.error("IMAGE_UNEXPECTED_EOS", p.clone(), "Unexpected end of image stream.");
                }
                Err(image::Error::Invalid(why)) => {
                    self.sink.error("IMAGE_DATA_INVALID", p.clone(), format!("Image data is invalid. {why}"));
                }
                Ok(h) => {
                    self.info.resources[ri].mime_type = Some(h.mime);
                    self.info.resources[ri].image = Some(crate::report::ImageFacts {
                        width: h.width,
                        height: h.height,
                        format: h.format,
                        primaries: h.primaries,
                        transfer: h.transfer,
                        bits: h.bits,
                    });
                    if self.image_mime[ii].is_none() && mime.is_none() {
                        self.image_mime[ii] = Some(h.mime);
                    }
                    if !mimes.contains(&h.mime) {
                        self.sink.error("IMAGE_NON_ENABLED_MIME_TYPE", p.clone(), format!("'{}' MIME type requires an extension.", h.mime));
                    }
                    if let Some(m) = mime
                        && m != h.mime
                    {
                        self.sink.warn(
                            "IMAGE_MIME_TYPE_INVALID",
                            mime_ptr,
                            format!("Recognized image format '{}' does not match declared image format '{m}'.", h.mime),
                        );
                    }
                    if !h.width.is_power_of_two() || !h.height.is_power_of_two() {
                        self.sink.info(
                            "IMAGE_NPOT_DIMENSIONS",
                            p.clone(),
                            format!("Image has non-power-of-two dimensions: {}x{}.", h.width, h.height),
                        );
                    }
                    if h.unsupported_features {
                        self.sink.warn(
                            "IMAGE_FEATURES_UNSUPPORTED",
                            p.clone(),
                            "Image contains unsupported features like non-default colorspace information, non-square pixels, or animation.",
                        );
                    }
                }
            }
        }
    }

    fn textures(&mut self) {
        let root = self.root;
        for (_, t, p) in items(root, Textures) {
            if !self.sink.props(t, &p, &["sampler", "source", "name"]) {
                continue;
            }
            self.sink.string(t, &p, "name", Optional);
            self.idx(t, &p, "sampler", Samplers, Optional);
            let mime_of = |c: &Self, i: usize| c.image_mime.get(i).copied().flatten();
            if let Some(src) = self.idx(t, &p, "source", Images, Optional)
                && let Some(m) = mime_of(self, src)
                && !matches!(m, "image/jpeg" | "image/png")
            {
                self.sink.error("TEXTURE_INVALID_IMAGE_MIME_TYPE", join(&p, "source"), format!("Invalid MIME type '{m}' for the texture source. Valid MIME types are ('image/jpeg', 'image/png')."));
            }
            if let Some(src) = self.texture_extensions(t, &p)
                && let Some(m) = mime_of(self, src)
                && m != "image/webp"
            {
                self.sink.error("TEXTURE_INVALID_IMAGE_MIME_TYPE", format!("{p}/extensions/EXT_texture_webp/source"), format!("Invalid MIME type '{m}' for the texture source. Valid MIME types are ('image/webp')."));
            }
        }
    }

    fn unit_factors(&mut self, o: &Value, ptr: &str, key: &str, n: usize) {
        if let Some(f) = self.sink.num_array(o, ptr, key, Optional, Some(n)) {
            for (i, x) in f.iter().enumerate() {
                if !(0.0..=1.0).contains(x) {
                    self.sink.error(
                        "VALUE_NOT_IN_RANGE",
                        format!("{ptr}/{key}/{i}"),
                        format!("Value {} is out of range.", o.get(key).and_then(Value::as_array).and_then(|a| a.get(i)).map(dart_value).unwrap_or_default()),
                    );
                }
            }
        }
    }

    fn materials(&mut self) {
        let root = self.root;
        let props = [
            "name",
            "pbrMetallicRoughness",
            "normalTexture",
            "occlusionTexture",
            "emissiveTexture",
            "emissiveFactor",
            "alphaMode",
            "alphaCutoff",
            "doubleSided",
        ];
        for (_, m, p) in items(root, Materials) {
            if !self.sink.props(m, &p, &props) {
                self.material_uvs.push(Vec::new());
                self.material_tangent.push((false, false));
                continue;
            }
            self.sink.string(m, &p, "name", Optional);
            let mut uvs = Vec::new();
            if let Some(pbr) = self.sink.field(m, &p, "pbrMetallicRoughness", Optional) {
                let pp = join(&p, "pbrMetallicRoughness");
                let pbr_props = [
                    "baseColorFactor",
                    "baseColorTexture",
                    "metallicFactor",
                    "roughnessFactor",
                    "metallicRoughnessTexture",
                ];
                if self.sink.props(pbr, &pp, &pbr_props) {
                    self.unit_factors(pbr, &pp, "baseColorFactor", 4);
                    self.sink.num_range(pbr, &pp, "metallicFactor", 0.0, 1.0);
                    self.sink.num_range(pbr, &pp, "roughnessFactor", 0.0, 1.0);
                    uvs.extend(self.texture_ref(pbr, &pp, "baseColorTexture", None));
                    uvs.extend(self.texture_ref(pbr, &pp, "metallicRoughnessTexture", None));
                }
            }
            uvs.extend(self.texture_ref(m, &p, "normalTexture", Some("scale")));
            uvs.extend(self.texture_ref(m, &p, "occlusionTexture", Some("strength")));
            uvs.extend(self.texture_ref(m, &p, "emissiveTexture", None));
            self.unit_factors(m, &p, "emissiveFactor", 3);
            let mode = self
                .sink
                .str_in(m, &p, "alphaMode", Optional, &["OPAQUE", "MASK", "BLEND"]);
            self.sink.num_from(m, &p, "alphaCutoff", Optional, 0.0, false);
            // On the key being there, whatever its value (Khronos).
            if m.get("alphaCutoff").is_some() && mode != Some("MASK") {
                self.sink.warn(
                    "MATERIAL_ALPHA_CUTOFF_INVALID_MODE",
                    join(&p, "alphaCutoff"),
                    "Alpha cutoff is supported only for 'MASK' alpha mode.",
                );
            }
            self.sink.boolean(m, &p, "doubleSided");
            // Texture bindings inside known material extensions (clearcoat, sheen, ...) also
            // need UVs; unknown extensions are not read, as in Khronos.
            let mx = self.material_extensions(m, &p);
            uvs.extend(mx.uvs);
            let needs_tangent = m.get("normalTexture").is_some_and(|t| t.as_object().is_some()) || mx.needs_tangent;
            self.material_tangent
                .push((needs_tangent, m.get("normalTexture").is_some_and(|t| t.as_object().is_some())));
            self.material_uvs.push(uvs);
        }
    }

    // ---- meshes ------------------------------------------------------------------------------

    fn meshes(&mut self) {
        let root = self.root;
        for (_, m, p) in items(root, Meshes) {
            let mut facts = MeshFacts::default();
            if !self.sink.props(m, &p, &["primitives", "weights", "name"]) {
                self.meshes.push(facts);
                continue;
            }
            self.sink.string(m, &p, "name", Optional);
            let weights = self.sink.num_array(m, &p, "weights", Optional, None);
            // Like Khronos: one non-object element voids the whole list, and without a list of
            // primitives nothing else about the mesh is checked.
            let mut prims = self.sink.array(m, &p, "primitives", Required);
            for v in prims.unwrap_or(&[]) {
                if v.as_object().is_none() {
                    self.sink.error(
                        "ARRAY_TYPE_MISMATCH",
                        join(&p, "primitives"),
                        format!("Type mismatch. Array element {} is not a 'object'.", dart_value(v)),
                    );
                    prims = None;
                }
            }
            facts.has_weights = weights.is_some();
            let mut target_count = 0;
            if let Some(prims) = prims {
                facts.has_prims = true;
                // Every primitive is a draw call in the report, valid or not.
                self.info.draw_call_count += prims.len();
                for (pi, prim) in prims.iter().enumerate() {
                    let pp = join_idx(&join(&p, "primitives"), pi);
                    let prim_facts = self.primitive(prim, &pp);
                    facts.skinned |= prim_facts.joints != 0;
                    let count = prim_facts.targets.unwrap_or(0);
                    if pi == 0 {
                        facts.first_targets = prim_facts.targets;
                        target_count = count;
                    } else if count != target_count {
                        self.sink.error(
                            "MESH_PRIMITIVES_UNEQUAL_TARGETS_COUNT",
                            if count > 0 { join(&pp, "targets") } else { pp.clone() },
                            "All primitives must have the same number of morph targets.",
                        );
                    }
                }
                if let Some(w) = &weights
                    && w.len() != target_count
                {
                    self.sink.error(
                        "MESH_INVALID_WEIGHTS_COUNT",
                        join(&p, "weights"),
                        format!("The length of weights array ({}) does not match the number of morph targets ({target_count}).", w.len()),
                    );
                }
            }
            if target_count > 0 {
                self.info.has_morph_targets = true;
            }
            self.meshes.push(facts);
        }
    }

    /// One mesh primitive, following Khronos's `MeshPrimitive.fromMap` and `link`: the names in
    /// `attributes` decide what the primitive has (POSITION, NORMAL, TANGENT, how many
    /// TEXCOORD/COLOR/JOINTS/WEIGHTS sets), whether or not their accessors exist; the
    /// accessors that do exist are then checked one by one.
    fn primitive(&mut self, prim: &Value, pp: &str) -> PrimFacts {
        let mut facts = PrimFacts::default();
        if !self.sink.props(
            prim,
            pp,
            &["attributes", "indices", "material", "mode", "targets"],
        ) {
            return facts;
        }
        // None is Khronos's -1: given, but not one of the seven modes.
        let mode: Option<u64> = match prim.get("mode") {
            None => Some(4),
            Some(_) => match self.sink.uint(prim, pp, "mode", Optional) {
                Some(m) if m <= 6 => Some(m),
                Some(m) => {
                    self.sink.error("VALUE_NOT_IN_RANGE", join(pp, "mode"), format!("Value {m} is out of range."));
                    None
                }
                None => None,
            },
        };

        // ---- attribute names ----
        let ap = join(pp, "attributes");
        let members: Option<&[crate::json::Member]> = match self.sink.field(prim, pp, "attributes", Required) {
            None => None,
            Some(attrs) => match attrs.as_object() {
                None => {
                    self.sink.error(
                        "TYPE_MISMATCH",
                        ap.clone(),
                        format!("Type mismatch. Property value {} is not a 'object'.", dart_value(attrs)),
                    );
                    None
                }
                Some([]) => {
                    self.sink.error("EMPTY_ENTITY", ap.clone(), "Entity cannot be empty.");
                    None
                }
                Some(m) => Some(m),
            },
        };
        let (mut has_position, mut has_normal, mut has_tangent) = (false, false, false);
        // Per indexed semantic: (how many sets, highest set number).
        let mut sets = [("COLOR", 0i64, -1i64), ("JOINTS", 0, -1), ("WEIGHTS", 0, -1), ("TEXCOORD", 0, -1)];
        let (mut uvs_n, mut joints_n) = (0usize, 0usize);
        if let Some(members) = members {
            for (name, val) in members {
                let p = format!("{ap}/{}", crate::report::esc(name));
                match semantic(name) {
                    Some(("POSITION", _)) => has_position = true,
                    Some(("NORMAL", _)) => has_normal = true,
                    Some(("TANGENT", _)) => has_tangent = true,
                    Some((base, Some(set))) => {
                        if let Some(s) = sets.iter_mut().find(|s| s.0 == base) {
                            s.1 += 1;
                            s.2 = s.2.max(set);
                        }
                    }
                    Some(_) => {}
                    None => self.sink.error("MESH_PRIMITIVE_INVALID_ATTRIBUTE", p.clone(), "Invalid attribute name."),
                }
                if val.as_uint().is_none() {
                    self.sink.error("INVALID_INDEX", p, "Index must be a non-negative integer.");
                }
            }
            if !has_position {
                self.sink.warn("MESH_PRIMITIVE_NO_POSITION", ap.clone(), "No POSITION attribute found.");
            }
            if has_tangent && !has_normal {
                self.sink.warn(
                    "MESH_PRIMITIVE_TANGENT_WITHOUT_NORMAL",
                    join(&ap, "TANGENT"),
                    "TANGENT attribute without NORMAL found.",
                );
            }
            // Sets must be numbered from 0 without gaps; a semantic that is not, is ignored.
            let mut counts = [0usize; 4];
            for (k, &(base, n, max)) in sets.iter().enumerate() {
                if max.wrapping_add(1) != n {
                    self.sink.error("MESH_PRIMITIVE_INDEXED_SEMANTIC_CONTINUITY", ap.clone(), format!("Indices for indexed attribute semantic '{base}' must start with 0 and be continuous. Total expected indices: {}, total provided indices: {n}.", max.wrapping_add(1)));
                } else {
                    counts[k] = n as usize;
                }
            }
            let weights_n = counts[2];
            joints_n = counts[1];
            uvs_n = counts[3];
            if joints_n != weights_n {
                self.sink.error(
                    "MESH_PRIMITIVE_JOINTS_WEIGHTS_MISMATCH",
                    ap.clone(),
                    format!("Number of JOINTS attribute semantics ({joints_n}) does not match the number of WEIGHTS ({weights_n})."),
                );
                joints_n = 0; // no joints data from here on
            }
        }
        facts.joints = joints_n;

        // ---- morph target names ----
        let targets: Option<&[Value]> = match self.sink.array(prim, pp, "targets", Optional) {
            None => None,
            Some(list) => {
                let tsp = join(pp, "targets");
                let mut bad = false;
                for (t, tv) in list.iter().enumerate() {
                    let Some(tm) = tv.as_object() else {
                        self.sink.error(
                            "ARRAY_TYPE_MISMATCH",
                            tsp.clone(),
                            format!("Type mismatch. Array element {} is not a 'object'.", dart_value(tv)),
                        );
                        bad = true;
                        continue;
                    };
                    if tm.is_empty() {
                        self.sink.error("EMPTY_ENTITY", join_idx(&tsp, t), "Entity cannot be empty.");
                        bad = true;
                        continue;
                    }
                    for (k, val) in tm {
                        let kp = format!("{tsp}/{t}/{}", crate::report::esc(k));
                        let named = k.starts_with('_')
                            || matches!(k.as_ref(), "POSITION" | "NORMAL" | "TANGENT")
                            || matches!(semantic(k), Some(("TEXCOORD" | "COLOR", Some(_))));
                        if !named {
                            self.sink.error("MESH_PRIMITIVE_INVALID_ATTRIBUTE", kp.clone(), "Invalid attribute name.");
                        }
                        if val.as_uint().is_none() {
                            self.sink.error("INVALID_INDEX", kp, "Index must be a non-negative integer.");
                        }
                    }
                }
                // One bad element voids the whole list.
                (!bad).then_some(list)
            }
        };
        facts.targets = targets.map(<[_]>::len);

        // ---- the attribute accessors ----
        let mut vertex_count: Option<u64> = None;
        // Name and element count of every attribute whose accessor exists.
        let mut base: Vec<(&str, i64)> = Vec::new();
        let mut resolved = 0usize;
        for (name, val) in members.unwrap_or(&[]) {
            let Some(n) = val.as_uint() else { continue };
            let p = format!("{ap}/{}", crate::report::esc(name));
            let Some(ai) = self.check_idx(n, || p.clone(), Accessors) else { continue };
            resolved += 1;
            let Some(a) = self.accessor(ai) else { continue };
            base.push((name.as_ref(), a.k_count()));
            self.use_accessor(ai, AccUse::VertexAttribute, &p);
            if name == "POSITION" && (a.min.is_none() || a.max.is_none()) {
                self.sink.error(
                    "MESH_PRIMITIVE_POSITION_ACCESSOR_WITHOUT_BOUNDS",
                    p.clone(),
                    "accessor.min and accessor.max must be defined for POSITION attribute accessor.",
                );
            }
            // The format list goes by the part of the name before the first underscore.
            match formats_for(&ATTRIBUTE_FORMATS, name, self.quantized) {
                Some(valid) if !valid.contains(&(a.ty, a.ct, a.normalized)) => self.sink.error(
                    "MESH_PRIMITIVE_ATTRIBUTES_ACCESSOR_INVALID_FORMAT",
                    p.clone(),
                    format!("Invalid accessor format '{}' for this attribute semantic. Must be one of {}.", describe(&a), format_list(&valid)),
                ),
                Some(_) => {
                    // Valid format: schedule the per-element checks for this use of the accessor.
                    let kind = match name.as_ref() {
                        "NORMAL" => Some(Check::Normal),
                        "TANGENT" => Some(Check::Tangent),
                        "COLOR_0" if a.ct == FLOAT => Some(Check::Color),
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        self.elem_checks.push(ElemCheck { acc: ai, kind, ptr: p.clone() });
                    }
                }
                None if a.ct == UNSIGNED_INT => self.sink.error(
                    "MESH_PRIMITIVE_ATTRIBUTES_ACCESSOR_UNSIGNED_INT",
                    p.clone(),
                    "Mesh attributes cannot use UNSIGNED_INT component type.",
                ),
                None => {}
            }
            self.attribute_alignment(&a, &p);
            // The first accessor with a usable count sets the vertex count.
            match vertex_count {
                None => vertex_count = a.count_opt(),
                Some(c) if Some(c) != a.count_opt() => self.sink.error(
                    "MESH_PRIMITIVE_UNEQUAL_ACCESSOR_COUNT",
                    p.clone(),
                    "All accessors of the same primitive must have the same count.",
                ),
                _ => {}
            }
            self.shared_view(ai, &a, &p);
        }
        self.info.max_attributes = self.info.max_attributes.max(resolved);
        self.info.max_uvs = self.info.max_uvs.max(uvs_n);
        self.info.max_influences = self.info.max_influences.max(joints_n * 4);

        // ---- indices ----
        let mut elements = vertex_count;
        if let Some(ii) = self.idx(prim, pp, "indices", Accessors, Optional) {
            self.use_accessor(ii, AccUse::PrimitiveIndices, &join(pp, "indices"));
            if let Some(count) = self.indices(ii, &join(pp, "indices"), vertex_count, mode) {
                elements = count;
            }
        }
        if let (Some(n), Some(mode)) = (elements, mode) {
            let ok = match mode {
                1 => n % 2 == 0,
                2 | 3 => n >= 2,
                4 => n % 3 == 0,
                5 | 6 => n >= 3,
                _ => true,
            };
            if !ok {
                self.sink.warn(
                    "MESH_PRIMITIVE_INCOMPATIBLE_MODE",
                    pp,
                    format!("Number of vertices or indices ({n}) is not compatible with used drawing mode ('{}').", ["POINTS", "LINES", "LINE_LOOP", "LINE_STRIP", "TRIANGLES", "TRIANGLE_STRIP", "TRIANGLE_FAN"][us(mode)]),
                );
            }
        }
        // Counts near 2^53 from thousands of primitives must not overflow the totals.
        self.info.total_vertex_count = self.info.total_vertex_count.saturating_add(vertex_count.unwrap_or(0));
        self.info.total_triangle_count = self.info.total_triangle_count.saturating_add(match (mode, elements) {
            (Some(4), Some(n)) => n / 3,
            (Some(5 | 6), Some(n)) => n.saturating_sub(2),
            _ => 0,
        });

        // ---- material ----
        let material = self.idx(prim, pp, "material", Materials, Optional);
        let mut used_uvs = vec![false; uvs_n];
        let (needs_tangent, can_provide) = material
            .and_then(|mi| self.material_tangent.get(mi).copied())
            .unwrap_or((false, false));
        if material.is_some() && needs_tangent && !(has_normal && has_tangent) {
            if can_provide {
                self.sink.warn("MESH_PRIMITIVE_GENERATED_TANGENT_SPACE", join(pp, "material"), "Material requires a tangent space but the mesh primitive does not provide it. Runtime-generated tangent space may be non-portable across implementations.");
            } else {
                self.sink.error(
                    "MESH_PRIMITIVE_NO_TANGENT_SPACE",
                    join(pp, "material"),
                    "Material requires a tangent space but the mesh primitive does not provide it and the material does not contain a normal map to generate it.",
                );
            }
        }
        if let Some(mi) = material {
            for k in 0..self.material_uvs.get(mi).map_or(0, Vec::len) {
                let tc = self.material_uvs[mi][k].1;
                if tc >= uvs_n as u64 {
                    let binding = &self.material_uvs[mi][k].0;
                    let message = format!("Material is incompatible with mesh primitive: Texture binding '{binding}' needs 'TEXCOORD_{tc}' attribute.");
                    self.sink.error("MESH_PRIMITIVE_TOO_FEW_TEXCOORDS", join(pp, "material"), message);
                } else {
                    used_uvs[us(tc)] = true;
                }
            }
        }
        if has_tangent && !needs_tangent {
            self.sink.info(
                "UNUSED_MESH_TANGENT",
                join(&ap, "TANGENT"),
                "Tangents are not used because the material has no normal texture.",
            );
        }
        self.primitive_variants(prim, pp, uvs_n, &mut used_uvs);
        for (k, _) in used_uvs.iter().enumerate().filter(|(_, u)| !**u) {
            self.sink.info(
                "UNUSED_OBJECT",
                format!("{ap}/TEXCOORD_{k}"),
                "This object may be unused.",
            );
        }

        // ---- the morph target accessors ----
        let base_count: std::collections::HashMap<&str, i64> = base.iter().copied().collect();
        for (t, tv) in targets.unwrap_or(&[]).iter().enumerate() {
            for (k, val) in tv.as_object().unwrap_or(&[]) {
                let Some(n) = val.as_uint() else { continue };
                let kp = format!("{pp}/targets/{t}/{}", crate::report::esc(k));
                let Some(ai) = self.check_idx(n, || kp.clone(), Accessors) else { continue };
                let Some(a) = self.accessor(ai) else { continue };
                self.use_accessor(ai, AccUse::VertexAttribute, &kp);
                match base_count.get(k.as_ref()) {
                    None => self.sink.error(
                        "MESH_PRIMITIVE_MORPH_TARGET_NO_BASE_ACCESSOR",
                        kp.clone(),
                        "The mesh primitive does not define this attribute semantic.",
                    ),
                    Some(c) if *c != a.k_count() => self.sink.error(
                        "MESH_PRIMITIVE_MORPH_TARGET_INVALID_ATTRIBUTE_COUNT",
                        kp.clone(),
                        "Base accessor has different count.",
                    ),
                    _ => {}
                }
                if k == "POSITION" && (a.min.is_none() || a.max.is_none()) {
                    self.sink.error(
                        "MESH_PRIMITIVE_POSITION_ACCESSOR_WITHOUT_BOUNDS",
                        kp.clone(),
                        "accessor.min and accessor.max must be defined for POSITION attribute accessor.",
                    );
                }
                if let Some(valid) = formats_for(&MORPH_FORMATS, k, self.quantized)
                    && !valid.contains(&(a.ty, a.ct, a.normalized))
                {
                    self.sink.error(
                        "MESH_PRIMITIVE_ATTRIBUTES_ACCESSOR_INVALID_FORMAT",
                        kp.clone(),
                        format!("Invalid accessor format '{}' for this attribute semantic. Must be one of {}.", describe(&a), format_list(&valid)),
                    );
                }
                self.attribute_alignment(&a, &kp);
                self.shared_view(ai, &a, &kp);
            }
        }
        facts
    }

    /// Vertex data must start on a 4-byte boundary, and so must each element when the buffer
    /// view has no byteStride.
    fn attribute_alignment(&mut self, a: &Accessor, ptr: &str) {
        if !a.byte_offset.is_multiple_of(4)
            || (!a.layout.last_size.is_multiple_of(4)
                && a.buffer_view
                    .and_then(|b| self.views[b].as_ref())
                    .is_some_and(|v| v.stride.is_none()))
        {
            self.sink.error(
                "MESH_PRIMITIVE_ACCESSOR_UNALIGNED",
                ptr,
                "Vertex attribute data must be aligned to 4-byte boundaries.",
            );
        }
    }

    /// Two different vertex accessors in one buffer view need an explicit byteStride.
    fn shared_view(&mut self, ai: usize, a: &Accessor, ptr: &str) {
        let Some(b) = a.buffer_view else { return };
        if self.views.get(b).and_then(Option::as_ref).is_none_or(|v| v.stride.is_some()) {
            return;
        }
        if self.view_accessors.len() <= b {
            self.view_accessors.resize(b + 1, Default::default());
        }
        let set = &mut self.view_accessors[b];
        if set.insert(ai) && set.len() > 1 {
            self.sink.error(
                "MESH_PRIMITIVE_ACCESSOR_WITHOUT_BYTESTRIDE",
                ptr,
                "bufferView.byteStride must be defined when two or more accessors use the same buffer view.",
            );
        }
    }

    /// Checks an indices accessor; returns its element count (None inside: no usable count).
    fn indices(
        &mut self,
        ii: usize,
        ip: &str,
        vertex_count: Option<u64>,
        mode: Option<u64>,
    ) -> Option<Option<u64>> {
        let a = self.accessor(ii)?;
        // Checked before, and whatever, the format.
        if a.buffer_view
            .and_then(|b| self.views[b].as_ref())
            .is_some_and(|v| v.stride.is_some())
        {
            self.sink.error(
                "MESH_PRIMITIVE_INDICES_ACCESSOR_WITH_BYTESTRIDE",
                ip,
                "bufferView.byteStride must not be defined for indices accessor.",
            );
        }
        // An unusable mode stands for all of them, so triangles are still looked at.
        let triangles = mode.is_none_or(|m| m == 4);
        if !(a.ty == "SCALAR"
            && !a.normalized
            && matches!(a.ct, UNSIGNED_BYTE | UNSIGNED_SHORT | UNSIGNED_INT))
        {
            self.sink.error(
                "MESH_PRIMITIVE_INDICES_ACCESSOR_INVALID_FORMAT",
                ip,
                format!("Invalid indices accessor format '{}'. Must be one of ('{{SCALAR, UNSIGNED_BYTE}}', '{{SCALAR, UNSIGNED_SHORT}}', '{{SCALAR, UNSIGNED_INT}}').", describe(&a)),
            );
            return Some(a.count_opt());
        }
        let restart = match a.ct {
            UNSIGNED_BYTE => 0xFF,
            UNSIGNED_SHORT => 0xFFFF,
            _ => 0xFFFF_FFFF,
        };
        // An index accessor is often shared by many primitives: summarise it once.
        let stats = match self.index_cache.get(&ii) {
            Some(s) => Some(*s),
            None => {
                let s = self.view(ii).map(|v| crate::scan::index_stats(&v));
                if let Some(s) = s {
                    self.index_cache.insert(ii, s);
                }
                s
            }
        };
        let Some(stats) = stats else { return Some(a.count_opt()) };
        // With no vertex count (no usable attribute) the highest valid index is -1: all fail.
        let clean = stats.restarts == 0 && vertex_count.is_some_and(|vc| stats.max < vc);
        if clean {
            if triangles && stats.degenerate > 0 {
                self.sink.info(
                    "ACCESSOR_INDEX_TRIANGLE_DEGENERATE",
                    ip,
                    format!("Indices accessor contains {} degenerate triangles (out of {}).", stats.degenerate, a.count / 3),
                );
            }
            return Some(a.count_opt());
        }
        // Slow path, one issue per offending element, like the Khronos validator.
        let found = self.view(ii).map(|v| {
            // (out of range?, element, value): turned into messages only if they will be kept.
            let mut issues: Vec<(bool, usize, u64)> = Vec::new();
            let mut degenerate = 0usize;
            for e in 0..v.count {
                let x = v.raw(e, 0) as u64;
                if vertex_count.is_none_or(|vc| x >= vc) {
                    issues.push((true, e, x));
                }
                if x == restart {
                    issues.push((false, e, x));
                }
            }
            if triangles {
                for t in 0..v.count / 3 {
                    let (i0, i1, i2) = (v.raw(3 * t, 0), v.raw(3 * t + 1, 0), v.raw(3 * t + 2, 0));
                    if i0 == i1 || i1 == i2 || i0 == i2 {
                        degenerate += 1;
                    }
                }
            }
            (issues, degenerate, v.count / 3)
        });
        if let Some((issues, degenerate, total)) = found {
            for (oob, e, x) in issues {
                if oob {
                    self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_INDEX_OOB", || (ip.to_string(), format!("Indices accessor element at index {e} has value {x} that is greater than the maximum vertex index available ({}).", vertex_count.unwrap_or(0) as i64 - 1)));
                } else {
                    self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_INDEX_PRIMITIVE_RESTART", || (ip.to_string(), format!("Indices accessor contains primitive restart value ({x}) at index {e}.")));
                }
            }
            if degenerate > 0 {
                self.sink.info(
                    "ACCESSOR_INDEX_TRIANGLE_DEGENERATE",
                    ip,
                    format!("Indices accessor contains {degenerate} degenerate triangles (out of {total})."),
                );
            }
        }
        Some(a.count_opt())
    }

    // ---- cameras, nodes, skins, scenes ----------------------------------------------------

    fn cameras(&mut self) {
        let root = self.root;
        for (_, c, p) in items(root, Cameras) {
            if !self
                .sink
                .props(c, &p, &["type", "perspective", "orthographic", "name"])
            {
                continue;
            }
            // Checked before the type, so it is reported even when the type is missing.
            if c.get("orthographic").is_some() && c.get("perspective").is_some() {
                self.sink.error(
                    "ONE_OF_MISMATCH",
                    p.clone(),
                    "Exactly one of ('orthographic', 'perspective') properties must be defined.",
                );
            }
            let ty = self
                .sink
                .str_in(c, &p, "type", Required, &["orthographic", "perspective"]);
            self.sink.string(c, &p, "name", Optional);
            let Some(ty) = ty else { continue };
            let Some(cam) = self.sink.field(c, &p, ty, Required) else {
                continue;
            };
            let cp = format!("{p}/{ty}");
            // A value that failed its own check takes no part in the comparisons below.
            let (zfar, znear);
            if ty == "perspective" {
                if !self
                    .sink
                    .props(cam, &cp, &["aspectRatio", "yfov", "zfar", "znear"])
                {
                    continue;
                }
                let yfov = self.sink.num_from(cam, &cp, "yfov", Required, 0.0, true);
                if yfov.is_some_and(|y| y >= std::f64::consts::PI) {
                    self.sink.warn(
                        "CAMERA_YFOV_GEQUAL_PI",
                        cp.clone(),
                        "yfov should be less than Pi.",
                    );
                }
                zfar = self.sink.num_from(cam, &cp, "zfar", Optional, 0.0, true);
                znear = self.sink.num_from(cam, &cp, "znear", Required, 0.0, true);
                self.sink.num_from(cam, &cp, "aspectRatio", Optional, 0.0, true);
            } else {
                if !self
                    .sink
                    .props(cam, &cp, &["xmag", "ymag", "zfar", "znear"])
                {
                    continue;
                }
                let x = self.sink.num(cam, &cp, "xmag", Required);
                let y = self.sink.num(cam, &cp, "ymag", Required);
                zfar = self.sink.num_from(cam, &cp, "zfar", Required, 0.0, true);
                znear = self.sink.num_from(cam, &cp, "znear", Required, 0.0, false);
                for (key, v) in [("xmag", x), ("ymag", y)] {
                    match v {
                        Some(0.0) => self.sink.error(
                            "CAMERA_XMAG_YMAG_ZERO",
                            format!("{cp}/{key}"),
                            "xmag and ymag must not be zero.",
                        ),
                        Some(v) if v < 0.0 => self.sink.warn(
                            "CAMERA_XMAG_YMAG_NEGATIVE",
                            format!("{cp}/{key}"),
                            "xmag and ymag should not be negative.",
                        ),
                        _ => {}
                    }
                }
            }
            if let (Some(n), Some(f)) = (znear, zfar)
                && f <= n
            {
                self.sink.error(
                    "CAMERA_ZFAR_LEQUAL_ZNEAR",
                    cp,
                    "zfar must be greater than znear.",
                );
            }
        }
    }

    fn nodes(&mut self) {
        let root = self.root;
        self.mesh_weights_used = vec![false; self.meshes.len()];
        let n = self.len[Nodes as usize];
        self.parents = vec![None; n];
        self.children = vec![Vec::new(); n];
        self.node_matrix = vec![false; n];
        self.node_mesh = vec![None; n];
        let props = [
            "camera",
            "children",
            "skin",
            "matrix",
            "mesh",
            "rotation",
            "scale",
            "translation",
            "weights",
            "name",
        ];
        for (i, nd, p) in items(root, Nodes) {
            if !self.sink.props(nd, &p, &props) {
                continue;
            }
            self.sink.string(nd, &p, "name", Optional);
            self.node_extensions(nd, &p);
            self.idx(nd, &p, "camera", Cameras, Optional);
            let children = self.idx_list(nd, &p, "children", Nodes, Optional);
            let skin = self.idx(nd, &p, "skin", Skins, Optional);
            let mesh = self.idx(nd, &p, "mesh", Meshes, Optional);
            // "Given as an index", resolved or not: what Khronos's dependency checks look at.
            let names_index = |key: &str| nd.get(key).is_some_and(|v| v.as_uint().is_some());
            let matrix = self.sink.num_array(nd, &p, "matrix", Optional, Some(16));
            let mut rotation = self.sink.num_array(nd, &p, "rotation", Optional, Some(4));
            // Each component must lie in [-1, 1]; a rotation that fails is dropped, so it gets
            // no unit-length check and does not count as a rotation below.
            if let Some(r) = &rotation {
                let mut ok = true;
                for (k, x) in r.iter().enumerate() {
                    if !(-1.0..=1.0).contains(x) {
                        let shown = nd.get("rotation").and_then(Value::as_array).and_then(|a| a.get(k)).map(dart_value).unwrap_or_default();
                        self.sink.error("VALUE_NOT_IN_RANGE", format!("{p}/rotation/{k}"), format!("Value {shown} is out of range."));
                        ok = false;
                    }
                }
                if !ok {
                    rotation = None;
                }
            }
            let scale = self.sink.num_array(nd, &p, "scale", Optional, Some(3));
            let translation = self
                .sink
                .num_array(nd, &p, "translation", Optional, Some(3));
            let weights = self.sink.num_array(nd, &p, "weights", Optional, None);

            if let Some(m) = &matrix {
                // Khronos holds the matrix as 32-bit floats, so the tests are made on those.
                let m: [f32; 16] = std::array::from_fn(|k| m[k] as f32);
                if rotation.is_some() || scale.is_some() || translation.is_some() {
                    self.sink.error("NODE_MATRIX_TRS", join(&p, "matrix"), "A node can have either a matrix or any combination of translation/rotation/scale (TRS) properties.");
                }
                if m.iter().zip(IDENTITY).all(|(a, b)| *a as f64 == b) {
                    self.sink.info(
                        "NODE_MATRIX_DEFAULT",
                        join(&p, "matrix"),
                        "Do not specify default transform matrix.",
                    );
                } else if !trs_decomposable(&m) {
                    self.sink.error(
                        "NODE_MATRIX_NON_TRS",
                        join(&p, "matrix"),
                        "Matrix must be decomposable to TRS.",
                    );
                }
            }
            if let Some(r) = &rotation {
                // The length of the quaternion as Khronos stores it: four 32-bit floats.
                let len = r.iter().map(|x| (*x as f32 as f64).powi(2)).sum::<f64>().sqrt();
                if (1.0 - len).abs() > 0.00769 {
                    self.sink.error(
                        "ROTATION_NON_UNIT",
                        join(&p, "rotation"),
                        "Rotation quaternion must be normalized.",
                    );
                }
            }
            if !names_index("mesh") {
                if names_index("skin") {
                    self.sink.error(
                        "UNSATISFIED_DEPENDENCY",
                        join(&p, "skin"),
                        "Dependency failed. 'mesh' must be defined.",
                    );
                }
                if weights.is_some() {
                    self.sink.error(
                        "UNSATISFIED_DEPENDENCY",
                        join(&p, "weights"),
                        "Dependency failed. 'mesh' must be defined.",
                    );
                }
            }
            if let Some(mi) = mesh
                && let Some(f) = self.meshes.get(mi).copied().filter(|f| f.has_prims)
            {
                if skin.is_some() && !f.skinned {
                    self.sink.error(
                        "NODE_SKIN_WITH_NON_SKINNED_MESH",
                        p.clone(),
                        "Node has skin defined, but mesh has no joints data.",
                    );
                }
                if skin.is_none() && f.skinned {
                    self.sink.warn(
                        "NODE_SKINNED_MESH_WITHOUT_SKIN",
                        p.clone(),
                        "Node uses skinned mesh, but has no skin defined.",
                    );
                }
                match &weights {
                    Some(w) if Some(w.len()) != f.first_targets => self.sink.error(
                        "NODE_WEIGHTS_INVALID",
                        join(&p, "weights"),
                        format!(
                            "The length of weights array ({}) does not match the number of morph targets ({}).",
                            w.len(),
                            f.first_targets.map_or("null".to_string(), |t| t.to_string())
                        ),
                    ),
                    Some(_) => {}
                    // No weights of its own: the node shows the mesh's.
                    None => self.mesh_weights_used[mi] = true,
                }
            }
            self.node_matrix[i] = matrix.is_some();
            self.node_mesh[i] = mesh;
            for &(j, c) in &children {
                if self.parents[c].is_some() {
                    self.sink.error(
                        "NODE_PARENT_OVERRIDE",
                        join_idx(&join(&p, "children"), j),
                        format!("Value overrides parent of node {c}."),
                    );
                }
                self.parents[c] = Some(i); // the last parent wins, as in the Khronos validator
            }
            self.children[i] = children.into_iter().map(|(_, c)| c).collect();
        }
        self.node_loops();
        (self.node_roots, self.node_cyclic) = self.compute_roots();
        self.parent_kids = vec![Vec::new(); self.parents.len()];
        for (c, p) in self.parents.iter().enumerate() {
            if let Some(p) = *p {
                self.parent_kids[p].push(c);
            }
        }
    }

    /// For every node, where `n` steps along the parent links end (n = number of nodes): the
    /// tree's root, or for a node on or leading into a loop, some node of that loop. One pass,
    /// O(n) in total; asking each joint of each skin separately was O(joints x depth).
    fn compute_roots(&self) -> (Vec<usize>, Vec<bool>) {
        const NEW: u8 = 0;
        const TREE: u8 = 1;
        const LOOP: u8 = 2;
        const PATH: u8 = 3;
        let n = self.parents.len();
        let mut kind = vec![NEW; n];
        let mut root = vec![0usize; n];
        // For nodes that end in a loop: steps to reach it, and where they enter it.
        let mut tail = vec![0usize; n];
        let mut entry = vec![0usize; n];
        // For nodes on a loop: which loop, and their position in it.
        let mut loop_of = vec![0usize; n];
        let mut loop_pos = vec![0usize; n];
        let mut loops: Vec<Vec<usize>> = Vec::new();
        let mut on_path = vec![0usize; n];
        let mut path: Vec<usize> = Vec::new();
        for start in 0..n {
            if kind[start] != NEW {
                continue;
            }
            path.clear();
            let mut cur = start;
            loop {
                match kind[cur] {
                    NEW => {
                        kind[cur] = PATH;
                        on_path[cur] = path.len();
                        path.push(cur);
                        match self.parents[cur] {
                            Some(p) => cur = p,
                            None => {
                                for &x in &path {
                                    kind[x] = TREE;
                                    root[x] = cur;
                                }
                                break;
                            }
                        }
                    }
                    TREE => {
                        for &x in &path {
                            kind[x] = TREE;
                            root[x] = root[cur];
                        }
                        break;
                    }
                    LOOP => {
                        for (d, &x) in path.iter().rev().enumerate() {
                            kind[x] = LOOP;
                            tail[x] = tail[cur] + d + 1;
                            entry[x] = entry[cur];
                        }
                        break;
                    }
                    _ => {
                        // Met this walk's own path: path[at..] is a new loop.
                        let at = on_path[cur];
                        for (i, &x) in path[at..].iter().enumerate() {
                            kind[x] = LOOP;
                            tail[x] = 0;
                            entry[x] = x;
                            loop_of[x] = loops.len();
                            loop_pos[x] = i;
                        }
                        for (d, &x) in path[..at].iter().rev().enumerate() {
                            kind[x] = LOOP;
                            tail[x] = d + 1;
                            entry[x] = cur;
                        }
                        loops.push(path[at..].to_vec());
                        break;
                    }
                }
            }
        }
        for x in 0..n {
            if kind[x] == LOOP {
                let l = &loops[loop_of[entry[x]]];
                root[x] = l[(loop_pos[entry[x]] + (n - tail[x])) % l.len()];
            }
        }
        (root, kind.iter().map(|&k| k == LOOP).collect())
    }

    /// Every node has at most one parent, so the parent links form a "functional graph" and a
    /// loop is a cycle in it. Each node is visited once (O(n)), where walking every node's parent
    /// chain the way the Khronos validator does is O(n * depth). Same result: every node on a
    /// cycle is reported, nodes that merely hang off one are not.
    fn node_loops(&mut self) {
        let n = self.parents.len();
        let mut state = vec![0u32; n]; // 0 = unseen, k = seen in walk k, u32::MAX = finished
        let mut in_loop = vec![false; n];
        for start in 0..n {
            let walk = start as u32 + 1;
            let mut cur = Some(start);
            while let Some(c) = cur {
                if state[c] == walk {
                    // Back on this walk's own path: everything from c around to c is a cycle.
                    let mut k = c;
                    loop {
                        in_loop[k] = true;
                        k = self.parents[k].expect("on a cycle");
                        if k == c {
                            break;
                        }
                    }
                    break;
                }
                if state[c] != 0 {
                    break; // reached a node an earlier walk already settled
                }
                state[c] = walk;
                cur = self.parents[c];
            }
            let mut cur = Some(start);
            while let Some(c) = cur {
                if state[c] != walk {
                    break;
                }
                state[c] = u32::MAX;
                cur = self.parents[c];
            }
        }
        for (i, _) in in_loop.iter().enumerate().filter(|(_, l)| **l) {
            self.sink.error(
                "NODE_LOOP",
                format!("/nodes/{i}"),
                "Node is a part of a node loop.",
            );
        }
    }

    /// NODE_EMPTY: a node that does nothing (not a joint, no children, mesh, camera, extensions or extras).
    fn node_empty(&mut self, joints: &[bool]) {
        let root = self.root;
        for (i, nd, p) in items(root, Nodes) {
            if nd.as_object().is_none() || joints.get(i).copied().unwrap_or(false) {
                continue;
            }
            let empty_ext = nd
                .get("extensions")
                .and_then(Value::as_object)
                .is_none_or(<[_]>::is_empty);
            let resolves = |k: &str, c: Coll| {
                nd.get(k)
                    .and_then(Value::as_uint)
                    .is_some_and(|n| self.is_object(c, n))
            };
            // Like Khronos: a non-empty `children` array counts, even if no child resolves.
            let has_children = nd.get("children").and_then(Value::as_array).is_some_and(|c| !c.is_empty());
            let has_extras = !matches!(nd.get("extras"), None | Some(Value::Null));
            if !has_children
                && !resolves("mesh", Meshes)
                && !resolves("camera", Cameras)
                && !has_extras
                && empty_ext
            {
                self.sink.info("NODE_EMPTY", p, "Empty node encountered.");
            }
        }
    }

    /// True if every node in `nodes` has `anc` on its parent chain (or is `anc`). One walk
    /// down from `anc` instead of one walk up per node.
    fn all_under(&self, anc: usize, nodes: &[usize]) -> bool {
        let mut under = vec![false; self.parents.len()];
        let mut stack = vec![anc];
        while let Some(x) = stack.pop() {
            if !std::mem::replace(&mut under[x], true) {
                stack.extend(&self.parent_kids[x]);
            }
        }
        nodes.iter().all(|&j| under[j])
    }

    fn root_of(&self, n: usize) -> usize {
        self.node_roots[n]
    }

    /// The definition `compute_roots` must agree with: n steps up the parent links.
    #[cfg(test)]
    fn root_of_slow(&self, mut n: usize) -> usize {
        for _ in 0..self.parents.len() {
            match self.parents[n] {
                Some(p) => n = p,
                None => break,
            }
        }
        n
    }

    fn skins(&mut self) {
        let root = self.root;
        for (_, s, p) in items(root, Skins) {
            if !self.sink.props(
                s,
                &p,
                &["inverseBindMatrices", "skeleton", "joints", "name"],
            ) {
                continue;
            }
            self.sink.string(s, &p, "name", Optional);
            let joints = self.idx_array(s, &p, "joints", Nodes, Required);
            // A skeleton reference does not make its node "used" (Khronos agrees).
            let was_used = s
                .get("skeleton")
                .and_then(Value::as_uint)
                .and_then(|n| self.used[Nodes as usize].get(us(n)).copied());
            let skeleton = self.idx(s, &p, "skeleton", Nodes, Optional);
            if let (Some(sk), Some(false)) = (skeleton, was_used) {
                self.used[Nodes as usize][sk] = false;
            }
            if let Some(ai) = self.idx(s, &p, "inverseBindMatrices", Accessors, Optional)
                && let Some(a) = self.accessor(ai)
            {
                let ip = join(&p, "inverseBindMatrices");
                self.use_accessor(ai, AccUse::Ibm, &ip);
                if self.strided(ai) {
                    self.sink.error("SKIN_IBM_ACCESSOR_WITH_BYTESTRIDE", ip.clone(), "bufferView.byteStride must not be defined for buffer views used by inverse bind matrices accessors.");
                }
                if !(a.ty == "MAT4" && a.ct == FLOAT && !a.normalized) {
                    self.sink.error(
                        "SKIN_IBM_INVALID_FORMAT",
                        ip.clone(),
                        format!(
                            "Invalid IBM accessor format '{}'. Must be one of ('{{MAT4, FLOAT}}').",
                            describe(&a)
                        ),
                    );
                } else {
                    self.elem_checks.push(ElemCheck { acc: ai, kind: Check::Ibm, ptr: ip.clone() });
                }
                // Against the joints list as written, repeats and broken entries included.
                if let Some(listed) = s.get("joints").and_then(Value::as_array).filter(|j| !j.is_empty())
                    && a.k_count() < listed.len() as i64
                {
                    self.sink.error(
                        "INVALID_IBM_ACCESSOR_COUNT",
                        ip,
                        format!(
                            "IBM accessor must have at least {} elements. Found {}.",
                            listed.len(),
                            a.k_count()
                        ),
                    );
                }
            }
            let listed = s.get("joints").and_then(Value::as_array).is_some_and(|j| !j.is_empty());
            if listed && joints.is_empty() {
                // Every joint is unresolved, so there is no common root either.
                self.sink.error("SKIN_NO_COMMON_ROOT", join(&p, "joints"), "Joints do not have a common root.");
            } else if let Some(&first) = joints.first() {
                let r = self.root_of(first);
                if joints.iter().any(|&j| self.root_of(j) != r) {
                    self.sink.error(
                        "SKIN_NO_COMMON_ROOT",
                        join(&p, "joints"),
                        "Joints do not have a common root.",
                    );
                }
            }
            if let Some(sk) = skeleton
                && (joints.is_empty() || !self.all_under(sk, &joints))
            {
                self.sink.error(
                    "SKIN_SKELETON_INVALID",
                    join(&p, "skeleton"),
                    "Skeleton node is not a common root.",
                );
            }
        }
    }

    fn scenes(&mut self) {
        let root = self.root;
        for (_, s, p) in items(root, Scenes) {
            if !self.sink.props(s, &p, &["nodes", "name"]) {
                continue;
            }
            self.sink.string(s, &p, "name", Optional);
            let roots = self.idx_list(s, &p, "nodes", Nodes, Optional);
            for &(j, r) in &roots {
                if self.parents[r].is_some() {
                    self.sink.error(
                        "SCENE_NON_ROOT_NODE",
                        join_idx(&join(&p, "nodes"), j),
                        format!("Node {r} is not a root node."),
                    );
                }
            }
        }
        if self.idx(root, "", "scene", Scenes, Optional).is_some() {
            self.info.has_default_scene = true;
        }
    }

    // ---- animations ------------------------------------------------------------------------

    /// Animations, in Khronos's two steps. First every channel and sampler is read on its own
    /// (property names, types, enums). Then, only if both lists are usable, references are
    /// resolved and the cross-checks run: an animation with a broken `channels` or `samplers`
    /// list gets no further checks, and its accessors stay unused.
    fn animations(&mut self) {
        struct Channel<'v> {
            /// The `sampler` index as written, if it is a valid index value.
            sampler: Option<u64>,
            /// The target object, its `node` index as written and its `path` if it is a string.
            target: Option<(&'v Value<'v>, Option<u64>, Option<&'v str>)>,
        }
        struct Sampler<'v> {
            input: Option<u64>,
            output: Option<u64>,
            /// None when `interpolation` is given but is not a string.
            interpolation: Option<&'v str>,
        }
        let root = self.root;
        for (_, anim, p) in items(root, Animations) {
            if !self.sink.props(anim, &p, &["channels", "samplers", "name"]) {
                continue;
            }
            self.sink.string(anim, &p, "name", Optional);
            let paths: &[&str] = if self.loaded("KHR_animation_pointer") {
                &["translation", "rotation", "scale", "weights", "pointer"]
            } else {
                &["translation", "rotation", "scale", "weights"]
            };

            // ---- read ----
            let channel_values = self.object_list(anim, &p, "channels");
            let mut channels: Vec<Channel> = Vec::new();
            for (ci, ch) in channel_values.unwrap_or(&[]).iter().enumerate() {
                let cp = join_idx(&join(&p, "channels"), ci);
                let mut out = Channel { sampler: None, target: None };
                if self.sink.props(ch, &cp, &["sampler", "target"]) {
                    out.sampler = self.idx_value(ch, &cp, "sampler", Required);
                    if let Some(t) = self.sink.field(ch, &cp, "target", Required) {
                        let tp = join(&cp, "target");
                        if self.sink.props(t, &tp, &["node", "path"]) {
                            self.channel_pointer_read(t, &tp);
                            let node = self.idx_value(t, &tp, "node", Optional);
                            self.sink.str_in(t, &tp, "path", Required, paths);
                            // Khronos keeps a path it has just rejected, and so prints and
                            // compares it later: any string counts, valid or not.
                            let path = t.get("path").and_then(Value::as_str);
                            out.target = Some((t, node, path));
                        }
                    }
                }
                channels.push(out);
            }
            let sampler_values = self.object_list(anim, &p, "samplers");
            let mut samplers: Vec<Sampler> = Vec::new();
            for (si, s) in sampler_values.unwrap_or(&[]).iter().enumerate() {
                let sp = join_idx(&join(&p, "samplers"), si);
                let mut out = Sampler { input: None, output: None, interpolation: None };
                if self.sink.props(s, &sp, &["input", "interpolation", "output"]) {
                    out.input = self.idx_value(s, &sp, "input", Required);
                    self.sink.str_in(s, &sp, "interpolation", Optional, &["LINEAR", "STEP", "CUBICSPLINE"]);
                    // As with `path`: an unknown string is reported and kept.
                    out.interpolation = match s.get("interpolation") {
                        None => Some("LINEAR"),
                        Some(v) => v.as_str(),
                    };
                    out.output = self.idx_value(s, &sp, "output", Required);
                }
                samplers.push(out);
            }
            let usable = channel_values.is_some() && sampler_values.is_some();

            // ---- resolve the samplers ----
            // Per sampler: its input and output accessors, once resolved.
            let mut resolved: Vec<(Option<usize>, Option<usize>)> = vec![(None, None); samplers.len()];
            for (si, s) in samplers.iter().enumerate().filter(|_| usable) {
                let sp = join_idx(&join(&p, "samplers"), si);
                let cubic = s.interpolation == Some("CUBICSPLINE");
                if let Some(ii) = s.input.and_then(|n| self.check_idx(n, || join(&sp, "input"), Accessors)) {
                    resolved[si].0 = Some(ii);
                    self.sampler_accessor(ii, AccUse::AnimationInput, &join(&sp, "input"));
                    self.sampler_input(ii, &join(&sp, "input"), cubic);
                }
                if let Some(oi) = s.output.and_then(|n| self.check_idx(n, || join(&sp, "output"), Accessors)) {
                    resolved[si].1 = Some(oi);
                    self.sampler_accessor(oi, AccUse::AnimationOutput, &join(&sp, "output"));
                    // Khronos records the output's buffer view usage twice, so a clash with
                    // an earlier use is reported twice. Reproduced for identical reports.
                    if let Some(bv) = self.accessor(oi).and_then(|a| a.buffer_view) {
                        self.use_view_direct(bv, Usage::Other, &join(&sp, "output"));
                    }
                }
            }

            // ---- resolve the channels ----
            // Channels by target, for the duplicate check: (node as written, path) -> channels.
            let mut by_target: std::collections::HashMap<(u64, Option<&str>), Vec<usize>> = Default::default();
            for (ci, ch) in channels.iter().enumerate() {
                if let Some((_, Some(node), path)) = ch.target {
                    by_target.entry((node, path)).or_default().push(ci);
                }
            }
            let mut sampler_used = vec![false; samplers.len()];
            for (ci, ch) in channels.iter().enumerate() {
                let cp = join_idx(&join(&p, "channels"), ci);
                let tp = join(&cp, "target");
                let mut node = None;
                if usable && let Some((_, Some(n), path)) = ch.target {
                    node = self.check_idx(n, || join(&tp, "node"), Nodes);
                    if let Some(nd) = node {
                        match path {
                            Some("translation" | "rotation" | "scale") => {
                                if self.node_matrix[nd] {
                                    self.sink.error("ANIMATION_CHANNEL_TARGET_NODE_MATRIX", tp.clone(), "Animation channel cannot target TRS properties of a node with defined matrix.");
                                }
                                if self.node_skin(nd).is_some() {
                                    self.sink.warn("ANIMATION_CHANNEL_TARGET_NODE_SKIN", join(&tp, "path"), "Animated TRS properties will not affect a skinned mesh.");
                                }
                            }
                            Some("weights") if self.node_mesh[nd].and_then(|m| self.meshes.get(m)).and_then(|f| f.first_targets).is_none() => {
                                self.sink.error("ANIMATION_CHANNEL_TARGET_NODE_WEIGHTS_NO_MORPHS", tp.clone(), "Animation channel cannot target WEIGHTS when mesh does not have morph targets.");
                            }
                            _ => {}
                        }
                    }
                }
                if let Some((t, _, path)) = ch.target {
                    self.channel_pointer_link(t, &tp, node.is_some(), path);
                }
                let Some(sv) = ch.sampler.filter(|_| usable) else { continue };
                match usize::try_from(sv).ok().filter(|&s| s < samplers.len()) {
                    None => self.sink.error("UNRESOLVED_REFERENCE", join(&cp, "sampler"), format!("Unresolved reference: {sv}.")),
                    Some(si) => {
                        sampler_used[si] = true;
                        if let (Some((_, _, path)), (input, Some(output))) = (ch.target, resolved[si]) {
                            let morphs = node.map_or(0, |nd| self.node_morphs(nd));
                            self.anim_output(&join(&cp, "sampler"), input, output, samplers[si].interpolation, path, morphs);
                        }
                    }
                }
                // Every later channel with the same node and path, reported on this one.
                if let Some((_, Some(n), path)) = ch.target {
                    for &other in by_target.get(&(n, path)).into_iter().flatten().filter(|&&o| o > ci) {
                        // A thousand channels on one target would be a million issues: once
                        // the report can take no more and already fails, stop counting them.
                        if self.sink.room("ANIMATION_DUPLICATE_TARGETS") == 0 && self.sink.dropped_errors > 0 {
                            break;
                        }
                        self.sink.lazy(crate::report::Severity::Error, "ANIMATION_DUPLICATE_TARGETS", || {
                            (tp.clone(), format!("Animation channel has the same target as channel {other}."))
                        });
                    }
                }
            }
            if !usable {
                continue;
            }
            // Khronos quirk, reproduced for identical reports: a channel without a valid
            // `sampler` leaves its index on the pointer path, so unused samplers of this
            // animation are reported under `/channels/<i>/samplers/<j>`.
            let leaked: Vec<usize> = channels.iter().enumerate().filter(|(_, c)| c.sampler.is_none()).map(|(i, _)| i).collect();
            let samplers_ptr = match leaked.split_last() {
                None => join(&p, "samplers"),
                Some((_, kept)) => {
                    let mut base = join(&p, "channels");
                    for &c in kept {
                        base = join_idx(&base, c);
                    }
                    join(&base, "samplers")
                }
            };
            for (si, used) in sampler_used.iter().enumerate() {
                if !used {
                    self.sink.lazy(crate::report::Severity::Info, "UNUSED_OBJECT", || (join_idx(&samplers_ptr, si), "This object may be unused.".to_string()));
                }
            }
        }
    }

    /// A required, non-empty array whose elements are all objects (Khronos's `getMapList`).
    /// Each element that is not an object is reported at the array, and then there is no list.
    fn object_list<'v>(&mut self, o: &'v Value<'v>, ptr: &str, key: &str) -> Option<&'v [Value<'v>]> {
        let list = self.sink.array(o, ptr, key, Required)?;
        let mut ok = true;
        for v in list.iter().filter(|v| v.as_object().is_none()) {
            self.sink.error("ARRAY_TYPE_MISMATCH", join(ptr, key), format!("Type mismatch. Array element {} is not a 'object'.", dart_value(v)));
            ok = false;
        }
        ok.then_some(list)
    }

    /// Morph targets of the mesh a node instantiates (0 without a mesh).
    fn node_morphs(&self, node: usize) -> usize {
        self.node_mesh[node].and_then(|m| self.meshes.get(m)).and_then(|f| f.first_targets).unwrap_or(0)
    }

    /// What holds for both accessors of an animation sampler.
    fn sampler_accessor(&mut self, acc: usize, usage: AccUse, ptr: &str) {
        self.use_accessor(acc, usage, ptr);
        if self.strided(acc) {
            self.sink.error("ANIMATION_SAMPLER_ACCESSOR_WITH_BYTESTRIDE", ptr, "bufferView.byteStride must not be defined for buffer views used by animation sampler accessors.");
        }
    }

    /// The keyframe times of an animation sampler.
    fn sampler_input(&mut self, ii: usize, ip: &str, cubic: bool) {
        let Some(a) = self.accessor(ii) else { return };
        let format_ok = a.ty == "SCALAR" && a.ct == FLOAT && !a.normalized;
        if !format_ok {
            self.sink.error("ANIMATION_SAMPLER_INPUT_ACCESSOR_INVALID_FORMAT", ip, format!("Invalid Animation sampler input accessor format '{}'. Must be one of ('{{SCALAR, FLOAT}}').", describe(&a)));
        }
        // These two hold whatever the format.
        if a.min.is_none() || a.max.is_none() {
            self.sink.error("ANIMATION_SAMPLER_INPUT_ACCESSOR_WITHOUT_BOUNDS", ip, "accessor.min and accessor.max must be defined for animation input accessor.");
        }
        if cubic && a.k_count() < 2 {
            self.sink.error("ANIMATION_SAMPLER_INPUT_ACCESSOR_TOO_FEW_ELEMENTS", ip, format!("Animation sampler output accessor with 'CUBICSPLINE' interpolation must have at least 2 elements. Got {}.", a.k_count()));
        }
        if !format_ok {
            return;
        }
        // One issue per element, at the sampler's input, like the Khronos validator.
        // (element, time, previous time if the fault is "not increasing").
        let mut issues: Vec<(usize, f64, Option<f64>)> = Vec::new();
        if let Some(v) = self.view(ii) {
            let mut last = 0.0;
            for e in 0..v.count {
                let t = v.raw(e, 0);
                if t < 0.0 {
                    issues.push((e, t, None));
                } else {
                    if e != 0 && t <= last {
                        issues.push((e, t, Some(last)));
                    }
                    last = t;
                }
            }
        }
        for (e, t, last) in issues {
            match last {
                None => self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_ANIMATION_INPUT_NEGATIVE", || (ip.to_string(), format!("Animation input accessor element at index {e} is negative: {}.", vertex::dart(t)))),
                Some(last) => self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_ANIMATION_INPUT_NON_INCREASING", || (ip.to_string(), format!("Animation input accessor element at index {e} is less than or equal to previous: {} <= {}.", vertex::dart(t), vertex::dart(last)))),
            }
        }
    }

    /// A sampler's output accessor as one channel uses it. The three checks are independent:
    /// a wrong format does not hide a wrong count or a non-unit quaternion.
    fn anim_output(&mut self, channel_sampler: &str, input: Option<usize>, output: usize, interpolation: Option<&str>, path: Option<&str>, morphs: usize) {
        let Some(oa) = self.accessor(output) else { return };
        let cubic = interpolation == Some("CUBICSPLINE");
        if path == Some("rotation") && oa.layout.components == 4 {
            let bad: Vec<(usize, f64)> = self
                .view(output)
                .map(|v| {
                    v.elements()
                        .enumerate()
                        // With CUBICSPLINE only the middle of each (in-tangent, value, out-tangent) triple is a rotation.
                        .filter(|(e, _)| !cubic || e % 3 == 1)
                        .map(|(e, q)| (e, q[..4].iter().map(|x| x * x).sum::<f64>().sqrt()))
                        .filter(|(_, len)| (len - 1.0).abs() > 0.00769)
                        .collect()
                })
                .unwrap_or_default();
            for (e, len) in bad {
                self.sink.lazy(crate::report::Severity::Error, "ACCESSOR_ANIMATION_SAMPLER_OUTPUT_NON_NORMALIZED_QUATERNION", || {
                    (channel_sampler.to_string(), format!("Animation sampler output accessor element at indices {}..{} is not of unit length: {}.", e * 4, e * 4 + 3, vertex::dart(len)))
                });
            }
        }
        // Khronos's list per path; KHR_mesh_quantization does not extend it.
        let valid: Option<Formats> = match path {
            Some("translation" | "scale") => Some(&[("VEC3", F, false)]),
            Some("rotation") => Some(ROTATION_FORMATS),
            Some("weights") => Some(WEIGHTS_FORMATS),
            _ => None,
        };
        if let (Some(valid), Some(path)) = (valid, path)
            && !valid.contains(&(oa.ty, oa.ct, oa.normalized))
        {
            self.sink.error(
                "ANIMATION_SAMPLER_OUTPUT_ACCESSOR_INVALID_FORMAT",
                channel_sampler,
                format!("Invalid animation sampler output accessor format '{}' for path '{path}'. Must be one of {}.", describe(&oa), format_list(valid)),
            );
        }
        if let (Some(ia), Some(_)) = (input.and_then(|i| self.accessor(i)).filter(|ia| ia.count_known && oa.count_known), interpolation) {
            let per_key = match path {
                Some("weights") => morphs as u64,
                Some("translation" | "rotation" | "scale") => 1,
                _ => 0,
            } * if cubic { 3 } else { 1 };
            let expected = ia.count.saturating_mul(per_key);
            if expected != 0 && oa.count != expected {
                self.sink.error(
                    "ANIMATION_SAMPLER_OUTPUT_ACCESSOR_INVALID_COUNT",
                    channel_sampler,
                    format!("Animation sampler output accessor of count {expected} expected. Found {}.", oa.count),
                );
            }
        }
    }

    fn unused(&mut self) {
        for c in [
            Accessors,
            BufferViews,
            Buffers,
            Cameras,
            Images,
            Materials,
            Meshes,
            Samplers,
            Skins,
            Textures,
        ] {
            let elems = self.root.get(NAMES[c as usize]).and_then(Value::as_array).unwrap_or(&[]);
            for (i, used) in self.used[c as usize].iter().enumerate() {
                // An element that is not an object was never parsed, so Khronos skips it.
                if !used && elems.get(i).is_some_and(|e| e.as_object().is_some()) {
                    self.sink.info(
                        "UNUSED_OBJECT",
                        format!("/{}/{i}", NAMES[c as usize]),
                        "This object may be unused.",
                    );
                }
            }
        }
        // A node is used when something refers to it: a scene, a parent, a skin, an animation.
        let n = self.len[Nodes as usize];
        for i in 0..n {
            if !self.used[Nodes as usize][i] && self.parents[i].is_none() {
                self.sink.info(
                    "UNUSED_OBJECT",
                    format!("/nodes/{i}"),
                    "This object may be unused.",
                );
            }
        }
    }

    /// Mesh `weights` that every node using the mesh overrides with its own.
    /// A mesh with weights that every node using it overrides (or that no node shows at all).
    fn unused_mesh_weights(&mut self) {
        for m in 0..self.meshes.len() {
            let unused = self.meshes[m].has_weights && self.used[Meshes as usize].get(m).copied().unwrap_or(false) && !self.mesh_weights_used[m];
            if unused {
                self.sink.info("UNUSED_MESH_WEIGHTS", format!("/meshes/{m}/weights"), "The static morph target weights are always overridden.");
            }
        }
    }

    /// The issues, and the asset statistics unless validation stopped at the asset object.
    pub fn finish(self) -> (Sink, Option<Info>) {
        (self.sink, (!self.aborted).then_some(self.info))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `compute_roots` against the slow definition, on random parent links with trees, chains,
    /// loops and tails that lead into loops.
    #[test]
    fn roots_match_the_slow_walk() {
        let root = Value::Null;
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = |k: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % k as u64) as usize
        };
        for round in 0..2000 {
            let n = 1 + rnd(24);
            let mut ctx = Ctx::new(&root, Sink::new(10), false, None);
            ctx.parents = (0..n)
                .map(|_| match rnd(4) {
                    0 => None,
                    _ => Some(rnd(n)), // may point at itself or close a loop
                })
                .collect();
            let (fast, cyclic) = ctx.compute_roots();
            for (i, &r) in fast.iter().enumerate() {
                assert_eq!(r, ctx.root_of_slow(i), "round {round}, node {i}, parents {:?}", ctx.parents);
                // A node is cyclic exactly when the walk does not end at a parentless node.
                assert_eq!(cyclic[i], ctx.parents[r].is_some(), "round {round}, node {i}, parents {:?}", ctx.parents);
            }
        }
    }
}
