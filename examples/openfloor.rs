//! The I/O floor: open + map + touch the first page of every file in a list, on N threads,
//! with no validation at all. `openfloor <list.txt> [threads]`
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let paths: Vec<String> = std::fs::read_to_string(&a[1]).unwrap().lines().map(String::from).collect();
    let threads: usize = a.get(2).and_then(|t| t.parse().ok()).unwrap_or(12);
    let read = std::env::var_os("READ").is_some();
    let mut best = f64::MAX;
    for _ in 0..5 {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let t = std::time::Instant::now();
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    while let Some(p) = paths.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                        if read {
                            std::hint::black_box(std::fs::read(p).unwrap()[0]);
                        } else {
                            let m = nitpick::mmap::open(std::path::Path::new(p)).unwrap();
                            std::hint::black_box(m[0]);
                        }
                    }
                });
            }
        });
        best = best.min(t.elapsed().as_secs_f64());
    }
    println!("{} files, {threads} threads: {:.2} ms = {:.1} us per file per thread", paths.len(), best * 1e3, best * 1e6 * threads as f64 / paths.len() as f64);
}
