//! A small-object allocator for the nitpick binaries (not imposed on library users).
//!
//! Validation makes millions of short-lived small allocations (JSON pointers, messages,
//! little vectors). The Windows heap spends ~80 ns on each malloc/free pair; this spends a
//! few. Requests up to 1 KiB come from per-thread free lists in 8 size classes, refilled
//! from 64 KiB slabs. Blocks of 64, 128 and 256 KiB (the JSON arena's chunks) are kept on
//! free lists too once released. Everything else goes straight to the system allocator.
//! Freed blocks go onto the freeing thread's list, so memory can migrate between threads but
//! is never handed out twice. Slabs are kept for the life of the process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;

const CLASSES: [usize; 11] = [16, 32, 64, 128, 192, 256, 512, 1024, 64 << 10, 128 << 10, 256 << 10];
/// Classes from here on are big blocks taken one at a time from the system and kept on the
/// free list when released. The Windows heap would decommit them, and every reuse would then
/// page-fault in fresh zeroed memory (~9,000 faults per 35 MB).
const FIRST_BIG: usize = 8;
const SLAB: usize = 64 * 1024;

struct Cache {
    free: [*mut u8; 11], // intrusive singly linked lists: the first word of a free block is `next`
}

thread_local! {
    // `const` init and no destructor: accessing it never allocates, so it is safe inside `alloc`.
    static CACHE: UnsafeCell<Cache> = const { UnsafeCell::new(Cache { free: [null_mut(); 11] }) };
}

fn class(l: &Layout) -> Option<usize> {
    if l.align() > 16 {
        return None;
    }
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
