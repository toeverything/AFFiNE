use base64::{Engine as _, engine::general_purpose::URL_SAFE};
use sha2::{Digest, Sha256};

/// Compute the canonical content-addressed blob key of `bytes`: the SHA-256 digest in padded
/// base64url, 44 characters with one trailing `=`. This is the key that `sha()` of BlockSuite
/// `0.27.5` (`blocksuite/framework/global/src/utils/crypto.ts`) writes.
pub fn compute_blob_key(bytes: &[u8]) -> String {
    URL_SAFE.encode(Sha256::digest(bytes))
}

/// Check a blob key against the SHA-256 digest of `bytes`. The key can be the padded 44-character
/// base64url form, the 43-character unpadded base64url form that older native builds wrote, or the
/// 64-character hexadecimal form (case-insensitive).
pub fn matches_blob_sha256(key: &str, bytes: &[u8]) -> bool {
    let digest = Sha256::digest(bytes);
    match key.len() {
        64 => matches_sha256_hex(key, &digest),
        43 | 44 => {
            let canonical = URL_SAFE.encode(digest);
            key == canonical || canonical.strip_suffix('=') == Some(key)
        }
        _ => false,
    }
}

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn matches_sha256_hex(key: &str, digest: &[u8]) -> bool {
    let raw = key.as_bytes();
    if raw.len() != digest.len() * 2 {
        return false;
    }
    raw.chunks_exact(2)
        .zip(digest.iter().copied())
        .all(|(pair, expected)| {
            matches!(
                (decode_hex_nibble(pair[0]), decode_hex_nibble(pair[1])),
                (Some(hi), Some(lo)) if ((hi << 4) | lo) == expected
            )
        })
}

/// Compute the 64-character lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Inspect raw image bytes (PNG, GIF, JPEG, or WebP) and return `(width, height)` in pixels.
///
/// Pure in-memory header parser with zero external dependencies and full `wasm32` compatibility.
pub fn detect_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG: 8-byte signature + IHDR chunk (width at 16..20, height at 20..24, big-endian).
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    // GIF87a / GIF89a: width at 6..8, height at 8..10 (little-endian).
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    // WebP (RIFF....WEBP): VP8X extended header.
    if bytes.len() >= 30
        && &bytes[0..4] == b"RIFF"
        && &bytes[8..12] == b"WEBP"
        && &bytes[12..16] == b"VP8X"
    {
        let w =
            1 + (u32::from(bytes[24]) | (u32::from(bytes[25]) << 8) | (u32::from(bytes[26]) << 16));
        let h =
            1 + (u32::from(bytes[27]) | (u32::from(bytes[28]) << 8) | (u32::from(bytes[29]) << 16));
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    // JPEG: scan SOF0..SOF2 markers (`0xFF 0xC0..=0xC2`).
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 4 <= bytes.len() {
            if bytes[i] != 0xFF {
                break;
            }
            let marker = bytes[i + 1];
            i += 2;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(marker, 0xC0..=0xC2) && seg_len >= 7 {
                let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            i += seg_len;
        }
    }
    None
}

/// The document that authorizes a blob read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BlobSource {
    CurrentDoc {
        workspace_id: String,
        doc_id: String,
    },
    History {
        workspace_id: String,
        doc_id: String,
        timestamp_ms: i64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Version 1 of the blob key contract: the output of BlockSuite `0.27.5` `sha()` for each input.
    /// These keys are on disk and on the server. Never change them.
    const BLOB_KEY_CONTRACT_V1: [(&[u8], &str); 3] = [
        (b"", "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU="),
        (b"abc", "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0="),
        (
            b"hello world",
            "uU0nuZNNPgilLlLX2n2r-sSE7-N6U4DukIj3rOLvzek=",
        ),
    ];

    #[test]
    fn blob_keys_match_the_v1_contract_and_reads_accept_both_lengths() {
        for (bytes, key) in BLOB_KEY_CONTRACT_V1 {
            assert_eq!(compute_blob_key(bytes), key);
            assert_eq!(key.len(), 44);
            assert!(matches_blob_sha256(key, bytes), "{key}");
            assert!(matches_blob_sha256(&key[..43], bytes), "{key}");
        }
        let every_byte: Vec<u8> = (0..=255).collect();
        assert_eq!(
            compute_blob_key(&every_byte),
            "QK_y6dLYki5Hr9RkjmlnSXFYeF-9Hahw5xECZr-USIA="
        );
    }

    #[test]
    fn blob_sha256_accepts_base64url_and_hex_digests_only() {
        let bytes = b"abc";
        let b64 = "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0";
        let hex_lower = compute_sha256_hex(bytes);
        let hex_upper = hex_lower.to_ascii_uppercase();
        let hex_mixed: String = hex_lower
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i % 2 == 0 {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect();
        let mut wrong_hex = hex_lower.clone();
        wrong_hex.replace_range(0..1, "0");
        let mut non_hex = hex_lower.clone();
        non_hex.replace_range(0..1, "g");
        for (candidate, expected) in [
            (b64.to_string(), true),
            (format!("{b64}="), true),
            (format!("{b64}=="), false),
            (format!("{b64} "), false),
            (format!("../{b64}"), false),
            (b64.to_ascii_lowercase(), false),
            (format!("{}1=", &b64[..42]), false),
            (compute_blob_key(b"other bytes"), false),
            (hex_lower.clone(), true),
            (hex_upper, true),
            (hex_mixed, true),
            (hex_lower[..63].to_string(), false),
            (format!("{hex_lower}0"), false),
            (wrong_hex, false),
            (non_hex, false),
            (compute_sha256_hex(b"other bytes"), false),
        ] {
            assert_eq!(
                matches_blob_sha256(&candidate, bytes),
                expected,
                "{candidate}"
            );
        }
    }
}
