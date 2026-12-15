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

/// Collects issues. Its typed readers check a property and report what is wrong in one call,
/// so validation code reads as a list of rules.
pub struct Sink {
    pub issues: Vec<Issue>,
    pub max_issues: usize,
    pub truncated: bool,
}

impl Sink {
    pub fn new(max_issues: usize) -> Self {
        Sink {
            issues: Vec::new(),
            max_issues,
            truncated: false,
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
        if self.issues.len() >= self.max_issues {
            self.truncated = true;
            return;
        }
        self.issues.push(Issue {
            code,
            severity,
            pointer: pointer.into(),
            message: message.into(),
        });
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
                    "Type mismatch. Array element {} is not an 'object'.",
                    v.type_name()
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
                "Type mismatch: expected 'object'.",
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
        if v.is_none() && req == Required {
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
                v.type_name()
            ),
        );
    }

    pub fn uint(&mut self, o: &Value, ptr: &str, key: &str, req: Req) -> Option<u64> {
        let v = self.field(o, ptr, key, req)?;
        match v.as_uint() {
            Some(n) => Some(n),
            None => {
                match v {
                    Value::Number(n) if n.value.fract() == 0.0 => self.error(
                        "VALUE_NOT_IN_RANGE",
                        format!("{ptr}/{key}"),
                        format!("Value {} is out of range.", n.value),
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
            Some(x) => {
                self.error(
                    "VALUE_NOT_IN_RANGE",
                    format!("{ptr}/{key}"),
                    format!("Value {x} is out of range."),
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
                format!("Value {n} is out of range."),
            );
        }
        Some(n)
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
                Some(x) => {
                    self.error(
                        "VALUE_NOT_IN_RANGE",
                        format!("{ptr}/{key}/{i}"),
                        format!("Value {x} is out of range."),
                    );
                    finite = false;
                }
                None => {
                    self.error(
                        "ARRAY_TYPE_MISMATCH",
                        format!("{ptr}/{key}/{i}"),
                        "Type mismatch. Array element is not a 'number'.",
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
        let n = self.uint(o, ptr, key, req)?;
        if !list.contains(&n) {
            self.error(
                "VALUE_NOT_IN_LIST",
                format!("{ptr}/{key}"),
                format!("Invalid value {n}. Valid values are {list:?}."),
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
                format!("Invalid value '{s}'. Valid values are {list:?}."),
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
}

#[derive(Debug, Clone)]
pub struct Report {
    pub uri: String,
    pub mime_type: &'static str,
    pub issues: Vec<Issue>,
    pub truncated: bool,
    pub info: Info,
}

impl Report {
    pub fn count(&self, s: Severity) -> usize {
        self.issues.iter().filter(|i| i.severity == s).count()
    }

    /// Fails on errors; with `strict`, warnings fail too.
    pub fn passes(&self, strict: bool) -> bool {
        self.count(Severity::Error) == 0 && (!strict || self.count(Severity::Warning) == 0)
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
        let _ = write!(s, "],\"truncated\":{}}},", self.truncated);
        let f = &self.info;
        let opt = |o: &Option<String>| o.as_deref().map(q).unwrap_or_else(|| "null".into());
        let list =
            |v: &[String]| format!("[{}]", v.iter().map(|x| q(x)).collect::<Vec<_>>().join(","));
        let _ = write!(
            s,
            "\"info\":{{\"version\":{},\"generator\":{},\"extensionsUsed\":{},\"extensionsRequired\":{},\
             \"animationCount\":{},\"materialCount\":{},\"hasMorphTargets\":{},\"hasSkins\":{},\
             \"hasTextures\":{},\"hasDefaultScene\":{},\"drawCallCount\":{},\"totalVertexCount\":{},\
             \"totalTriangleCount\":{}}}}}",
            opt(&f.version),
            opt(&f.generator),
            list(&f.extensions_used),
            list(&f.extensions_required),
            f.animation_count,
            f.material_count,
            f.has_morph_targets,
            f.has_skins,
            f.has_textures,
            f.has_default_scene,
            f.draw_call_count,
            f.total_vertex_count,
            f.total_triangle_count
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
