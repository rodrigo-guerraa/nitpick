//! JSON parser throughput: `jsonbench <file.glb|file.json> [reps]` (for a GLB, its JSON chunk).
#[global_allocator]
static ALLOC: nitpick::fastalloc::FastAlloc = nitpick::fastalloc::FastAlloc;
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let reps: usize = std::env::args().nth(2).and_then(|r| r.parse().ok()).unwrap_or(10);
    let d = std::fs::read(path).unwrap();
    let (text, len) = if d.starts_with(b"glTF") {
        let len = u32::from_le_bytes(d[12..16].try_into().unwrap()) as usize;
        (std::str::from_utf8(&d[20..20 + len]).unwrap(), len)
    } else {
        (std::str::from_utf8(&d).unwrap(), d.len())
    };
    let mut best = f64::MAX;
    for _ in 0..reps {
        let arena = nitpick::json::Arena::default();
        let t = std::time::Instant::now();
        let v = nitpick::json::parse(text, &arena).unwrap();
        best = best.min(t.elapsed().as_secs_f64());
        std::hint::black_box(&v);
    }
    println!("{:.1} MB in {:.2} ms = {:.0} MB/s", len as f64 / 1e6, best * 1e3, len as f64 / 1e6 / best);
}
