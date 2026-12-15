//! Machine limits: memory read bandwidth (1 and N threads) and file read speed.
use std::time::Instant;
fn sum(b: &[u8]) -> u64 {
    let mut acc = [0u64; 8];
    for c in b.chunks_exact(64) {
        for (i, w) in c.chunks_exact(8).enumerate() {
            acc[i] = acc[i].wrapping_add(u64::from_le_bytes(w.try_into().unwrap()));
        }
    }
    acc.iter().fold(0, |a, b| a.wrapping_add(*b))
}
fn main() {
    let n = 400 << 20;
    let buf: Vec<u8> = (0..n).map(|i| i as u8).collect();
    for threads in [1usize, 2, 4, 6, 12] {
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            let chunk = n / threads;
            let s: u64 = std::thread::scope(|sc| {
                let hs: Vec<_> = buf.chunks(chunk).map(|c| sc.spawn(move || sum(c))).collect();
                hs.into_iter().map(|h| h.join().unwrap()).fold(0, u64::wrapping_add)
            });
            std::hint::black_box(s);
            best = best.min(t.elapsed().as_secs_f64());
        }
        println!("read bandwidth, {threads:>2} threads: {:.1} GB/s", n as f64 / best / 1e9);
    }
    if let Some(list) = std::env::args().nth(1) {
        let paths: Vec<String> = std::fs::read_to_string(list).unwrap().lines().map(String::from).collect();
        for _ in 0..2 {
            let t = Instant::now();
            let total: usize = paths.iter().map(|p| std::fs::read(p).unwrap().len()).sum();
            println!("fs::read all files: {:.1} MB in {:.1} ms", total as f64 / 1e6, t.elapsed().as_secs_f64() * 1e3);
        }
    }
}
