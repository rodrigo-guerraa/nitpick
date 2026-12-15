//! A strict RFC 8259 JSON parser with no dependencies.
//!
//! Strings without escape sequences are borrowed straight from the input (`Cow::Borrowed`),
//! so parsing a typical glTF document copies almost no text.

use std::borrow::Cow;
use std::cell::RefCell;

/// Nesting limit: deeper documents are rejected instead of overflowing the stack.
pub const MAX_DEPTH: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Number {
    pub value: f64,
    /// True when the literal had no fraction or exponent (`3`, not `3.0` or `3e0`).
    pub is_integer: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value<'a> {
    Null,
    Bool(bool),
    Number(Number),
    String(Cow<'a, str>),
    /// Containers live in an [`Arena`]: a 12 MB glTF JSON has ~220,000 of them, and one heap
    /// allocation (plus one free) each was a third of the parse time.
    Array(&'a [Value<'a>]),
    /// Insertion order is kept; objects in glTF are small, so lookup is a linear scan.
    Object(&'a [Member<'a>]),
}

pub type Member<'a> = (Cow<'a, str>, Value<'a>);

/// Equality for short object keys. Lengths almost always differ; when they match, keys up to
/// 16 bytes are compared as two overlapping word loads instead of a `memcmp` call. glTF
/// validation does a few hundred of these per object.
#[inline(always)]
pub fn key_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let n = a.len();
    if n != b.len() {
        return false;
    }
    let word = |s: &[u8], i: usize| u64::from_le_bytes(s[i..i + 8].try_into().unwrap());
    let half = |s: &[u8], i: usize| u32::from_le_bytes(s[i..i + 4].try_into().unwrap());
    match n {
        0 => true,
        1..=3 => a[0] == b[0] && a[n / 2] == b[n / 2] && a[n - 1] == b[n - 1],
        4..=7 => half(a, 0) == half(b, 0) && half(a, n - 4) == half(b, n - 4),
        8..=16 => word(a, 0) == word(b, 0) && word(a, n - 8) == word(b, n - 8),
        _ => a == b,
    }
}

/// Backing storage for parsed containers. Items are moved into large chunks that never
/// reallocate, so slices handed out stay valid for as long as the arena lives.
#[derive(Default)]
pub struct Arena<'a> {
    items: RefCell<Chunks<Value<'a>>>,
    members: RefCell<Chunks<Member<'a>>>,
}

struct Chunks<T> {
    full: Vec<Vec<T>>,
    cur: Vec<T>,
}

impl<T> Default for Chunks<T> {
    fn default() -> Self {
        Chunks { full: Vec::new(), cur: Vec::new() }
    }
}

impl<T> Chunks<T> {
    /// Moves `src[from..]` into the arena and returns where it now lives.
    fn take(&mut self, src: &mut Vec<T>, from: usize) -> *const [T] {
        let n = src.len() - from;
        if self.cur.capacity() - self.cur.len() < n {
            // Chunks stay at or under ~256 KB: the Windows heap keeps and reuses blocks of that size, while
            // larger ones go back to the OS and page-fault in again for every file.
            let cap = ((256 << 10) / size_of::<T>().max(1)).max(n);
            let old = std::mem::replace(&mut self.cur, Vec::with_capacity(cap));
            self.full.push(old); // moving a Vec does not move its heap buffer
        }
        let start = self.cur.len();
        self.cur.extend(src.drain(from..)); // fits: capacity was checked, so no reallocation
        std::ptr::slice_from_raw_parts(self.cur[start..].as_ptr(), n)
    }
}

impl<'a> Arena<'a> {
    fn items(&'a self, src: &mut Vec<Value<'a>>, from: usize) -> &'a [Value<'a>] {
        let p = self.items.borrow_mut().take(src, from);
        // SAFETY: the chunk holding these elements is never reallocated, shrunk or dropped
        // before the arena itself, and the arena is borrowed for 'a.
        unsafe { &*p }
    }
    fn members(&'a self, src: &mut Vec<Member<'a>>, from: usize) -> &'a [Member<'a>] {
        let p = self.members.borrow_mut().take(src, from);
        // SAFETY: as above.
        unsafe { &*p }
    }
}

impl<'a> Value<'a> {
    pub fn get(&self, key: &str) -> Option<&Value<'a>> {
        match self {
            // The last duplicate wins, as in Dart's JSON decoder (and so in Khronos).
            Value::Object(members) => members.iter().rfind(|(k, _)| key_eq(k, key)).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<&[Value<'a>]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }
    pub fn as_object(&self) -> Option<&[(Cow<'a, str>, Value<'a>)]> {
        match self {
            Value::Object(members) => Some(members),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(n.value),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
    /// A non-negative whole number that fits exactly in an f64 (<= 2^53). `3.0` counts, like in
    /// the Khronos validator.
    pub fn as_uint(&self) -> Option<u64> {
        match self {
            Value::Number(n)
                if n.value.fract() == 0.0
                    && n.value >= 0.0
                    && n.value <= 9_007_199_254_740_992.0 =>
            {
                Some(n.value as u64)
            }
            _ => None,
        }
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(n) if n.value.fract() == 0.0 => "integer",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub offset: usize,
    pub message: &'static str,
}

pub fn parse<'a>(src: &'a str, arena: &'a Arena<'a>) -> Result<Value<'a>, ParseError> {
    let mut p = Parser {
        arena,
        src,
        b: src.as_bytes(),
        pos: 0,
        depth: 0,
        members: Vec::with_capacity(64),
        items: Vec::with_capacity(64),
    };
    p.ws();
    let v = p.value()?;
    p.ws();
    if p.pos != p.b.len() {
        return Err(p.err("unexpected data after the JSON value"));
    }
    Ok(v)
}

struct Parser<'a> {
    arena: &'a Arena<'a>,
    src: &'a str,
    b: &'a [u8],
    pos: usize,
    depth: usize,
    // Scratch stacks: a container's children are gathered here, then moved out in one
    // exactly-sized allocation (instead of a Vec that grows 4 -> 8 -> 16 per object).
    members: Vec<(Cow<'a, str>, Value<'a>)>,
    items: Vec<Value<'a>>,
}

impl<'a> Parser<'a> {
    fn err(&self, message: &'static str) -> ParseError {
        ParseError {
            offset: self.pos,
            message,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn ws(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.pos += 1;
        }
    }

    fn expect(&mut self, lit: &[u8]) -> Result<(), ParseError> {
        if self.b[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(self.err("invalid literal"))
        }
    }

    fn value(&mut self) -> Result<Value<'a>, ParseError> {
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Value::String(self.string()?)),
            Some(b't') => self.expect(b"true").map(|_| Value::Bool(true)),
            Some(b'f') => self.expect(b"false").map(|_| Value::Bool(false)),
            Some(b'n') => self.expect(b"null").map(|_| Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.err("unexpected character")),
            None => Err(self.err("unexpected end of input")),
        }
    }

    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            Err(self.err("nesting too deep"))
        } else {
            Ok(())
        }
    }

    fn object(&mut self) -> Result<Value<'a>, ParseError> {
        self.enter()?;
        self.pos += 1; // '{'
        let mark = self.members.len();
        self.ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Value::Object(&[]));
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                return Err(self.err("expected a string key"));
            }
            let key = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                return Err(self.err("expected ':'"));
            }
            self.pos += 1;
            self.ws();
            let v = self.value()?;
            self.members.push((key, v));
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.err("expected ',' or '}'")),
            }
        }
        self.depth -= 1;
        Ok(Value::Object(self.arena.members(&mut self.members, mark)))
    }

    fn array(&mut self) -> Result<Value<'a>, ParseError> {
        self.enter()?;
        self.pos += 1; // '['
        let mark = self.items.len();
        self.ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Value::Array(&[]));
        }
        loop {
            self.ws();
            let v = self.value()?;
            self.items.push(v);
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.err("expected ',' or ']'")),
            }
        }
        self.depth -= 1;
        Ok(Value::Array(self.arena.items(&mut self.items, mark)))
    }

    fn number(&mut self) -> Result<Value<'a>, ParseError> {
        let b = self.b;
        let start = self.pos;
        let mut i = start;
        let neg = b.get(i) == Some(&b'-');
        i += neg as usize;
        // Up to 19 significant digits go into an integer mantissa; a longer literal turns off
        // the fast path below and goes to the standard library's exact parser.
        let (mut mant, mut sig, mut exp10, mut long) = (0u64, 0u32, 0i32, false);
        match b.get(i) {
            Some(b'0') => i += 1,
            Some(b'1'..=b'9') => {
                while let Some(&d @ b'0'..=b'9') = b.get(i) {
                    if sig < 19 {
                        mant = mant * 10 + (d - b'0') as u64;
                        sig += 1;
                    } else {
                        long = true;
                    }
                    i += 1;
                }
            }
            _ => {
                self.pos = i;
                return Err(self.err("invalid number"));
            }
        }
        let mut is_integer = true;
        if b.get(i) == Some(&b'.') {
            is_integer = false;
            i += 1;
            if !matches!(b.get(i), Some(b'0'..=b'9')) {
                self.pos = i;
                return Err(self.err("expected a digit after '.'"));
            }
            while let Some(&d @ b'0'..=b'9') = b.get(i) {
                if sig < 19 {
                    mant = mant * 10 + (d - b'0') as u64;
                    sig += (mant != 0) as u32; // leading zeros of 0.000123 are not significant
                    exp10 -= 1;
                } else {
                    long = true;
                }
                i += 1;
            }
        }
        if let Some(b'e' | b'E') = b.get(i) {
            is_integer = false;
            i += 1;
            let eneg = b.get(i) == Some(&b'-');
            if matches!(b.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            if !matches!(b.get(i), Some(b'0'..=b'9')) {
                self.pos = i;
                return Err(self.err("expected a digit in the exponent"));
            }
            let mut e = 0i32;
            while let Some(&d @ b'0'..=b'9') = b.get(i) {
                e = e.saturating_mul(10).saturating_add((d - b'0') as i32);
                i += 1;
            }
            exp10 = exp10.saturating_add(if eneg { -e } else { e });
        }
        self.pos = i;
        let digits = if long { 20 } else { sig };
        // Clinger's fast path: a mantissa below 2^53 times an exact power of ten (|e| <= 22)
        // is correctly rounded by one IEEE multiply or divide. That covers nearly every number
        // in a glTF file; anything else goes through the standard library's exact parser.
        const POW10: [f64; 23] = [
            1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
            1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
        ];
        let value = if digits <= 19 && mant < (1u64 << 53) && (-22..=22).contains(&exp10) {
            let m = mant as f64;
            let v = if exp10 >= 0 { m * POW10[exp10 as usize] } else { m / POW10[(-exp10) as usize] };
            if neg { -v } else { v }
        } else {
            self.src[start..self.pos].parse().map_err(|_| self.err("invalid number"))?
        };
        // A literal like 1e400 overflows to infinity. It is still valid JSON; the glTF rules
        // report it as VALUE_NOT_IN_RANGE where the value is read, like the Khronos validator.
        Ok(Value::Number(Number { value, is_integer }))
    }


    /// Fast path: no backslash before the closing quote means we can borrow the slice.
    fn string(&mut self) -> Result<Cow<'a, str>, ParseError> {
        self.pos += 1; // opening quote
        let start = self.pos;
        // Skip 8 bytes at a time while none of them is '"', a backslash or a control character
        // (SWAR: each test sets the high bit of every byte lane that matches).
        const LO: u64 = 0x0101_0101_0101_0101;
        const HI: u64 = 0x8080_8080_8080_8080;
        while let Some(chunk) = self.b.get(self.pos..self.pos + 8) {
            let w = u64::from_le_bytes(chunk.try_into().unwrap());
            let zero = |x: u64| x.wrapping_sub(LO) & !x & HI;
            let quote = zero(w ^ (LO * b'"' as u64));
            let slash = zero(w ^ (LO * b'\\' as u64));
            let ctrl = w.wrapping_sub(LO * 0x20) & !w & HI; // some byte < 0x20
            if quote | slash | ctrl != 0 {
                break;
            }
            self.pos += 8;
        }
        loop {
            match self.peek() {
                Some(b'"') => {
                    let s = &self.src[start..self.pos];
                    self.pos += 1;
                    return Ok(Cow::Borrowed(s));
                }
                Some(b'\\') => break,
                Some(c) if c < 0x20 => return Err(self.err("control character in string")),
                Some(_) => self.pos += 1,
                None => return Err(self.err("unterminated string")),
            }
        }
        // Slow path: copy what we have, then decode escapes.
        let mut out = String::from(&self.src[start..self.pos]);
        loop {
            match self.peek() {
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(Cow::Owned(out));
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let c = match self.peek() {
                        Some(b'"') => '"',
                        Some(b'\\') => '\\',
                        Some(b'/') => '/',
                        Some(b'b') => '\u{8}',
                        Some(b'f') => '\u{c}',
                        Some(b'n') => '\n',
                        Some(b'r') => '\r',
                        Some(b't') => '\t',
                        Some(b'u') => {
                            self.pos += 1;
                            let c = self.unicode_escape()?;
                            out.push(c);
                            continue;
                        }
                        _ => return Err(self.err("invalid escape")),
                    };
                    out.push(c);
                    self.pos += 1;
                }
                Some(c) if c < 0x20 => return Err(self.err("control character in string")),
                Some(_) => {
                    // Copy one whole UTF-8 character (input is a valid &str).
                    let ch = self.src[self.pos..].chars().next().unwrap();
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
                None => return Err(self.err("unterminated string")),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, ParseError> {
        let h = self
            .b
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| self.err("short \\u escape"))?;
        let mut v = 0u32;
        for &c in h {
            v = v * 16
                + (c as char)
                    .to_digit(16)
                    .ok_or_else(|| self.err("invalid \\u escape"))?;
        }
        self.pos += 4;
        Ok(v)
    }

    fn unicode_escape(&mut self) -> Result<char, ParseError> {
        let hi = self.hex4()?;
        if (0xD800..0xDC00).contains(&hi) {
            // A high surrogate must be followed by \uDC00..\uDFFF.
            if self.b[self.pos..].starts_with(b"\\u") {
                self.pos += 2;
                let lo = self.hex4()?;
                if (0xDC00..0xE000).contains(&lo) {
                    let c = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                    return char::from_u32(c).ok_or_else(|| self.err("invalid surrogate pair"));
                }
            }
            return Err(self.err("unpaired surrogate"));
        }
        char::from_u32(hi).ok_or_else(|| self.err("unpaired surrogate"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests parse many small inputs; leaking them keeps the assertions short.
    fn parse(src: &str) -> Result<Value<'static>, ParseError> {
        let src: &'static str = Box::leak(src.to_string().into_boxed_str());
        super::parse(src, Box::leak(Box::default()))
    }

    #[test]
    fn parses_and_borrows() {
        let src = r#"{"a":[1,2.5,-3e2,true,null],"b":"plain","c":"esc\n\u00e9\ud83d\ude00"}"#;
        let v = parse(src).unwrap();
        assert!(matches!(
            v.get("b"),
            Some(Value::String(Cow::Borrowed("plain")))
        ));
        assert_eq!(v.get("c").unwrap().as_str(), Some("esc\né😀"));
        let a = v.get("a").unwrap().as_array().unwrap();
        assert_eq!(a[0].as_uint(), Some(1));
        assert_eq!(a[1].as_uint(), None);
        assert_eq!(parse("3.0").unwrap().as_uint(), Some(3));
        let words = ["", "a", "ab", "abc", "abcd", "abce", "bufferView", "bufferViex", "byteOffset", "componentType", "KHR_materials_unlit", "KHR_materials_unlix"];
        for x in words {
            for y in words {
                assert_eq!(key_eq(x, y), x == y, "{x} {y}");
            }
        }
        // The fast number path must agree bit for bit with the standard library.
        for t in ["0.1", "-0.0", "123456.789e-3", "1e22", "1e23", "0.30000000000000004", "9007199254740993",
                  "1.7976931348623157e308", "5e-324", "0.000001234", "-12.5E+2", "12345678901234567890123"] {
            let got = parse(t).unwrap().as_f64().unwrap();
            assert_eq!(got.to_bits(), t.parse::<f64>().unwrap().to_bits(), "{t}");
        }
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        // Miri runs this a few hundred times slower; a short run still covers the code.
        for _ in 0..if cfg!(miri) { 300 } else { 200_000 } {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let digits = (x % 18 + 1) as usize;
            let m = (x >> 8) % 10u64.pow(digits as u32);
            let s = m.to_string();
            let cut = (x >> 40) as usize % (s.len() + 1);
            let e = ((x >> 50) % 60) as i32 - 30;
            let t = format!("{}{}.{}e{e}", if x & 1 == 1 { "-" } else { "" }, s[..cut].trim_start_matches('0').to_string().chars().next().map_or("0".to_string(), |_| s[..cut].trim_start_matches('0').to_string()), if cut == s.len() { "0" } else { &s[cut..] });
            let got = parse(&t).unwrap().as_f64().unwrap();
            assert_eq!(got.to_bits(), t.parse::<f64>().unwrap().to_bits(), "{t}");
        }
        assert_eq!(a[2].as_f64(), Some(-300.0));
    }

    #[test]
    fn rejects_bad_json() {
        for bad in [
            "",
            "{",
            "[1,]",
            "{\"a\" 1}",
            "01",
            "1.",
            "\"\\x\"",
            "nul",
            "[1] x",
            "\"\u{1}\"",
        ] {
            assert!(parse(bad).is_err(), "should reject {bad:?}");
        }
        let deep = "[".repeat(MAX_DEPTH + 1);
        assert!(parse(&deep).is_err());
    }
}
