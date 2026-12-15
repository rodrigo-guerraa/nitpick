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
    /// Later errors and warnings are still counted for `Report::passes`.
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
    let finish = |mut sink: report::Sink, info| {
        sink.finalize();
        Report {
        uri: uri.to_string(),
        mime_type,
        issues: sink.issues,
        truncated: sink.truncated,
        dropped_errors: sink.dropped_errors,
        dropped_warnings: sink.dropped_warnings,
        info,
        }
    };

    let (json_bytes, bin) = if is_glb {
        match glb::parse(bytes, &mut sink) {
            Some(g) => (g.json, g.bin),
            None => return finish(sink, None),
        }
    } else {
        (bytes, None)
    };
    // A byte order mark is an error, but like Khronos (whose UTF-8 decoder skips it) nitpick
    // goes on to validate what follows.
    let json_bytes = match json_bytes.strip_prefix(b"\xEF\xBB\xBF") {
        Some(rest) => {
            sink.error(
                "INVALID_JSON",
                "",
                "Invalid JSON data. Parser output: BOM found at the beginning of UTF-8 stream.",
            );
            rest
        }
        None => json_bytes,
    };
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
            return finish(sink, None);
        }
    };
    let arena = json::Arena::default();
    let root = match json::parse(text, &arena) {
        Ok(v) => v,
        Err(e) => {
            sink.error(
                "INVALID_JSON",
                "",
                // Khronos passes on the Dart JSON decoder's text, which has two messages.
                format!(
                    "Invalid JSON data. Parser output: FormatException: {} (at offset {})",
                    if e.offset >= text.len() { "Unexpected end of input" } else { "Unexpected character" },
                    e.offset
                ),
            );
            return finish(sink, None);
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
            // An absolute or UNC path (`/etc/x`, `//server/share/x`, `C:x`) can never be inside
            // the root. Refuse it by its text: `canonicalize` opens the path, and opening a UNC
            // path makes Windows log in to whatever server the file names.
            use std::path::Component;
            if Path::new(uri).components().any(|c| matches!(c, Component::Prefix(_) | Component::RootDir)) {
                return Some(Err(refused(uri)));
            }
            // Read the resolved path, not the one that was checked: a link swapped in between
            // the check and the read would otherwise be followed.
            return Some(match path.canonicalize() {
                Ok(p) if p.starts_with(root) => std::fs::read(&p).map_err(|_| refused(uri)),
                _ => Err(refused(uri)),
            });
        }
        Some(std::fs::read(&path).map_err(|e| match e.kind() {
            // Khronos's wording for the common case.
            std::io::ErrorKind::NotFound => format!("Resource not found ({uri})."),
            _ => format!("Cannot read '{uri}': {e}."),
        }))
    }
}

/// One message for "outside the root" and "does not exist", so a caller limited to a root
/// cannot use the difference to find out which files exist elsewhere.
fn refused(what: impl std::fmt::Display) -> String {
    format!("'{what}' cannot be read: it does not exist or is outside the allowed root folder.")
}

/// True for a Windows network path (`\\server\share\..`). Opening one makes Windows log in to
/// that server, so under a root it is refused before the file system is asked anything.
fn is_network_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(p)) = path.components().next() {
            return matches!(p.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..) | Prefix::DeviceNS(..));
        }
    }
    let _ = path;
    false
}

/// Validate a file on disk, resolving external buffers and images next to it.
pub fn validate_path(path: &Path, root: Option<PathBuf>, opts: &Options) -> Result<Report, String> {
    let shown = path;
    let mut resolved = path.to_path_buf();
    if let Some(r) = &root {
        if is_network_path(path) && !is_network_path(r) {
            return Err(refused(shown.display()));
        }
        // From here on the resolved path is used, so the file read is the file checked.
        resolved = match path.canonicalize() {
            Ok(p) if p.starts_with(r) => p,
            _ => return Err(refused(shown.display())),
        };
    }
    let path = resolved.as_path();
    let bytes = mmap::open(path).map_err(|e| match root {
        Some(_) => refused(shown.display()),
        None => format!("Cannot read '{}': {e}.", shown.display()),
    })?;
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
        &shown.display().to_string(),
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

    // The WASM build is the finished product, like the CLI, so it brings nitpick's allocator:
    // validating 500 small models took 42 ms with the default one and 34 ms with this.
    // (A Rust crate that links nitpick into its own wasm32 module and sets its own global
    // allocator will get a duplicate-allocator error from this line.)
    #[global_allocator]
    static ALLOC: crate::fastalloc::FastAlloc = crate::fastalloc::FastAlloc;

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

