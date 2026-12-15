//! `data:` URIs (with a small base64 decoder) and percent-decoding.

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

/// Khronos's INVALID_URI message. It quotes the Dart runtime's `FormatException`, so the
/// common failures of Dart's URI parser are reproduced here: an empty or malformed scheme, a
/// `data:` URI whose parameters are malformed, and a bad character in a base64 payload. Other
/// cases get the message without parser output.
pub fn invalid_message(uri: &str) -> String {
    match dart_error(uri) {
        Some((what, at)) => format!("Invalid URI '{uri}'. Parser output:\n{}", format_exception(what, uri, at)),
        None => format!("Invalid URI '{uri}'."),
    }
}

/// What Dart's `Uri.parse` complains about, and at which byte.
fn dart_error(uri: &str) -> Option<(&'static str, usize)> {
    let b = uri.as_bytes();
    if let Some(rest) = uri.strip_prefix("data:") {
        // `UriData._parse`: a media type, then `;name=value` parameters, then `,` and the data.
        let r = rest.as_bytes();
        let (mut i, mut slash) = (0, None);
        while i < r.len() && r[i] != b',' && r[i] != b';' {
            if r[i] == b'/' {
                if slash.is_some() {
                    return Some(("Invalid MIME type", 5 + i));
                }
                slash = Some(i);
            }
            i += 1;
        }
        if slash.is_none() && i > 0 {
            return Some(("Invalid MIME type", 5 + i));
        }
        let mut base64 = false;
        while r.get(i) != Some(&b',') {
            let separator = i;
            i += 1;
            let mut equals = false;
            while i < r.len() && r[i] != b';' && r[i] != b',' {
                equals |= r[i] == b'=';
                i += 1;
            }
            if !equals {
                // Only a final ";base64" may come without a value.
                if r.get(i) != Some(&b',') || &r[(separator + 1).min(r.len())..i.min(r.len())] != b"base64" {
                    return Some(("Expecting '='", 5 + i));
                }
                base64 = true;
                break;
            }
        }
        if base64 {
            let payload = &r[i + 1..];
            let bad = payload.iter().position(|c| !(c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'=' | b'%')));
            return bad.map(|k| ("Invalid base64 data", 5 + i + 1 + k));
        }
        return None;
    }
    let end = uri.find(['/', '?', '#']).unwrap_or(uri.len());
    let colon = uri[..end].find(':')?;
    if colon == 0 {
        return Some(("Invalid empty scheme", 0));
    }
    if !b[0].is_ascii_alphabetic() {
        return Some(("Scheme not starting with alphabetic character", 0));
    }
    (1..colon)
        .find(|&k| !(b[k].is_ascii_alphanumeric() || matches!(b[k], b'+' | b'-' | b'.')))
        .map(|k| ("Illegal scheme character", k))
}

/// Dart's `FormatException.toString()` for a one-line source: the message, the position, the
/// source (a 78-character window of it when long) and a caret under the offending character.
fn format_exception(what: &str, source: &str, at: usize) -> String {
    if at > source.len() {
        // Dart drops an offset past the end and prints the source, shortened, without a caret.
        return match source.char_indices().nth(78) {
            Some(_) => format!("FormatException: {what}\n{}...", source.chars().take(75).collect::<String>()),
            None => format!("FormatException: {what}\n{source}"),
        };
    }
    let (mut start, mut end, mut prefix, mut postfix) = (0, source.len(), "", "");
    if source.len() > 78 {
        if at < 75 {
            end = 75;
            postfix = "...";
        } else if source.len() - at < 75 {
            start = source.len() - 75;
            prefix = "...";
        } else {
            start = at - 36;
            end = at + 36;
            prefix = "...";
            postfix = "...";
        }
    }
    // The window is cut on bytes; a URI that reached this point is ASCII up to `at` in the
    // cases above, but stay safe on multi-byte text.
    let slice = source.get(start..end).unwrap_or(source);
    let mark = at - start + prefix.len();
    format!("FormatException: {what} (at character {})\n{prefix}{slice}{postfix}\n{}^", at + 1, " ".repeat(mark))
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
