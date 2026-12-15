//! A small-object allocator for the nitpick binaries: the CLI and the WASM build. Native
//! library users keep their own allocator.
//!
//! Validation makes millions of short-lived small allocations (JSON pointers, messages,
//! little vectors). The Windows heap spends ~80 ns on each malloc/free pair; this spends a
//! few. Requests up to 1 KiB come from per-thread free lists in 8 size classes, refilled
//! from 64 KiB slabs. Requests up to 256 KiB (the JSON arena's chunks are the largest) are
//! rounded up to a power of two, taken from the system one block at a time, and kept on free
//! lists once released. Everything else (over 256 KiB, alignment over 16) goes straight to
//! the system allocator.
//! Freed blocks go onto the freeing thread's list, so memory can migrate between threads but
//! is never handed out twice. Slabs are kept for the life of the process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;

const N: usize = 16;
#[rustfmt::skip]
const CLASSES: [usize; N] = [
    16, 32, 64, 128, 192, 256, 512, 1024,
    2 << 10, 4 << 10, 8 << 10, 16 << 10, 32 << 10, 64 << 10, 128 << 10, 256 << 10,
];
/// Classes from here on are big blocks taken one at a time from the system and kept on the
/// free list when released. The Windows heap would decommit them, and every reuse would then
/// page-fault in fresh zeroed memory (~9,000 faults per 35 MB).
const FIRST_BIG: usize = 8;
const SLAB: usize = 64 * 1024;

struct Cache {
    free: [*mut u8; N], // intrusive singly linked lists: the first word of a free block is `next`
}

thread_local! {
    // `const` init and no destructor: accessing it never allocates, so it is safe inside `alloc`.
    static CACHE: UnsafeCell<Cache> = const { UnsafeCell::new(Cache { free: [null_mut(); N] }) };
}

fn class(l: &Layout) -> Option<usize> {
    if l.align() > 16 {
        return None;
    }
    // Classes above 1 KiB double, so a block is never more than twice the request. (They once
    // jumped from 1 KiB to 64 KiB: a 1,025-byte request got, and kept, a 64 KiB block.)
    CLASSES.iter().position(|&c| l.size() <= c)
}

pub struct FastAlloc;

unsafe impl GlobalAlloc for FastAlloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let Some(k) = class(&l) else { return unsafe { System.alloc(l) } };
        CACHE
            .try_with(|c| {
                // SAFETY: the cache is thread-local and no reference to it escapes this closure.
                let c = unsafe { &mut *c.get() };
                if c.free[k].is_null() && k >= FIRST_BIG {
                    return unsafe { System.alloc(Layout::from_size_align_unchecked(CLASSES[k], 16)) };
                }
                if c.free[k].is_null() {
                    // Refill: carve a fresh slab into blocks of this class.
                    let size = CLASSES[k];
                    let slab = unsafe { System.alloc(Layout::from_size_align_unchecked(SLAB, 16)) };
                    if slab.is_null() {
                        return null_mut();
                    }
                    let mut off = 0;
                    while off + size <= SLAB {
                        let b = unsafe { slab.add(off) };
                        unsafe { (b as *mut *mut u8).write(c.free[k]) };
                        c.free[k] = b;
                        off += size;
                    }
                }
                let b = c.free[k];
                c.free[k] = unsafe { (b as *mut *mut u8).read() };
                b
            })
            .unwrap_or_else(|_| unsafe { System.alloc(Layout::from_size_align_unchecked(CLASSES[k], 16)) })
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let Some(k) = class(&l) else { return unsafe { System.dealloc(p, l) } };
        // If the thread is shutting down, leak the block (rare, bounded): it may belong to a slab.
        let _ = CACHE.try_with(|c| {
            let c = unsafe { &mut *c.get() };
            unsafe { (p as *mut *mut u8).write(c.free[k]) };
            c.free[k] = p;
        });
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let new_l = unsafe { Layout::from_size_align_unchecked(new, l.align()) };
        match (class(&l), class(&new_l)) {
            (None, None) => unsafe { System.realloc(p, l, new) },
            (Some(a), Some(b)) if a == b => p, // same block size: nothing to do
            _ => {
                let q = unsafe { self.alloc(new_l) };
                if !q.is_null() {
                    unsafe { std::ptr::copy_nonoverlapping(p, q, l.size().min(new)) };
                    unsafe { self.dealloc(p, l) };
                }
                q
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class_size(size: usize) -> Option<usize> {
        class(&Layout::from_size_align(size, 8).unwrap()).map(|k| CLASSES[k])
    }

    #[test]
    fn size_classes() {
        assert_eq!(class_size(1), Some(16));
        assert_eq!(class_size(129), Some(192));
        assert_eq!(class_size(1024), Some(1024));
        // Not rounded up to a 64 KiB block, as it once was.
        assert_eq!(class_size(1025), Some(2 << 10));
        assert_eq!(class_size(32 << 10), Some(32 << 10));
        assert_eq!(class_size((32 << 10) + 1), Some(64 << 10));
        assert_eq!(class_size(64 << 10), Some(64 << 10));
        assert_eq!(class_size((64 << 10) + 1), Some(128 << 10));
        assert_eq!(class_size(256 << 10), Some(256 << 10));
        assert_eq!(class_size((256 << 10) + 1), None);
        assert_eq!(class(&Layout::from_size_align(64, 32).unwrap()), None);
        // Every class can hold what it is given, and big blocks are at most twice the request.
        for size in (1..=(300usize << 10)).step_by(if cfg!(miri) { 997 } else { 1 }) {
            if let Some(c) = class_size(size) {
                assert!(size <= c);
                assert!(c <= 1024 || size > c / 2);
            }
        }
    }

    /// Blocks keep their contents across realloc in every direction, and freed blocks can be
    /// handed out again without overlapping live ones.
    #[test]
    fn realloc_and_reuse() {
        let a = FastAlloc;
        // Under Miri every byte written is slow, so fewer and smaller sizes: one per kind of
        // class (slab, kept block, system).
        let sizes: &[usize] = if cfg!(miri) {
            &[1, 17, 1024, 1025, 40_000, 300_000]
        } else {
            &[1, 16, 17, 200, 1024, 1025, 5000, 40_000, 70_000, 200_000, 300_000]
        };
        unsafe {
            for &from in sizes {
                for &to in sizes {
                    let l = Layout::from_size_align(from, 8).unwrap();
                    let p = a.alloc(l);
                    // Blocks from the size classes are 16-aligned; a request too big for them
                    // goes to the system, which only promises the layout's own alignment
                    // (8 here, and 32-bit Windows gives exactly that).
                    let align = if class(&l).is_some() { 16 } else { l.align() };
                    assert!(!p.is_null() && (p as usize).is_multiple_of(align), "{from} bytes");
                    // Mark the block sparsely: enough to notice a wrong copy, cheap under Miri.
                    let step = if cfg!(miri) { 4099 } else { 1 };
                    for i in (0..from).step_by(step) {
                        p.add(i).write(i as u8);
                    }
                    let q = a.realloc(p, l, to);
                    for i in (0..from.min(to)).step_by(step) {
                        assert_eq!(q.add(i).read(), i as u8, "{from} -> {to}");
                    }
                    a.dealloc(q, Layout::from_size_align(to, 8).unwrap());
                }
            }
            let l = Layout::from_size_align(48, 8).unwrap();
            let live: Vec<*mut u8> = (0..3000).map(|_| a.alloc(l)).collect();
            let mut sorted = live.clone();
            sorted.sort();
            assert!(sorted.windows(2).all(|w| w[1] as usize - w[0] as usize >= 48));
            for p in live {
                a.dealloc(p, l);
            }
        }
    }
}
