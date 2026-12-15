//! GLB container: a 12-byte header, then a JSON chunk and an optional BIN chunk.
//!
//! Offsets in reported issues follow a streaming reader, like the Khronos validator: a problem
//! is reported at the byte where it was detected.

use crate::report::Sink;

const MAGIC: u32 = 0x4654_6C67; // "glTF"
const CHUNK_JSON: u32 = 0x4E4F_534A; // "JSON"
const CHUNK_BIN: u32 = 0x004E_4942; // "BIN\0"

pub struct Glb<'d> {
    pub json: &'d [u8],
    pub bin: Option<&'d [u8]>,
}

fn u32_at(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(d[at..at + 4].try_into().unwrap())
}

/// Returns `None` when there is no usable JSON chunk.
pub fn parse<'d>(d: &'d [u8], sink: &mut Sink) -> Option<Glb<'d>> {
    let len = d.len();
    if len < 12 {
        sink.error(
            "GLB_UNEXPECTED_END_OF_HEADER",
            len.to_string(),
            "Unexpected end of header.",
        );
        return None;
    }
    let magic = u32_at(d, 0);
    if magic != MAGIC {
        sink.error(
            "GLB_INVALID_MAGIC",
            "0",
            format!("Invalid GLB magic value ({magic})."),
        );
        return None;
    }
    let version = u32_at(d, 4);
    if version != 2 {
        sink.error(
            "GLB_INVALID_VERSION",
            "4",
            format!("Invalid GLB version value {version}."),
        );
        return None;
    }
    let total = u32_at(d, 8) as usize;
    if total <= 12 {
        sink.error(
            "GLB_LENGTH_TOO_SMALL",
            "8",
            format!("Declared GLB length ({total}) is too small."),
        );
    }

    let (mut json, mut bin): (Option<&[u8]>, Option<&[u8]>) = (None, None);
    let (mut seen_json, mut seen_bin) = (false, false);
    let mut pos = 12;
    let mut index = 0;
    let mut truncated = false;
    loop {
        if pos == total && pos < len {
            sink.warn(
                "GLB_EXTRA_DATA",
                pos.to_string(),
                "Extra data after the end of GLB stream.",
            );
            break;
        }
        if pos >= len {
            break;
        }
        if pos + 8 > len {
            sink.error(
                "GLB_UNEXPECTED_END_OF_CHUNK_HEADER",
                len.to_string(),
                "Unexpected end of chunk header.",
            );
            truncated = true;
            break;
        }
        let header = pos;
        let at = header.to_string();
        let chunk_len = u32_at(d, pos) as usize;
        let ty = u32_at(d, pos + 4);
        pos += 8;
        if !chunk_len.is_multiple_of(4) {
            sink.error(
                "GLB_CHUNK_LENGTH_UNALIGNED",
                at.clone(),
                format!("Length of {ty:#010x} chunk is not aligned to 4-byte boundaries."),
            );
        }
        // Compared in u64: on wasm32 `pos + chunk_len` can wrap around usize.
        if pos as u64 + chunk_len as u64 > total as u64 {
            sink.error(
                "GLB_CHUNK_TOO_BIG",
                at.clone(),
                format!("Chunk ({ty:#010x}) length ({chunk_len}) does not fit total GLB length."),
            );
        }
        if index == 0 && ty != CHUNK_JSON {
            sink.error(
                "GLB_UNEXPECTED_FIRST_CHUNK",
                at.clone(),
                format!("First chunk must be of JSON type. Found {ty:#010x} instead."),
            );
        }
        let Some(end) = pos.checked_add(chunk_len).filter(|&e| e <= len) else {
            sink.error(
                "GLB_UNEXPECTED_END_OF_CHUNK_DATA",
                len.to_string(),
                "Unexpected end of chunk data.",
            );
            truncated = true;
            break;
        };
        let body = &d[pos..end];
        match ty {
            CHUNK_JSON => {
                if chunk_len == 0 {
                    sink.error(
                        "GLB_EMPTY_CHUNK",
                        at.clone(),
                        "Chunk (0x4e4f534a) cannot have zero length.",
                    );
                }
                if seen_json {
                    sink.error(
                        "GLB_DUPLICATE_CHUNK",
                        at,
                        "Chunk of type 0x4e4f534a has already been used.",
                    );
                } else {
                    seen_json = true;
                    // Khronos streams chunks: an empty JSON chunk reaches its parser (and gives
                    // INVALID_JSON) only when more bytes follow it in the file.
                    json = (chunk_len > 0 || end < len).then_some(body);
                }
            }
            CHUNK_BIN => {
                if chunk_len == 0 {
                    sink.info(
                        "GLB_EMPTY_BIN_CHUNK",
                        at.clone(),
                        "Empty BIN chunk should be omitted.",
                    );
                }
                if seen_bin {
                    sink.error(
                        "GLB_DUPLICATE_CHUNK",
                        at,
                        "Chunk of type 0x004e4942 has already been used.",
                    );
                } else if index > 1 {
                    sink.error(
                        "GLB_UNEXPECTED_BIN_CHUNK",
                        at,
                        "BIN chunk must be the second chunk.",
                    );
                    // Khronos still uses the data of a misplaced BIN chunk.
                    seen_bin = true;
                    bin = (chunk_len > 0).then_some(body);
                } else {
                    seen_bin = true;
                    bin = (chunk_len > 0).then_some(body);
                }
            }
            other => sink.warn(
                "GLB_UNKNOWN_CHUNK_TYPE",
                at,
                format!("Unknown GLB chunk type: {other:#010x}."),
            ),
        }
        pos = end;
        index += 1;
    }
    if !truncated && total != pos {
        sink.error(
            "GLB_LENGTH_MISMATCH",
            pos.to_string(),
            format!("Declared length ({total}) does not match GLB length ({pos})."),
        );
    }
    json.map(|json| Glb { json, bin })
}
