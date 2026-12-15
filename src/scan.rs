//! Fast, typed passes over accessor data. The general reader (`View::raw`) decodes one component
//! at a time through a runtime `match`; these loops are specialised per component type and
//! per component count, so the compiler unrolls them and drops the bounds checks.
//! They only answer "is everything fine?". When it is not, the caller re-reads the data with
//! the general reader to produce exact, per-element issues, which is rare and allowed to be slow.

use crate::data::{FLOAT, SHORT, UNSIGNED_BYTE, UNSIGNED_INT, UNSIGNED_SHORT, View};

trait Comp: Copy {
    const SIZE: usize;
    const LO: Self; // start value for a running max
    const HI: Self; // start value for a running min
    fn read(b: &[u8]) -> Self;
    fn lt(a: Self, b: Self) -> bool;
    fn bad(self) -> bool; // NaN or infinity
    fn f64(self) -> f64;
}

macro_rules! int_comp {
    ($t:ty) => {
        impl Comp for $t {
            const SIZE: usize = size_of::<$t>();
            const LO: Self = <$t>::MIN;
            const HI: Self = <$t>::MAX;
            #[inline(always)]
            fn read(b: &[u8]) -> Self {
                <$t>::from_le_bytes(b[..Self::SIZE].try_into().unwrap())
            }
            #[inline(always)]
            fn lt(a: Self, b: Self) -> bool {
                a < b
            }
            #[inline(always)]
            fn bad(self) -> bool {
                false
            }
            #[inline(always)]
            fn f64(self) -> f64 {
                self as f64
            }
        }
    };
}
int_comp!(i8);
int_comp!(u8);
int_comp!(i16);
int_comp!(u16);
int_comp!(u32);

impl Comp for f32 {
    const SIZE: usize = 4;
    const LO: Self = f32::NEG_INFINITY;
    const HI: Self = f32::INFINITY;
    #[inline(always)]
    fn read(b: &[u8]) -> Self {
        f32::from_le_bytes(b[..4].try_into().unwrap())
    }
    #[inline(always)]
    fn lt(a: Self, b: Self) -> bool {
        a < b // false for NaN, so NaN never becomes a bound
    }
    #[inline(always)]
    fn bad(self) -> bool {
        self.to_bits() & 0x7f80_0000 == 0x7f80_0000 // exponent all ones: NaN or +-inf
    }
    #[inline(always)]
    fn f64(self) -> f64 {
        self as f64
    }
}

/// Per-component min/max of finite values, and whether any value is NaN or infinite.
/// Components with no finite value keep min = +inf, max = -inf.
pub struct Bounds {
    pub lo: [f64; 16],
    pub hi: [f64; 16],
    pub non_finite: bool,
}

pub fn bounds(v: &View) -> Bounds {
    let l = v.layout;
    if l.rows != 0 {
        return bounds_slow(v); // padded matrix columns: rare (inverse bind matrices)
    }
    macro_rules! by_count {
        ($t:ty) => {
            match l.components {
                1 => typed::<$t, 1>(v),
                2 => typed::<$t, 2>(v),
                3 => typed::<$t, 3>(v),
                4 => typed::<$t, 4>(v),
                _ => bounds_slow(v),
            }
        };
    }
    match l.ct {
        FLOAT => by_count!(f32),
        UNSIGNED_INT => by_count!(u32),
        UNSIGNED_SHORT => by_count!(u16),
        SHORT => by_count!(i16),
        UNSIGNED_BYTE => by_count!(u8),
        _ => by_count!(i8),
    }
}

fn typed<T: Comp, const N: usize>(v: &View) -> Bounds {
    let mut lo = [T::HI; N];
    let mut hi = [T::LO; N];
    let mut bad = false;
    let width = N * T::SIZE;
    let mut scan = |el: &[u8]| {
        for c in 0..N {
            let x = T::read(&el[c * T::SIZE..]);
            bad |= x.bad();
            if T::lt(x, lo[c]) {
                lo[c] = x;
            }
            if T::lt(hi[c], x) {
                hi[c] = x;
            }
        }
    };
    if v.stride == width {
        // Tightly packed: one contiguous slice, no per-element offset maths.
        v.bytes[..v.count * width].chunks_exact(width).for_each(&mut scan);
    } else {
        for e in 0..v.count {
            let at = e * v.stride;
            scan(&v.bytes[at..at + width]);
        }
    }
    let mut out = Bounds { lo: [f64::INFINITY; 16], hi: [f64::NEG_INFINITY; 16], non_finite: bad };
    if v.count > 0 {
        for c in 0..N {
            let (a, b) = (lo[c].f64(), hi[c].f64());
            // Floats that were all NaN/inf leave the start values: report "no finite value".
            if a.is_finite() {
                out.lo[c] = a;
            }
            if b.is_finite() {
                out.hi[c] = b;
            }
        }
    }
    out
}

fn bounds_slow(v: &View) -> Bounds {
    let n = v.components();
    let mut out = Bounds { lo: [f64::INFINITY; 16], hi: [f64::NEG_INFINITY; 16], non_finite: false };
    for e in 0..v.count {
        for c in 0..n {
            let x = v.raw(e, c);
            if !x.is_finite() {
                out.non_finite = true;
                continue;
            }
            out.lo[c] = out.lo[c].min(x);
            out.hi[c] = out.hi[c].max(x);
        }
    }
    out
}

/// Summary of an index accessor: largest index, primitive-restart values, degenerate triangles
/// (when read as a TRIANGLES list).
#[derive(Clone, Copy)]
pub struct IndexStats {
    pub max: u64,
    pub restarts: usize,
    pub degenerate: usize,
}

pub fn index_stats(v: &View) -> IndexStats {
    fn go<T: Comp + Into<u64>>(v: &View, restart: u64) -> IndexStats {
        let s = T::SIZE;
        let at = |e: usize| T::read(&v.bytes[e * v.stride..]).into();
        let mut st = IndexStats { max: 0, restarts: 0, degenerate: 0 };
        if v.stride == s {
            for chunk in v.bytes[..v.count * s].chunks_exact(s) {
                let x: u64 = T::read(chunk).into();
                st.max = st.max.max(x);
                st.restarts += (x == restart) as usize;
            }
            for tri in v.bytes[..v.count / 3 * 3 * s].chunks_exact(3 * s) {
                let (a, b, c): (u64, u64, u64) = (T::read(tri).into(), T::read(&tri[s..]).into(), T::read(&tri[2 * s..]).into());
                st.degenerate += (a == b || b == c || a == c) as usize;
            }
        } else {
            for e in 0..v.count {
                let x = at(e);
                st.max = st.max.max(x);
                st.restarts += (x == restart) as usize;
            }
            for t in 0..v.count / 3 {
                let (a, b, c) = (at(3 * t), at(3 * t + 1), at(3 * t + 2));
                st.degenerate += (a == b || b == c || a == c) as usize;
            }
        }
        st
    }
    match v.layout.ct {
        UNSIGNED_BYTE => go::<u8>(v, 0xFF),
        UNSIGNED_SHORT => go::<u16>(v, 0xFFFF),
        _ => go::<u32>(v, 0xFFFF_FFFF),
    }
}
