//! nitpick: a zero-dependency glTF 2.0 validator.
//!
//! ```no_run
//! let bytes = std::fs::read("model.glb").unwrap();
//! let report = nitpick::validate(&bytes, "model.glb", &mut nitpick::NoResolver, &nitpick::Options::default());
//! println!("{}", report.to_text());
//! ```

pub mod codes;
mod data;
mod glb;
mod image;
pub mod json;
pub mod mcp;
pub mod report;
#[doc(hidden)]
pub mod fastalloc;
#[doc(hidden)]
pub mod mmap;
mod scan;
pub mod uri;
mod validate;

pub use report::{Issue, Report, Severity};
pub use validate::{NoResolver, Resolver};

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Options {
    /// Stop recording after this many issues (the Khronos validator also defaults to 100).
    pub max_issues: usize,
    /// Force GLB (`Some(true)`) or JSON (`Some(false)`) parsing. `None` sniffs the magic bytes.
    /// The CLI sets this from the file extension, as the Khronos validator does.
    pub glb: Option<bool>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            max_issues: 100,
            glb: None,
        }
    }
}

/// Validate a `.glb` or `.gltf` held in memory. `uri` is only used to label the report.
pub fn validate(bytes: &[u8], uri: &str, resolver: &mut dyn Resolver, opts: &Options) -> Report {
    let mut sink = report::Sink::new(opts.max_issues);
    let is_glb = opts.glb.unwrap_or_else(|| bytes.starts_with(b"glTF"));
    let mime_type = if is_glb {
        "model/gltf-binary"
    } else {
        "model/gltf+json"
    };
    let finish = |sink: report::Sink, info| Report {
        uri: uri.to_string(),
        mime_type,
        issues: sink.issues,
        truncated: sink.truncated,
        info,
    };

    let (json_bytes, bin) = if is_glb {
        match glb::parse(bytes, &mut sink) {
            Some(g) => (g.json, g.bin),
            None => return finish(sink, Default::default()),
        }
    } else {
        (bytes, None)
    };
    if json_bytes.starts_with(b"\xEF\xBB\xBF") {
        sink.error(
            "INVALID_JSON",
            "",
            "Invalid JSON data: a byte order mark is not allowed.",
        );
        return finish(sink, Default::default());
    }
    let text = match std::str::from_utf8(json_bytes) {
        Ok(t) => t,
        Err(e) => {
            sink.error(
                "INVALID_JSON",
                "",
                format!(
                    "Invalid JSON data: invalid UTF-8 at byte {}.",
                    e.valid_up_to()
                ),
            );
            return finish(sink, Default::default());
        }
    };
    let arena = json::Arena::default();
    let root = match json::parse(text, &arena) {
        Ok(v) => v,
        Err(e) => {
            sink.error(
                "INVALID_JSON",
                "",
                format!("Invalid JSON data: {} at byte {}.", e.message, e.offset),
            );
            return finish(sink, Default::default());
        }
    };
    let mut ctx = validate::Ctx::new(&root, sink, is_glb, bin);
    ctx.run(resolver);
    let (sink, info) = ctx.finish();
    finish(sink, info)
}

/// Loads external files relative to the asset's folder, optionally refusing anything outside `root`.
pub struct FsResolver {
    pub base: PathBuf,
    pub root: Option<PathBuf>,
}

impl FsResolver {
    pub fn for_file(file: &Path, root: Option<PathBuf>) -> Self {
        let base = file.parent().map(Path::to_path_buf).unwrap_or_default();
        FsResolver { base, root }
    }
}

impl Resolver for FsResolver {
    fn load(&mut self, uri: &str) -> Option<Result<Vec<u8>, String>> {
        let path = self.base.join(uri);
        if let Some(root) = &self.root {
            match path.canonicalize() {
                Ok(p) if p.starts_with(root) => {}
                Ok(_) => return Some(Err(format!("'{uri}' is outside the allowed root folder."))),
                Err(e) => return Some(Err(format!("Cannot read '{uri}': {e}."))),
            }
        }
        Some(std::fs::read(&path).map_err(|e| format!("Cannot read '{uri}': {e}.")))
    }
}

/// Validate a file on disk, resolving external buffers and images next to it.
pub fn validate_path(path: &Path, root: Option<PathBuf>, opts: &Options) -> Result<Report, String> {
    if let Some(r) = &root {
        let p = path
            .canonicalize()
            .map_err(|e| format!("Cannot read '{}': {e}.", path.display()))?;
        if !p.starts_with(r) {
            return Err(format!(
                "'{}' is outside the allowed root folder.",
                path.display()
            ));
        }
    }
    let bytes = mmap::open(path).map_err(|e| format!("Cannot read '{}': {e}.", path.display()))?;
    let mut resolver = FsResolver::for_file(path, root);
    let mut opts = opts.clone();
    if opts.glb.is_none() {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        opts.glb = match ext.as_deref() {
            Some("glb") => Some(true),
            Some("gltf") => Some(false),
            _ => None,
        };
    }
    Ok(validate(
        &bytes,
        &path.display().to_string(),
        &mut resolver,
        &opts,
    ))
}

/// Plain C ABI for WebAssembly hosts, without wasm-bindgen:
/// `nitpick_alloc(n)` -> write the file there -> `nitpick_validate(ptr, n)` returns the report
/// length -> read it from `nitpick_report_ptr()`.
#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::cell::RefCell;

    thread_local! {
        static REPORT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn nitpick_alloc(len: usize) -> *mut u8 {
        let mut v = Vec::<u8>::with_capacity(len);
        let p = v.as_mut_ptr();
        std::mem::forget(v);
        p
    }

    /// # Safety
    /// `ptr`/`len` must come from `nitpick_alloc`.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nitpick_free(ptr: *mut u8, len: usize) {
        drop(unsafe { Vec::from_raw_parts(ptr, 0, len) });
    }

    /// Validates `len` bytes at `ptr`. `glb` says how to read them, as a file extension
    /// would: 1 = GLB, 0 = glTF JSON, anything else = decide from the first bytes.
    ///
    /// # Safety
    /// `ptr` must point to `len` initialised bytes.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nitpick_validate(ptr: *const u8, len: usize, glb: i32) -> usize {
        let data = unsafe { std::slice::from_raw_parts(ptr, len) };
        let opts = crate::Options {
            glb: match glb {
                1 => Some(true),
                0 => Some(false),
                _ => None,
            },
            ..Default::default()
        };
        let report = crate::validate(data, "input", &mut crate::NoResolver, &opts);
        REPORT.with(|r| {
            *r.borrow_mut() = report.to_json().into_bytes();
            r.borrow().len()
        })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn nitpick_report_ptr() -> *const u8 {
        REPORT.with(|r| r.borrow().as_ptr())
    }
}

