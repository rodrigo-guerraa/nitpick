//! Read-only file mapping without dependencies. Validation reads the JSON, the accessor data
//! and a few image header bytes; mapping the file means the other pages (mostly texture data,
//! about half of a typical GLB) are never copied or even touched.
//! Windows uses the Win32 mapping API; elsewhere, or if mapping fails, the file is read.

use std::ops::Deref;
use std::path::Path;

pub enum Bytes {
    Read(Vec<u8>),
    #[cfg(windows)]
    Mapped(win::Map),
}

impl Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Read(v) => v,
            #[cfg(windows)]
            Bytes::Mapped(m) => m.as_slice(),
        }
    }
}

pub fn open(path: &Path) -> std::io::Result<Bytes> {
    #[cfg(windows)]
    if let Some(m) = win::Map::new(path) {
        return Ok(Bytes::Mapped(m));
    }
    std::fs::read(path).map(Bytes::Read)
}

#[cfg(windows)]
pub mod win {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    unsafe extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *const u8, disp: u32, flags: u32, tmpl: isize) -> isize;
        fn GetFileSizeEx(h: isize, size: *mut i64) -> i32;
        fn CreateFileMappingW(h: isize, sa: *const u8, protect: u32, hi: u32, lo: u32, name: *const u16) -> isize;
        fn MapViewOfFile(h: isize, access: u32, hi: u32, lo: u32, len: usize) -> *const u8;
        fn UnmapViewOfFile(p: *const u8) -> i32;
        fn CloseHandle(h: isize) -> i32;
    }
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const OPEN_EXISTING: u32 = 3;
    const PAGE_READONLY: u32 = 2;
    const FILE_MAP_READ: u32 = 4;
    const INVALID: isize = -1;

    /// The file handle stays open, shared for reading only, until the view is dropped: while
    /// nitpick holds the map no other process can open the file for writing, so the bytes
    /// cannot change under the validator. (If a writer already had it open, CreateFileW fails
    /// with a sharing violation and the caller falls back to reading the file.)
    pub struct Map {
        ptr: *const u8,
        len: usize,
        file: isize,
    }
    // SAFETY: the view is read-only and owned; it can move and be read from any thread.
    unsafe impl Send for Map {}
    unsafe impl Sync for Map {}

    impl Map {
        pub fn new(path: &Path) -> Option<Map> {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: plain Win32 calls; every handle is closed below, the view in Drop.
            unsafe {
                let f = CreateFileW(wide.as_ptr(), GENERIC_READ, FILE_SHARE_READ, std::ptr::null(), OPEN_EXISTING, 0, 0);
                if f == INVALID {
                    return None;
                }
                let mut size = 0i64;
                let ok = GetFileSizeEx(f, &mut size) != 0;
                if !ok || size <= 0 {
                    CloseHandle(f);
                    return None; // empty files cannot be mapped; the caller reads them instead
                }
                let m = CreateFileMappingW(f, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
                if m == 0 {
                    CloseHandle(f);
                    return None;
                }
                let ptr = MapViewOfFile(m, FILE_MAP_READ, 0, 0, 0);
                CloseHandle(m); // the view keeps the mapping alive
                if ptr.is_null() {
                    CloseHandle(f);
                    return None;
                }
                Some(Map { ptr, len: size as usize, file: f })
            }
        }
        pub fn as_slice(&self) -> &[u8] {
            // SAFETY: the view covers `len` readable bytes until Drop.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    impl Drop for Map {
        fn drop(&mut self) {
            // SAFETY: `ptr` came from MapViewOfFile and is unmapped exactly once.
            unsafe {
                UnmapViewOfFile(self.ptr);
                CloseHandle(self.file);
            }
        }
    }
}
