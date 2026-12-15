//! Issues, the issue sink with typed property readers, and report output (text and JSON).

use crate::json::Value;
use std::fmt::Write as _;

/// Same four levels and numeric values as the Khronos validator report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error = 0,
    Warning = 1,
    Info = 2,
    Hint = 3,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "ERROR",
            Severity::Warning => "WARN",
            Severity::Info => "INFO",
            Severity::Hint => "HINT",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub code: &'static str,
    pub severity: Severity,
    /// JSON Pointer into the glTF document (e.g. `/accessors/3/count`), or a byte offset for GLB errors.
    pub pointer: String,
    pub message: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Req {
    Required,
    Optional,
}
pub use Req::{Optional, Required};

/// A list of allowed values as Khronos prints it: `('a', 'b')` or `(1, 2)`.
pub fn one_of<T: std::fmt::Display>(list: &[T], quoted: bool) -> String {
    let q = if quoted { "'" } else { "" };
    let items: Vec<String> = list.iter().map(|v| format!("{q}{v}{q}")).collect();
    format!("({})", dart_short_list(items).join(", "))
}

const PHASES: usize = 4;

/// The Khronos validator works in phases, and its report lists issues in that order: first
/// everything found in the JSON, then loading buffers and images, then the accessor data,
/// then checks that need loaded images. nitpick finds these interleaved, so each issue is
/// filed under its phase by code and the report is ordered at the end.
fn phase_of(code: &str) -> u8 {
    match code {
        "IO_ERROR" | "BUFFER_BYTE_LENGTH_MISMATCH" | "BUFFER_GLB_CHUNK_TOO_BIG" | "BUFFER_MISSING_GLB_DATA" | "IMAGE_DATA_INVALID"
        | "IMAGE_MIME_TYPE_INVALID" | "IMAGE_UNEXPECTED_EOS" | "IMAGE_UNRECOGNIZED_FORMAT" | "IMAGE_NON_ENABLED_MIME_TYPE"
        | "IMAGE_NPOT_DIMENSIONS" | "IMAGE_FEATURES_UNSUPPORTED" => 1,
        "ACCESSOR_MIN_MISMATCH" | "ACCESSOR_MAX_MISMATCH" | "ACCESSOR_ELEMENT_OUT_OF_MIN_BOUND" | "ACCESSOR_ELEMENT_OUT_OF_MAX_BOUND"
        | "ACCESSOR_VECTOR3_NON_UNIT" | "ACCESSOR_INVALID_SIGN" | "ACCESSOR_ANIMATION_SAMPLER_OUTPUT_NON_NORMALIZED_QUATERNION"
        | "ACCESSOR_NON_CLAMPED" | "ACCESSOR_INVALID_FLOAT" | "ACCESSOR_INDEX_OOB" | "ACCESSOR_INDEX_TRIANGLE_DEGENERATE"
        | "ACCESSOR_INDEX_PRIMITIVE_RESTART" | "ACCESSOR_ANIMATION_INPUT_NEGATIVE" | "ACCESSOR_ANIMATION_INPUT_NON_INCREASING"
        | "ACCESSOR_SPARSE_INDICES_NON_INCREASING" | "ACCESSOR_SPARSE_INDEX_OOB" | "ACCESSOR_INVALID_IBM" | "ACCESSOR_JOINTS_INDEX_OOB"
        | "ACCESSOR_JOINTS_INDEX_DUPLICATE" | "ACCESSOR_WEIGHTS_NEGATIVE" | "ACCESSOR_WEIGHTS_NON_NORMALIZED"
        | "ACCESSOR_JOINTS_USED_ZERO_WEIGHT" => 2,
        "TEXTURE_INVALID_IMAGE_MIME_TYPE" => 3,
        _ => 0,
    }
}

/// Dart prints a long iterable shortened: the first elements (at least three, until about 80
/// characters), then `...`, then the last two. Khronos's messages inherit that, so a list of
/// ten accessor formats reads `('a', 'b', 'c', ..., 'i', 'j')`. This follows
/// `_iterablePartsToStrings` in the Dart core library.
fn dart_short_list(all: Vec<String>) -> Vec<String> {
    const LIMIT: usize = 80;
    const HEAD: usize = 3;
    const TAIL: usize = 2;
    let cost = |s: &String| s.chars().count() + 2;
    let mut parts: Vec<String> = Vec::new();
    let mut length = 0;
    let mut it = all.iter();
    while length < LIMIT || parts.len() < HEAD {
        match it.next() {
            None => return parts,
            Some(s) => {
                length += cost(s);
                parts.push(s.clone());
            }
        }
    }
    let rest: Vec<&String> = it.collect();
    let count = parts.len() + rest.len();
    let (penultimate, ultimate) = match rest.len() {
        0 => {
            if count <= HEAD + TAIL {
                return parts;
            }
            let u = parts.pop().unwrap_or_default();
            (parts.pop().unwrap_or_default(), u)
        }
        1 => {
            if count <= HEAD + 1 {
                parts.push(rest[0].clone());
                return parts;
            }
            length += cost(rest[0]);
            (parts.pop().unwrap_or_default(), rest[0].clone())
        }
        n => {
            length += cost(rest[n - 2]) + cost(rest[n - 1]);
            (rest[n - 2].clone(), rest[n - 1].clone())
        }
    };
    let mut elided = count > parts.len() + TAIL;
    if elided {
        length += 5;
    }
    while length > LIMIT && parts.len() > HEAD {
        length -= parts.pop().map_or(0, |s| cost(&s));
        if !elided {
            elided = true;
            length += 5;
        }
    }
    if elided {
        parts.push("...".to_string());
    }
    parts.push(penultimate);
    parts.push(ultimate);
    parts
}

/// Collects issues. Its typed readers check a property and report what is wrong in one call,
/// so validation code reads as a list of rules.
pub struct Sink {
    pub issues: Vec<Issue>,
    /// The phase of each issue in `issues` (see `phase_of`).
    phases: Vec<u8>,
    /// Issues kept so far per phase. Each phase may keep up to `max_issues`: the report is
    /// cut to the limit only after the phases are put in order (`finalize`).
    kept: [usize; PHASES],
    pub max_issues: usize,
    pub truncated: bool,
    /// Errors and warnings that arrived after the limit. They are not listed, but the
    /// verdict must still count them: a file is not valid because its error was issue 101.
    pub dropped_errors: usize,
    pub dropped_warnings: usize,
}

impl Sink {
    pub fn new(max_issues: usize) -> Self {
        Sink {
            issues: Vec::new(),
            phases: Vec::new(),
            kept: [0; PHASES],
            max_issues,
            truncated: false,
            dropped_errors: 0,
            dropped_warnings: 0,
        }
    }

    pub fn push(
        &mut self,
        severity: Severity,
        code: &'static str,
        pointer: impl Into<String>,
        message: impl Into<String>,
    ) {
        let severity = crate::codes::official_severity(code).unwrap_or(severity);
        let phase = phase_of(code);
        if self.kept[phase as usize] >= self.max_issues {
            self.drop_one(severity);
            return;
        }
        self.kept[phase as usize] += 1;
        self.phases.push(phase);
        self.issues.push(Issue {
            code,
            severity,
            pointer: pointer.into(),
            message: message.into(),
        });
    }

    /// How many more issues of `code`'s phase can still be kept.
    pub fn room(&self, code: &str) -> usize {
        self.max_issues.saturating_sub(self.kept[phase_of(code) as usize])
    }

    /// Puts the issues in phase order (keeping the order found within a phase) and applies
    /// the limit to the whole list. Call once, when validation is over.
    pub fn finalize(&mut self) {
        if self.phases.windows(2).any(|w| w[0] > w[1]) {
            let mut order: Vec<usize> = (0..self.issues.len()).collect();
            order.sort_by_key(|&i| self.phases[i]); // stable
            let mut old: Vec<Option<Issue>> = std::mem::take(&mut self.issues).into_iter().map(Some).collect();
            self.issues = order.iter().map(|&i| old[i].take().expect("each index once")).collect();
            self.phases.sort();
        }
        if self.issues.len() > self.max_issues {
            for cut in self.issues.split_off(self.max_issues) {
                self.drop_one(cut.severity);
            }
            self.phases.truncate(self.max_issues);
        }
    }

    fn drop_one(&mut self, severity: Severity) {
        self.truncated = true;
        match severity {
            Severity::Error => self.dropped_errors += 1,
            Severity::Warning => self.dropped_warnings += 1,
            _ => {}
        }
    }

    /// Like `push`, but the pointer and message are built only if the issue will be recorded.
    /// For checks that can fire once per vertex or index: a mesh with two million bad normals
    /// must not format two million messages to keep a hundred.
    pub fn lazy(&mut self, severity: Severity, code: &'static str, build: impl FnOnce() -> (String, String)) {
        if self.kept[phase_of(code) as usize] >= self.max_issues {
            self.drop_one(crate::codes::official_severity(code).unwrap_or(severity));
        } else {
            let (pointer, message) = build();
            self.push(severity, code, pointer, message);
        }
    }
    pub fn error(
        &mut self,
        code: &'static str,
        pointer: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.push(Severity::Error, code, pointer, message)
    }
    pub fn warn(
        &mut self,
        code: &'static str,
        pointer: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.push(Severity::Warning, code, pointer, message)
    }
    pub fn hint(
        &mut self,
        code: &'static str,
        pointer: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.push(Severity::Hint, code, pointer, message)
    }

    pub fn info(
        &mut self,
        code: &'static str,
        pointer: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.push(Severity::Info, code, pointer, message)
    }

    // ---- typed property readers -------------------------------------------------------------

    /// Checks that `v` is an object and that it only has the listed keys (plus `extensions`/`extras`).
    pub fn props(&mut self, v: &Value, ptr: &str, allowed: &[&str]) -> bool {
        let Some(members) = v.as_object() else {
            self.error(
                "TYPE_MISMATCH",
                ptr,
                format!(
                    "Type mismatch. Property value {} is not a 'object'.",
                    crate::validate::dart_value(v)
                ),
            );
            return false;
        };
        for (k, _) in members {
            use crate::json::key_eq;
            if !key_eq(k, "extensions") && !key_eq(k, "extras") && !allowed.iter().any(|x| key_eq(k, x)) {
                self.warn(
                    "UNEXPECTED_PROPERTY",
                    format!("{ptr}/{}", esc(k)),
                    "Unexpected property.",
                );
            }
        }
        if let Some(extras) = v.get("extras")
            && !matches!(extras, Value::Object(_) | Value::Null)
        {
            self.info(
                "NON_OBJECT_EXTRAS",
                format!("{ptr}/extras"),
                "Prefer JSON Objects for extras.",
            );
        }
        if let Some(ext) = v.get("extensions")
            && ext.as_object().is_none()
        {
            self.error(
                "TYPE_MISMATCH",
                format!("{ptr}/extensions"),
                format!("Type mismatch. Property value {} is not a 'object'.", crate::validate::dart_value(ext)),
            );
        }
        true
    }

    pub fn field<'v, 'a>(
        &mut self,
        o: &'v Value<'a>,
        ptr: &str,
        key: &str,
        req: Req,
    ) -> Option<&'v Value<'a>> {
        let v = o.get(key);
        // To Khronos a JSON null is both a value of the wrong type (reported by the typed
        // reader) and, for a required property, a missing one.
        if matches!(v, None | Some(Value::Null)) && req == Required {
            self.error(
                "UNDEFINED_PROPERTY",
                if ptr.is_empty() { "/" } else { ptr },
                format!("Property '{key}' must be defined."),
            );
        }
        v
    }

    fn mismatch(&mut self, ptr: &str, key: &str, v: &Value, want: &str) {
        self.error(
            "TYPE_MISMATCH",
            format!("{ptr}/{key}"),
            format!(
                "Type mismatch. Property value {} is not a '{want}'.",
                crate::validate::dart_value(v)
            ),
        );
    }

    pub fn uint(&mut self, o: &Value, ptr: &str, key: &str, req: Req) -> Option<u64> {
        let v = self.field(o, ptr, key, req)?;
        match v.as_uint() {
            Some(n) => Some(n),
            None => {
                match v {
                    // A whole number is an integer to Khronos however it is written (`-1.0`,
                    // `1e21`), and is printed as one (64-bit, saturating).
                    Value::Number(n) if n.value.fract() == 0.0 => self.error(
                        "VALUE_NOT_IN_RANGE",
                        format!("{ptr}/{key}"),
                        format!("Value {} is out of range.", n.value as i64),
                    ),
                    _ => self.mismatch(ptr, key, v, "integer"),
                }
                None
            }
        }
    }

    /// Unsigned integer with a lower bound (e.g. `count >= 1`).
    pub fn uint_min(&mut self, o: &Value, ptr: &str, key: &str, req: Req, min: u64) -> Option<u64> {
        let n = self.uint(o, ptr, key, req)?;
        if n < min {
            self.error(
                "VALUE_NOT_IN_RANGE",
                format!("{ptr}/{key}"),
                format!("Value {n} is out of range."),
            );
            return None;
        }
        Some(n)
    }

    pub fn num(&mut self, o: &Value, ptr: &str, key: &str, req: Req) -> Option<f64> {
        let v = self.field(o, ptr, key, req)?;
        match v.as_f64() {
            Some(x) if x.is_finite() => Some(x),
            Some(_) => {
                self.error(
                    "VALUE_NOT_IN_RANGE",
                    format!("{ptr}/{key}"),
                    format!("Value {} is out of range.", crate::validate::dart_value(v)),
                );
                None
            }
            None => {
                self.mismatch(ptr, key, v, "number");
                None
            }
        }
    }

    /// Number in `[lo, hi]`.
    pub fn num_range(&mut self, o: &Value, ptr: &str, key: &str, lo: f64, hi: f64) -> Option<f64> {
        let n = self.num(o, ptr, key, Optional)?;
        if n < lo || n > hi {
            self.error(
                "VALUE_NOT_IN_RANGE",
                format!("{ptr}/{key}"),
                format!("Value {} is out of range.", o.get(key).map(crate::validate::dart_value).unwrap_or_default()),
            );
        }
        Some(n)
    }

    /// A finite number that is at least `min` (or strictly greater, with `exclusive`), like
    /// Khronos's `getFloat(min:)` / `getFloat(exclMin:)`. Anything else is reported and gives
    /// None, so later comparisons skip it as they skip Khronos's NaN.
    pub fn num_from(&mut self, o: &Value, ptr: &str, key: &str, req: Req, min: f64, exclusive: bool) -> Option<f64> {
        let x = self.num(o, ptr, key, req)?;
        if x < min || (exclusive && x == min) {
            let shown = o.get(key).map(crate::validate::dart_value).unwrap_or_default();
            self.error("VALUE_NOT_IN_RANGE", format!("{ptr}/{key}"), format!("Value {shown} is out of range."));
            return None;
        }
        Some(x)
    }

    pub fn string<'v>(&mut self, o: &'v Value, ptr: &str, key: &str, req: Req) -> Option<&'v str> {
        let v = self.field(o, ptr, key, req)?;
        v.as_str().or_else(|| {
            self.mismatch(ptr, key, v, "string");
            None
        })
    }

    pub fn boolean(&mut self, o: &Value, ptr: &str, key: &str) -> Option<bool> {
        let v = self.field(o, ptr, key, Optional)?;
        v.as_bool().or_else(|| {
            self.mismatch(ptr, key, v, "boolean");
            None
        })
    }

    pub fn array<'v, 'a>(
        &mut self,
        o: &'v Value<'a>,
        ptr: &str,
        key: &str,
        req: Req,
    ) -> Option<&'v [Value<'a>]> {
        let v = self.field(o, ptr, key, req)?;
        match v.as_array() {
            Some([]) => {
                self.error(
                    "EMPTY_ENTITY",
                    format!("{ptr}/{key}"),
                    "Entity cannot be empty.",
                );
                None
            }
            Some(items) => Some(items),
            None => {
                self.mismatch(ptr, key, v, "array");
                None
            }
        }
    }

    /// Array of numbers, optionally of an exact length.
    pub fn num_array(
        &mut self,
        o: &Value,
        ptr: &str,
        key: &str,
        req: Req,
        len: Option<usize>,
    ) -> Option<Vec<f64>> {
        let items = self.array(o, ptr, key, req)?;
        if let Some(n) = len
            && items.len() != n
        {
            self.error(
                "ARRAY_LENGTH_NOT_IN_LIST",
                format!("{ptr}/{key}"),
                format!(
                    "Invalid array length {}. Valid lengths are: ({n}).",
                    items.len()
                ),
            );
            return None;
        }
        let mut out = Vec::with_capacity(items.len());
        let mut finite = true;
        for (i, it) in items.iter().enumerate() {
            match it.as_f64() {
                Some(x) if x.is_finite() => out.push(x),
                Some(_) => {
                    self.error(
                        "VALUE_NOT_IN_RANGE",
                        format!("{ptr}/{key}/{i}"),
                        format!("Value {} is out of range.", crate::validate::dart_value(it)),
                    );
                    finite = false;
                }
                None => {
                    self.error(
                        "ARRAY_TYPE_MISMATCH",
                        format!("{ptr}/{key}"), // at the array, as in Khronos
                        format!("Type mismatch. Array element {} is not a 'number'.", crate::validate::dart_value(it)),
                    );
                    return None;
                }
            }
        }
        finite.then_some(out)
    }

    pub fn uint_in(
        &mut self,
        o: &Value,
        ptr: &str,
        key: &str,
        req: Req,
        list: &[u64],
    ) -> Option<u64> {
        // With a list of allowed values, any whole number outside it is "not in the list",
        // negative ones included.
        if let Some(Value::Number(x)) = o.get(key)
            && x.value.fract() == 0.0
            && (x.value < 0.0 || x.value > 9_007_199_254_740_992.0)
        {
            self.error(
                "VALUE_NOT_IN_LIST",
                format!("{ptr}/{key}"),
                format!("Invalid value {}. Valid values are {}.", x.value as i64, one_of(list, false)),
            );
            return None;
        }
        let n = self.uint(o, ptr, key, req)?;
        if !list.contains(&n) {
            self.error(
                "VALUE_NOT_IN_LIST",
                format!("{ptr}/{key}"),
                format!("Invalid value {n}. Valid values are {}.", one_of(list, false)),
            );
            return None;
        }
        Some(n)
    }

    pub fn str_in<'v>(
        &mut self,
        o: &'v Value,
        ptr: &str,
        key: &str,
        req: Req,
        list: &[&str],
    ) -> Option<&'v str> {
        let s = self.string(o, ptr, key, req)?;
        if !list.contains(&s) {
            self.error(
                "VALUE_NOT_IN_LIST",
                format!("{ptr}/{key}"),
                format!("Invalid value '{s}'. Valid values are {}.", one_of(list, true)),
            );
            return None;
        }
        Some(s)
    }
}

/// Facts about the asset, mirroring the `info` block of the Khronos report.
#[derive(Debug, Default, Clone)]
pub struct Info {
    pub version: Option<String>,
    pub min_version: Option<String>,
    /// Every buffer and image object, in that order.
    pub resources: Vec<Resource>,
    pub generator: Option<String>,
    pub extensions_used: Vec<String>,
    pub extensions_required: Vec<String>,
    pub animation_count: usize,
    pub material_count: usize,
    pub has_morph_targets: bool,
    pub has_skins: bool,
    pub has_textures: bool,
    pub has_default_scene: bool,
    pub draw_call_count: usize,
    pub total_vertex_count: u64,
    pub total_triangle_count: u64,
    /// Largest number of TEXCOORD sets, joint influences (4 per JOINTS set) and attributes
    /// on any one primitive.
    pub max_uvs: usize,
    pub max_influences: usize,
    pub max_attributes: usize,
}

/// One buffer or image of the asset, as listed under `info.resources` in the report.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resource {
    pub pointer: String,
    pub mime_type: Option<&'static str>,
    /// `data-uri`, `buffer-view`, `glb` or `external`.
    pub storage: Option<&'static str>,
    pub uri: Option<String>,
    /// Bytes actually loaded (buffers only).
    pub byte_length: Option<u64>,
    pub image: Option<ImageFacts>,
}

/// What an image header says: size, pixel layout, colour information, bits per channel.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageFacts {
    pub width: u32,
    pub height: u32,
    pub format: Option<&'static str>,
    pub primaries: Option<&'static str>,
    pub transfer: Option<&'static str>,
    pub bits: u8,
}

impl Resource {
    fn to_json(&self) -> String {
        let mut s = format!("{{\"pointer\":{}", q(&self.pointer));
        let mut text = |key: &str, v: Option<&str>| {
            if let Some(v) = v {
                let _ = write!(s, ",\"{key}\":{}", q(v));
            }
        };
        text("mimeType", self.mime_type);
        text("storage", self.storage);
        text("uri", self.uri.as_deref());
        if let Some(n) = self.byte_length {
            let _ = write!(s, ",\"byteLength\":{n}");
        }
        if let Some(i) = &self.image {
            let _ = write!(s, ",\"image\":{{\"width\":{},\"height\":{}", i.width, i.height);
            for (key, v) in [("format", i.format), ("primaries", i.primaries), ("transfer", i.transfer)] {
                if let Some(v) = v {
                    let _ = write!(s, ",\"{key}\":{}", q(v));
                }
            }
            if i.bits > 0 {
                let _ = write!(s, ",\"bits\":{}", i.bits);
            }
            s.push('}');
        }
        s.push('}');
        s
    }
}

#[derive(Debug, Clone)]
pub struct Report {
    pub uri: String,
    pub mime_type: &'static str,
    pub issues: Vec<Issue>,
    pub truncated: bool,
    /// Errors and warnings found after the issue limit: not listed, but counted by `passes`.
    pub dropped_errors: usize,
    pub dropped_warnings: usize,
    /// Asset statistics. `None` when validation stopped before reading the asset (broken
    /// container or JSON, or an asset version other than 2.x), as in the Khronos report.
    pub info: Option<Info>,
}

impl Report {
    pub fn count(&self, s: Severity) -> usize {
        self.issues.iter().filter(|i| i.severity == s).count()
    }

    /// Fails on errors; with `strict`, warnings fail too. Issues cut off by the limit count.
    pub fn passes(&self, strict: bool) -> bool {
        self.count(Severity::Error) + self.dropped_errors == 0
            && (!strict || self.count(Severity::Warning) + self.dropped_warnings == 0)
    }

    pub fn to_text(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "{}", self.uri);
        for i in &self.issues {
            let _ = writeln!(
                s,
                "  {:<5} {:<45} {}  {}",
                i.severity.label(),
                i.code,
                i.pointer,
                i.message
            );
        }
        if self.truncated {
            let _ = writeln!(s, "  ... more issues not shown (limit reached)");
        }
        let _ = writeln!(
            s,
            "{} errors, {} warnings, {} infos, {} hints",
            self.count(Severity::Error),
            self.count(Severity::Warning),
            self.count(Severity::Info),
            self.count(Severity::Hint)
        );
        s
    }

    /// Same field names as the Khronos glTF-Validator JSON report, so the two can be diffed.
    pub fn to_json(&self) -> String {
        let mut s = String::from("{");
        let _ = write!(
            s,
            "\"uri\":{},\"mimeType\":{},",
            q(&self.uri),
            q(self.mime_type)
        );
        let _ = write!(
            s,
            "\"validatorVersion\":{},",
            q(concat!("nitpick ", env!("CARGO_PKG_VERSION")))
        );
        let _ = write!(
            s,
            "\"issues\":{{\"numErrors\":{},\"numWarnings\":{},\"numInfos\":{},\"numHints\":{},\"messages\":[",
            self.count(Severity::Error),
            self.count(Severity::Warning),
            self.count(Severity::Info),
            self.count(Severity::Hint)
        );
        for (n, i) in self.issues.iter().enumerate() {
            if n > 0 {
                s.push(',');
            }
            let _ = write!(
                s,
                "{{\"code\":{},\"message\":{},\"severity\":{},\"pointer\":{}}}",
                q(i.code),
                q(&i.message),
                i.severity as u8,
                q(&i.pointer)
            );
        }
        let _ = write!(s, "],\"truncated\":{}}}", self.truncated);
        let Some(f) = &self.info else {
            s.push('}');
            return s;
        };
        let opt = |o: &Option<String>| o.as_deref().map(q).unwrap_or_else(|| "null".into());
        // Like Khronos, the report leaves out a generator or extension list the file lacks.
        let list = |key: &str, v: &[String]| match v {
            [] => String::new(),
            _ => format!("\"{key}\":[{}],", v.iter().map(|x| q(x)).collect::<Vec<_>>().join(",")),
        };
        let _ = write!(
            s,
            ",\"info\":{{\"version\":{},{}{}{}{}{}\
             \"animationCount\":{},\"materialCount\":{},\"hasMorphTargets\":{},\"hasSkins\":{},\
             \"hasTextures\":{},\"hasDefaultScene\":{},\"drawCallCount\":{},\"totalVertexCount\":{},\
             \"totalTriangleCount\":{},\"maxUVs\":{},\"maxInfluences\":{},\"maxAttributes\":{}}}}}",
            opt(&f.version),
            f.min_version.as_deref().map(|m| format!("\"minVersion\":{},", q(m))).unwrap_or_default(),
            f.generator.as_deref().map(|g| format!("\"generator\":{},", q(g))).unwrap_or_default(),
            list("extensionsUsed", &f.extensions_used),
            list("extensionsRequired", &f.extensions_required),
            match f.resources.as_slice() {
                [] => String::new(),
                all => format!("\"resources\":[{}],", all.iter().map(Resource::to_json).collect::<Vec<_>>().join(",")),
            },
            f.animation_count,
            f.material_count,
            f.has_morph_targets,
            f.has_skins,
            f.has_textures,
            f.has_default_scene,
            f.draw_call_count,
            f.total_vertex_count,
            f.total_triangle_count,
            f.max_uvs,
            f.max_influences,
            f.max_attributes
        );
        s
    }
}

/// Escapes a key for use in a JSON Pointer (RFC 6901): `~` -> `~0`, `/` -> `~1`.
pub fn esc(key: &str) -> std::borrow::Cow<'_, str> {
    if key.contains(['~', '/']) {
        key.replace('~', "~0").replace('/', "~1").into()
    } else {
        key.into()
    }
}

/// JSON string literal with escaping.
pub fn q(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
