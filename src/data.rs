//! Accessor layout rules and a zero-copy view for reading accessor elements.

pub const BYTE: u64 = 5120;
pub const UNSIGNED_BYTE: u64 = 5121;
pub const SHORT: u64 = 5122;
pub const UNSIGNED_SHORT: u64 = 5123;
pub const UNSIGNED_INT: u64 = 5125;
pub const FLOAT: u64 = 5126;
pub const COMPONENT_TYPES: [u64; 6] = [
    BYTE,
    UNSIGNED_BYTE,
    SHORT,
    UNSIGNED_SHORT,
    UNSIGNED_INT,
    FLOAT,
];
pub const TYPES: [&str; 7] = ["SCALAR", "VEC2", "VEC3", "VEC4", "MAT2", "MAT3", "MAT4"];

/// A JSON integer (up to 2^53) as a `usize`. On 32-bit targets such as wasm32 a plain `as`
/// cast would wrap (2^32 + 3 becomes 3) and a broken file would look valid; this saturates, so
/// the value stays too big for whatever it is checked against.
pub fn us(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

pub fn component_size(ct: u64) -> usize {
    match ct {
        BYTE | UNSIGNED_BYTE => 1,
        SHORT | UNSIGNED_SHORT => 2,
        _ => 4,
    }
}

pub fn component_count(ty: &str) -> usize {
    match ty {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" | "MAT2" => 4,
        "MAT3" => 9,
        _ => 16,
    }
}

/// Matrix rows; 0 for non-matrix types.
fn matrix_rows(ty: &str) -> usize {
    match ty {
        "MAT2" => 2,
        "MAT3" => 3,
        "MAT4" => 4,
        _ => 0,
    }
}

/// Byte layout of one element. Matrix columns start on 4-byte boundaries, so a MAT3 of
/// unsigned bytes takes 12 bytes, not 9.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub ct: u64,
    pub components: usize,
    pub rows: usize,
    pub column_stride: usize,
    pub element_size: usize,
    /// Bytes the last element needs: a matrix's final column is not padded, so a tightly
    /// packed MAT2 of bytes is 8 + 6 bytes for two elements, not 16 (Khronos agrees).
    pub last_size: usize,
}

impl Layout {
    pub fn new(ct: u64, ty: &str) -> Self {
        let cs = component_size(ct);
        let components = component_count(ty);
        let rows = matrix_rows(ty);
        if rows == 0 {
            return Layout {
                ct,
                components,
                rows,
                column_stride: 0,
                element_size: components * cs,
                last_size: components * cs,
            };
        }
        let column_stride = (rows * cs).next_multiple_of(4);
        Layout {
            ct,
            components,
            rows,
            column_stride,
            element_size: rows * column_stride,
            last_size: (rows - 1) * column_stride + rows * cs,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Accessor {
    pub ct: u64,
    pub ty: &'static str,
    /// Sizes from the JSON stay 64-bit (they go up to 2^53), so a 32-bit build such as wasm32
    /// reports exactly what a 64-bit one does. They become `usize` only to slice real data.
    pub count: u64,
    /// False when `count` is missing or invalid (it is then stored as 0). Like Khronos,
    /// nitpick keeps an accessor whose `componentType`, `type` or `count` is unusable, so
    /// that whatever refers to it is still checked: `ct` is then 0 and `ty` is "null".
    pub count_known: bool,
    /// A `type` string that is not one of the seven, kept to print it as Khronos does.
    pub odd_type: Option<Box<str>>,
    pub normalized: bool,
    pub buffer_view: Option<usize>,
    pub byte_offset: u64,
    pub min: Option<Vec<f64>>,
    pub max: Option<Vec<f64>>,
    pub sparse: bool,
    /// Every element lies inside its buffer view (checked once, so reads can't go out of range).
    pub in_bounds: bool,
    pub layout: Layout,
}

impl Accessor {
    /// True when component type, type and count are all usable, so elements can be read.
    pub fn complete(&self) -> bool {
        self.count_known && self.odd_type.is_none() && self.ty != "null" && COMPONENT_TYPES.contains(&self.ct)
    }

    /// The element count, if the accessor declares a usable one.
    pub fn count_opt(&self) -> Option<u64> {
        self.count_known.then_some(self.count)
    }

    /// The count as Khronos holds it: -1 when unusable. For comparisons and messages that
    /// must come out the same.
    pub fn k_count(&self) -> i64 {
        if self.count_known { self.count.min(i64::MAX as u64) as i64 } else { -1 }
    }
}

/// A borrowed window onto accessor data. Nothing is copied: `get` decodes one component
/// straight from the buffer bytes.
pub struct View<'b> {
    pub bytes: &'b [u8],
    pub stride: usize,
    pub count: usize,
    pub layout: Layout,
    pub normalized: bool,
}

impl View<'_> {
    pub fn components(&self) -> usize {
        self.layout.components
    }

    fn offset(&self, i: usize, c: usize) -> usize {
        let cs = component_size(self.layout.ct);
        let base = i * self.stride;
        // Matrices (rows > 0) store each column padded to a 4-byte boundary.
        match c.checked_div(self.layout.rows) {
            Some(col) => base + col * self.layout.column_stride + (c % self.layout.rows) * cs,
            None => base + c * cs,
        }
    }

    /// Raw component value as stored (not normalized).
    pub fn raw(&self, i: usize, c: usize) -> f64 {
        let o = self.offset(i, c);
        let b = self.bytes;
        match self.layout.ct {
            BYTE => b[o] as i8 as f64,
            UNSIGNED_BYTE => b[o] as f64,
            SHORT => i16::from_le_bytes([b[o], b[o + 1]]) as f64,
            UNSIGNED_SHORT => u16::from_le_bytes([b[o], b[o + 1]]) as f64,
            UNSIGNED_INT => u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as f64,
            _ => f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as f64,
        }
    }

    /// Component value as a shader would see it (normalized integers mapped to [-1, 1] or [0, 1]).
    pub fn value(&self, i: usize, c: usize) -> f64 {
        let v = self.raw(i, c);
        if !self.normalized {
            return v;
        }
        match self.layout.ct {
            BYTE => (v / 127.0).max(-1.0),
            UNSIGNED_BYTE => v / 255.0,
            SHORT => (v / 32767.0).max(-1.0),
            UNSIGNED_SHORT => v / 65535.0,
            _ => v,
        }
    }

    /// Iterate over elements as fixed arrays (up to 16 components), without allocating.
    pub fn elements(&self) -> impl Iterator<Item = [f64; 16]> + '_ {
        (0..self.count).map(move |i| {
            let mut e = [0.0; 16];
            for (c, slot) in e.iter_mut().take(self.components()).enumerate() {
                *slot = self.value(i, c);
            }
            e
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_padding() {
        assert_eq!(Layout::new(UNSIGNED_BYTE, "MAT2").element_size, 8);
        assert_eq!(Layout::new(UNSIGNED_BYTE, "MAT2").last_size, 6);
        assert_eq!(Layout::new(UNSIGNED_BYTE, "MAT3").last_size, 11);
        assert_eq!(Layout::new(UNSIGNED_BYTE, "MAT3").element_size, 12);
        assert_eq!(Layout::new(SHORT, "MAT3").element_size, 24);
        assert_eq!(Layout::new(FLOAT, "MAT4").element_size, 64);
        assert_eq!(Layout::new(FLOAT, "VEC3").element_size, 12);
    }

    #[test]
    fn reads_values() {
        let bytes = [0x00, 0x00, 0x80, 0x3F, 0xFF, 0x7F]; // 1.0f32, then i16 32767
        let f = View {
            bytes: &bytes,
            stride: 4,
            count: 1,
            layout: Layout::new(FLOAT, "SCALAR"),
            normalized: false,
        };
        assert_eq!(f.raw(0, 0), 1.0);
        let s = View {
            bytes: &bytes[4..],
            stride: 2,
            count: 1,
            layout: Layout::new(SHORT, "SCALAR"),
            normalized: true,
        };
        assert_eq!(s.value(0, 0), 1.0);
    }
}
