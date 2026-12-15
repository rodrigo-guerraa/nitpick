//! `data:` URIs (with a small base64 decoder), percent-decoding and image header sniffing.

pub enum Uri<'u> {
    /// `data:<mime>;base64,<payload>`
    Data {
        mime: &'u str,
        bytes: Result<Vec<u8>, ()>,
    },
    /// A relative path, percent-decoded.
    Relative(String),
    /// Has a scheme such as `http:`; nitpick never fetches these.
    Absolute,
    /// Not a URI at all (e.g. `:` with an empty scheme).
    Invalid,
}

pub fn classify(uri: &str) -> Uri<'_> {
    if let Some(rest) = uri.strip_prefix("data:") {
        let (head, payload) = rest.split_once(',').unwrap_or((rest, ""));
        let mime = head.strip_suffix(";base64").unwrap_or(head);
        // RFC 2045 media type: token "/" token, nothing else (no stray ';').
        let token = |t: &str| {
            !t.is_empty()
                && t.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&c))
        };
        if !mime
            .split_once('/')
            .is_some_and(|(a, b)| token(a) && token(b))
        {
            return Uri::Invalid;
        }
        let bytes = if head.ends_with(";base64") {
            base64(payload)
        } else {
            Ok(percent_decode_bytes(payload)) // plain data URI: percent-encoded bytes
        };
        return Uri::Data { mime, bytes };
    }
    // RFC 3986 scheme: ALPHA *( ALPHA / DIGIT / "+" / "-" / "." ) ":"
    // A ':' before any '/', '?' or '#' starts a scheme, which must be valid.
    let first_sep = uri.find(['/', '?', '#']).unwrap_or(uri.len());
    if let Some(colon) = uri[..first_sep].find(':') {
        let scheme = &uri[..colon];
        let mut c = scheme.chars();
        let valid = c.next().is_some_and(|f| f.is_ascii_alphabetic())
            && c.all(|x| x.is_ascii_alphanumeric() || "+-.".contains(x));
        return if valid { Uri::Absolute } else { Uri::Invalid };
    }
    Uri::Relative(percent_decode(uri))
}

fn percent_decode(s: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(s)).into_owned()
}

fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Standard base64 (RFC 4648) with padding; rejects anything else.
/// The error carries no detail: every caller reports the same "invalid data URI" issue.
#[allow(clippy::result_unit_err)]
pub fn base64(s: &str) -> Result<Vec<u8>, ()> {
    const fn table() -> [u8; 256] {
        let mut t = [255u8; 256];
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut i = 0;
        while i < 64 {
            t[alphabet[i] as usize] = i as u8;
            i += 1;
        }
        t
    }
    // Built at compile time: the lookup table is baked into the binary.
    static T: [u8; 256] = table();

    let b = s.as_bytes();
    if !b.len().is_multiple_of(4) {
        return Err(());
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for (n, quad) in b.as_chunks::<4>().0.iter().enumerate() {
        let last = n == b.len() / 4 - 1;
        let pad = if last {
            quad.iter().rev().take_while(|&&c| c == b'=').count()
        } else {
            0
        };
        if pad > 2 {
            return Err(());
        }
        let mut v = 0u32;
        for &c in &quad[..4 - pad] {
            let d = T[c as usize];
            if d == 255 {
                return Err(());
            }
            v = v << 6 | d as u32;
        }
        v <<= 6 * pad as u32;
        let bytes = [(v >> 16) as u8, (v >> 8) as u8, v as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Ok(out)
}

pub struct ImageHeader {
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
}

/// Reads the format and size from the first bytes of a PNG or JPEG.
pub fn sniff_image(b: &[u8]) -> Option<ImageHeader> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        // IHDR is always the first chunk: width and height are big-endian at 16..24.
        let w = u32::from_be_bytes(b.get(16..20)?.try_into().ok()?);
        let h = u32::from_be_bytes(b.get(20..24)?.try_into().ok()?);
        return Some(ImageHeader {
            mime: "image/png",
            width: w,
            height: h,
        });
    }
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        // Walk JPEG segments to the first start-of-frame marker.
        let mut i = 2;
        while i + 9 < b.len() {
            if b[i] != 0xFF {
                return None;
            }
            let marker = b[i + 1];
            if marker == 0xFF {
                i += 1;
                continue;
            }
            let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
            let is_sof = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
            if is_sof {
                let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
                let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
                return Some(ImageHeader {
                    mime: "image/jpeg",
                    width: w,
                    height: h,
                });
            }
            i += 2 + len;
        }
        return Some(ImageHeader {
            mime: "image/jpeg",
            width: 0,
            height: 0,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        assert_eq!(base64("").unwrap(), b"");
        assert_eq!(base64("Zg==").unwrap(), b"f");
        assert_eq!(base64("Zm8=").unwrap(), b"fo");
        assert_eq!(base64("Zm9v").unwrap(), b"foo");
        assert_eq!(base64("Zm9vYmFy").unwrap(), b"foobar");
        assert!(base64("Zm9").is_err());
        assert!(base64("Z===").is_err());
        assert!(base64("Zm=v").is_err());
    }

    #[test]
    fn classifies_uris() {
        assert!(matches!(
            classify("data:application/octet-stream;base64,AAAA"),
            Uri::Data { bytes: Ok(_), .. }
        ));
        assert!(matches!(classify("https://x/y.bin"), Uri::Absolute));
        assert!(matches!(classify(":"), Uri::Invalid));
        assert!(matches!(classify("a/b:c.bin"), Uri::Relative(_)));
        match classify("my%20file.bin") {
            Uri::Relative(p) => assert_eq!(p, "my file.bin"),
            _ => panic!(),
        }
    }
}
