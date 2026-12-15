//! In-process benchmark: `cargo run --release --example bench -- <list.txt> [repeats]`
//! The list holds one model path per line. Files are read into memory first, so "validate"
//! timings are pure compute; "end to end" includes reading every file from disk.
use std::time::Instant;

#[global_allocator]
static ALLOC: nitpick::fastalloc::FastAlloc = nitpick::fastalloc::FastAlloc;

fn main() {
    let mut args = std::env::args().skip(1);
    let list = args.next().expect("list file");
    let reps: usize = args.next().and_then(|r| r.parse().ok()).unwrap_or(5);
    let paths: Vec<String> = std::fs::read_to_string(&list).unwrap().lines().map(String::from).collect();
    let opts = nitpick::Options { max_issues: usize::MAX, glb: None };

    let t = Instant::now();
    for p in &paths {
        nitpick::validate_path(std::path::Path::new(p), None, &opts).unwrap();
    }
    let e2e = t.elapsed();
    // Warm file cache from here on: these measure nitpick, not the disk.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut e2e_1 = f64::INFINITY;
    let mut e2e_n = f64::INFINITY;
    for _ in 0..reps {
        let t = Instant::now();
        for p in &paths {
            std::hint::black_box(nitpick::validate_path(std::path::Path::new(p), None, &opts).unwrap());
        }
        e2e_1 = e2e_1.min(t.elapsed().as_secs_f64());
        let t = Instant::now();
        par(&paths, threads, |p| {
            std::hint::black_box(nitpick::validate_path(std::path::Path::new(p), None, &opts).unwrap());
        });
        e2e_n = e2e_n.min(t.elapsed().as_secs_f64());
    }

    let files: Vec<(String, Vec<u8>)> = paths.iter().map(|p| (p.clone(), std::fs::read(p).unwrap())).collect();
    let bytes: usize = files.iter().map(|f| f.1.len()).sum();
    let mut per_file = vec![f64::INFINITY; files.len()];
    let mut best = f64::INFINITY;
    let mut issues = 0;
    for _ in 0..reps {
        let t = Instant::now();
        issues = 0;
        for (i, (p, b)) in files.iter().enumerate() {
            let o = nitpick::Options { glb: Some(p.ends_with(".glb")), ..opts.clone() };
            let f = Instant::now();
            let r = nitpick::validate(b, p, &mut nitpick::NoResolver, &o);
            per_file[i] = per_file[i].min(f.elapsed().as_secs_f64());
            issues += r.issues.len();
        }
        best = best.min(t.elapsed().as_secs_f64());
    }
    let mut par_best = f64::INFINITY;
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by(|a, b| files[*b].1.len().cmp(&files[*a].1.len())); // big files first
    let ordered: Vec<&(String, Vec<u8>)> = order.iter().map(|&i| &files[i]).collect();
    for _ in 0..reps {
        let t = Instant::now();
        par(&ordered, threads, |(p, b)| {
            let o = nitpick::Options { glb: Some(p.ends_with(".glb")), ..opts.clone() };
            std::hint::black_box(nitpick::validate(b, p, &mut nitpick::NoResolver, &o));
        });
        par_best = par_best.min(t.elapsed().as_secs_f64());
    }
    println!("files {} | {:.1} MB | issues {issues}", files.len(), bytes as f64 / 1e6);
    println!("end to end, first run (cold-ish): {:.1} ms", e2e.as_secs_f64() * 1e3);
    println!("end to end, warm, 1 thread:       {:.1} ms", e2e_1 * 1e3);
    println!("end to end, warm, {threads} threads:     {:.1} ms", e2e_n * 1e3);
    println!("validate only, best of {reps}: {:.1} ms = {:.0} MB/s", best * 1e3, bytes as f64 / 1e6 / best);
    println!("validate only, {threads} threads:   {:.1} ms = {:.0} MB/s", par_best * 1e3, bytes as f64 / 1e6 / par_best);
    let mut idx: Vec<usize> = (0..files.len()).collect();
    idx.sort_by(|a, b| per_file[*b].total_cmp(&per_file[*a]));
    for &i in idx.iter().take(8) {
        let name = files[i].0.rsplit(['/', '\\']).next().unwrap();
        println!("  {:>8.2} ms  {:>7.1} MB  {name}", per_file[i] * 1e3, files[i].1.len() as f64 / 1e6);
    }
}

/// Runs `f` over `items` on `threads` threads, each taking the next unclaimed item.
fn par<T: Sync>(items: &[T], threads: usize, f: impl Fn(&T) + Sync) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(x) = items.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    f(x);
                }
            });
        }
    });
}
