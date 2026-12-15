//! Image header decoding, ported from the Khronos validator's `image_decoder.dart` so that
//! nitpick reports the same image issues: format, size, color info, animation, pixel shape.
//! Only headers are read; pixel data is never decoded.

/// What the header says about an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
    /// Custom color primaries or transfer (ICC profile, odd gamma or chromaticities),
    /// animation, or non-square pixels: things glTF says a viewer can ignore.
    pub unsupported_features: bool,
    /// Bits per channel, and the pixel layout (`rgb`, `rgba`, `luminance`, `luminance-alpha`)
    /// when the header says. For the `resources` list of the report.
    pub bits: u8,
    pub format: Option<&'static str>,
    /// `srgb` or `custom`; None when the format carries no such information (JPEG).
    pub primaries: Option<&'static str>,
    /// `linear`, `srgb` or `custom`.
    pub transfer: Option<&'static str>,
}

/// Why a header could not be read, in Khronos's three categories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// IMAGE_UNRECOGNIZED_FORMAT
    Unrecognized,
    /// IMAGE_UNEXPECTED_EOS
    Eos,
    /// IMAGE_DATA_INVALID, with Khronos's message.
    Invalid(&'static str),
}

/// The format from the first bytes. Khronos needs at least 14 bytes before it guesses.
pub fn detect(b: &[u8]) -> Option<&'static str> {
    if b.len() < 14 {
        return None;
    }
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(b"RIFF") && &b[8..14] == b"WEBPVP" {
        Some("image/webp")
    } else if b.starts_with(b"\xABKTX 20\xBB\r\n\x1a\n") {
        Some("image/ktx2")
    } else {
        None
    }
}

/// Reads the header. KTX2 is detected but, as in Khronos, not decoded: it reports
/// an unrecognized format.
pub fn decode(b: &[u8]) -> Result<Info, Error> {
    match detect(b) {
        Some("image/jpeg") => jpeg(b),
        Some("image/png") => png(b),
        Some("image/webp") => webp(b),
        _ => Err(Error::Unrecognized),
    }
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn jpeg(b: &[u8]) -> Result<Info, Error> {
    let is_sof = |m: u8| (m & 0xF0 == 0xC0 && !matches!(m, 0xC4 | 0xC8 | 0xCC)) || m == 0xDE;
    let has_segment = |m: u8| !(m == 0x01 || m & 0xF8 == 0xD0 || m == 0xD8 || m == 0xD9 || m == 0xFF);
    let mut i = 0;
    if b[0] != 0xFF {
        return Err(Error::Invalid("Invalid start of file."));
    }
    i += 1;
    loop {
        // Marker bytes: skip everything without a segment (fill bytes, SOI, RST, ...).
        let ty = loop {
            let m = *b.get(i).ok_or(Error::Eos)?;
            i += 1;
            if has_segment(m) {
                break m;
            }
        };
        let (hi, lo) = (*b.get(i).ok_or(Error::Eos)?, *b.get(i + 1).ok_or(Error::Eos)?);
        i += 2;
        let len = usize::from(hi) << 8 | usize::from(lo);
        if len < 2 {
            return Err(Error::Invalid("Invalid JPEG marker segment length."));
        }
        let body = b.get(i..i + len - 2).ok_or(Error::Eos)?;
        if is_sof(ty) {
            if body.len() < 6 {
                return Err(Error::Invalid("Invalid JPEG marker segment length."));
            }
            if !matches!(body[5], 1 | 3) {
                return Err(Error::Invalid("Invalid number of JPEG color channels."));
            }
            return Ok(Info {
                mime: "image/jpeg",
                height: u32::from(body[1]) << 8 | u32::from(body[2]),
                width: u32::from(body[3]) << 8 | u32::from(body[4]),
                unsupported_features: false,
                bits: body[0],
                format: Some(if body[5] == 3 { "rgb" } else { "luminance" }),
                primaries: None,
                transfer: None,
            });
        }
        i += len - 2;
        // After a segment the decoder expects the next marker without checking for 0xFF,
        // exactly like Khronos (it treats the next byte as part of the marker state).
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Color {
    Unknown,
    Srgb,
    Linear,
    Custom,
}

fn png(b: &[u8]) -> Result<Info, Error> {
    const WRONG: Error = Error::Invalid("Wrong chunk length.");
    let (mut transfer, mut primaries) = (Color::Unknown, Color::Unknown);
    let (mut header, mut non_square, mut has_trns) = (None::<&[u8]>, false, false);
    let mut i = 8;
    loop {
        let head = b.get(i..i + 8).ok_or(Error::Eos)?;
        let len = be32(head, 0) as usize;
        let ty = &head[4..8];
        i += 8;
        let need = match ty {
            b"IHDR" => Some(13),
            b"cHRM" => Some(32),
            b"sRGB" => Some(1),
            b"pHYs" => Some(9),
            b"gAMA" => Some(4),
            _ => None,
        };
        if need.is_some_and(|n| n != len) {
            return Err(WRONG);
        }
        match ty {
            b"iCCP" => {
                transfer = Color::Custom;
                primaries = Color::Custom;
            }
            b"IDAT" => {
                let h = header.ok_or(Error::Invalid("PNG header not found."))?;
                if primaries == Color::Unknown {
                    primaries = Color::Srgb;
                }
                if transfer == Color::Unknown {
                    transfer = Color::Srgb;
                }
                let name = |c: Color| match c {
                    Color::Linear => "linear",
                    Color::Custom => "custom",
                    _ => "srgb",
                };
                return Ok(Info {
                    mime: "image/png",
                    width: be32(h, 0),
                    height: be32(h, 4),
                    unsupported_features: primaries == Color::Custom
                        || transfer == Color::Custom
                        || non_square,
                    bits: h[8],
                    // Colour type: 0 grey, 2 truecolour, 3 indexed, 4 grey + alpha, 6 RGBA.
                    format: match h[9] {
                        0 => Some(if has_trns { "luminance-alpha" } else { "luminance" }),
                        2 | 3 => Some(if has_trns { "rgba" } else { "rgb" }),
                        4 => Some("luminance-alpha"),
                        6 => Some("rgba"),
                        _ => None,
                    },
                    primaries: Some(name(primaries)),
                    transfer: Some(name(transfer)),
                });
            }
            _ => {}
        }
        let data = b.get(i..i + len).ok_or(Error::Eos)?;
        match ty {
            b"IHDR" => header = Some(data),
            b"sRGB" => {
                transfer = Color::Srgb;
                primaries = Color::Srgb;
            }
            b"cHRM" if primaries == Color::Unknown => {
                const SRGB: [u32; 8] = [31270, 32900, 64000, 33000, 30000, 60000, 15000, 6000];
                let same = (0..8).all(|k| be32(data, k * 4) == SRGB[k]);
                primaries = if same { Color::Srgb } else { Color::Custom };
            }
            b"gAMA" if transfer == Color::Unknown => {
                transfer = match be32(data, 0) {
                    45455 => Color::Srgb,
                    100000 => Color::Linear,
                    _ => Color::Custom,
                };
            }
            b"pHYs" => non_square |= be32(data, 0) != be32(data, 4),
            b"tRNS" => has_trns = true,
            _ => {}
        }
        // Data, then the 4-byte CRC.
        i += len;
        b.get(i..i + 4).ok_or(Error::Eos)?;
        i += 4;
    }
}

fn webp(b: &[u8]) -> Result<Info, Error> {
    // Khronos waits for 30 header bytes (25 for VP8L) before deciding.
    // `detect` only guarantees 14 bytes, so the byte that tells VP8L apart may be missing.
    let need = if b.get(15) == Some(&0x4C) { 25 } else { 30 };
    if b.len() < need {
        return Err(Error::Eos);
    }
    let wrong = Error::Invalid("Wrong WebP header.");
    if &b[0..4] != b"RIFF" || &b[8..12] != b"WEBP" {
        return Err(wrong);
    }
    let (width, height, custom, anim, alpha) = match &b[12..16] {
        b"VP8 " => (
            u32::from(u16::from_le_bytes([b[26], b[27]]) & 0x3FFF),
            u32::from(u16::from_le_bytes([b[28], b[29]]) & 0x3FFF),
            false,
            false,
            false,
        ),
        b"VP8L" => (
            1 + (u32::from(b[21]) | (u32::from(b[22] & 0x3F) << 8)),
            1 + ((u32::from(b[22]) >> 6) | (u32::from(b[23]) << 2) | (u32::from(b[24] & 0xF) << 10)),
            false,
            false,
            b[24] & 0x10 != 0,
        ),
        b"VP8X" => (
            1 + (u32::from(b[24]) | u32::from(b[25]) << 8 | u32::from(b[26]) << 16),
            1 + (u32::from(b[27]) | u32::from(b[28]) << 8 | u32::from(b[29]) << 16),
            b[20] & 0x20 != 0,
            b[20] & 2 != 0,
            b[20] & 0x10 != 0,
        ),
        _ => return Err(wrong),
    };
    Ok(Info {
        mime: "image/webp",
        width,
        height,
        unsupported_features: custom || anim,
        bits: 8,
        format: Some(if alpha { "rgba" } else { "rgb" }),
        primaries: Some(if custom { "custom" } else { "srgb" }),
        transfer: Some(if custom { "custom" } else { "srgb" }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_with(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        for (ty, data) in chunks {
            v.extend((data.len() as u32).to_be_bytes());
            v.extend(*ty);
            v.extend(data);
            v.extend([0; 4]);
        }
        v
    }

    fn ihdr(w: u32, h: u32) -> Vec<u8> {
        let mut d = w.to_be_bytes().to_vec();
        d.extend(h.to_be_bytes());
        d.extend([8, 6, 0, 0, 0]);
        d
    }

    #[test]
    fn png_headers() {
        let ok = png_with(&[(b"IHDR", ihdr(4, 2)), (b"IDAT", vec![])]);
        assert_eq!(
            decode(&ok),
            Ok(Info { mime: "image/png", width: 4, height: 2, unsupported_features: false, bits: 8, format: Some("rgba"), primaries: Some("srgb"), transfer: Some("srgb") })
        );
        let gamma = png_with(&[(b"IHDR", ihdr(4, 2)), (b"gAMA", 22000u32.to_be_bytes().to_vec()), (b"IDAT", vec![])]);
        assert!(decode(&gamma).unwrap().unsupported_features);
        let srgb_wins = png_with(&[(b"IHDR", ihdr(4, 2)), (b"sRGB", vec![0]), (b"gAMA", 22000u32.to_be_bytes().to_vec()), (b"IDAT", vec![])]);
        assert!(!decode(&srgb_wins).unwrap().unsupported_features);
        let cut = &ok[..ok.len() - 14];
        assert_eq!(decode(cut), Err(Error::Eos));
        let bad = png_with(&[(b"IHDR", vec![0; 12]), (b"IDAT", vec![])]);
        assert_eq!(decode(&bad), Err(Error::Invalid("Wrong chunk length.")));
    }

    #[test]
    fn jpeg_headers() {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 8, 8, 0, 3, 0, 5, 3];
        assert_eq!(decode(&j).unwrap().width, 5);
        assert_eq!(decode(&j).unwrap().height, 3);
        j[11] = 1;
        assert_eq!(decode(&j), Err(Error::Invalid("Invalid JPEG marker segment length.")));
    }
}
