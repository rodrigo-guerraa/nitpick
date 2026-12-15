use std::path::PathBuf;

#[global_allocator]
static ALLOC: nitpick::fastalloc::FastAlloc = nitpick::fastalloc::FastAlloc;
use std::process::ExitCode;

const HELP: &str = "nitpick - glTF 2.0 validator

USAGE:
    nitpick <FILE|DIR>... [--json] [--strict] [--max-issues N] [--threads N] [--root DIR]
    nitpick --mcp [--root DIR]

OPTIONS:
    --json          Print the Khronos-style JSON report
    --strict        Fail on warnings as well as errors
    --max-issues N  Stop recording after N issues (default 100, 0 = no limit)
    --threads N     Validate N files at a time (default 0 = one per CPU core)
    --root DIR      Refuse to read files outside DIR (with --mcp: default is the current folder)
    --mcp           Run as an MCP server on stdio
    -V, --version   Print version

A folder is searched recursively for .gltf and .glb files (symbolic links are not followed).

EXIT CODES: 0 valid, 1 invalid, 2 usage error or a file that could not be read";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (mut files, mut json, mut strict, mut mcp) = (Vec::new(), false, false, false);
    let mut root: Option<PathBuf> = None;
    let mut opts = nitpick::Options::default();
    let mut threads = 0usize;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--json" => json = true,
            "--strict" => strict = true,
            "--mcp" => mcp = true,
            "--max-issues" => match args.next().and_then(|n| n.parse().ok()) {
                // 0 means no limit, as in the Khronos validator's `max-issues: 0`.
                Some(n) => opts.max_issues = if n == 0 { usize::MAX } else { n },
                None => return usage("--max-issues needs a number"),
            },
            "--threads" => match args.next().and_then(|n| n.parse().ok()) {
                Some(n) => threads = n,
                None => return usage("--threads needs a number"),
            },
            "--root" => match args.next().map(PathBuf::from).map(|p| p.canonicalize()) {
                Some(Ok(p)) => root = Some(p),
                _ => return usage("--root needs an existing folder"),
            },
            "-h" | "--help" => {
                println!("{HELP}");
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("nitpick {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            f if f.starts_with('-') => return usage(&format!("unknown option {f}")),
            f => {
                let p = PathBuf::from(f);
                if p.is_dir() {
                    let mut found = Vec::new();
                    if let Err(e) = find_models(&p, &mut found) {
                        eprintln!("nitpick: Cannot read folder '{f}': {e}.");
                        return ExitCode::from(2);
                    }
                    found.sort();
                    files.extend(found);
                } else {
                    files.push(p);
                }
            }
        }
    }
    if mcp {
        // The client chooses the paths, so the server never runs without a limit: with no
        // --root it may only read under the folder it was started in.
        let root = match root.map(Ok).unwrap_or_else(|| std::env::current_dir().and_then(|d| d.canonicalize())) {
            Ok(r) => Some(r),
            Err(e) => {
                eprintln!("nitpick: cannot resolve the current folder: {e}");
                return ExitCode::from(2);
            }
        };
        return match nitpick::mcp::serve(root) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("nitpick: {e}");
                ExitCode::from(2)
            }
        };
    }
    if files.is_empty() {
        return usage("no input files");
    }
    // Files are independent: validate them on all cores, then print in the order given.
    let results = validate_all(&files, &root, &opts, threads);
    // One buffered writer: Rust's stdout flushes at every newline otherwise.
    use std::io::Write;
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let mut code = ExitCode::SUCCESS;
    let mut unreadable = false;
    for r in results {
        match r {
            Ok(report) => {
                let _ = if json {
                    writeln!(out, "{}", report.to_json())
                } else {
                    write!(out, "{}", report.to_text())
                };
                if !report.passes(strict) {
                    code = ExitCode::from(1);
                }
            }
            Err(e) => {
                // Keep going: the other files' reports are still wanted. Exit 2 at the end.
                let _ = out.flush();
                eprintln!("nitpick: {e}");
                unreadable = true;
            }
        }
    }
    let _ = out.flush();
    if unreadable { ExitCode::from(2) } else { code }
}

fn validate_all(
    files: &[PathBuf],
    root: &Option<PathBuf>,
    opts: &nitpick::Options,
    threads: usize,
) -> Vec<Result<nitpick::Report, String>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    let auto = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads = if threads == 0 { auto } else { threads }.min(files.len());
    if threads <= 1 {
        return files.iter().map(|f| nitpick::validate_path(f, root.clone(), opts)).collect();
    }
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<Result<nitpick::Report, String>>>> =
        files.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                // Work stealing by counter: a thread that drew a small file just takes the next.
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(f) = files.get(i) else { break };
                *slots[i].lock().unwrap() = Some(nitpick::validate_path(f, root.clone(), opts));
            });
        }
    });
    slots.into_iter().map(|m| m.into_inner().unwrap().unwrap()).collect()
}

/// Collects .gltf and .glb files under `dir`. Symbolic links are skipped, so a link cycle
/// cannot make the walk run forever.
fn find_models(dir: &std::path::Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            find_models(&path, out)?;
        } else if kind.is_file() {
            let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
            if matches!(ext.as_deref(), Some("gltf" | "glb")) {
                out.push(path);
            }
        }
    }
    Ok(())
}

fn usage(msg: &str) -> ExitCode {
    eprintln!("nitpick: {msg}\n\n{HELP}");
    ExitCode::from(2)
}
