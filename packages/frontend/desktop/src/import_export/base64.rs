use anyhow::{Result, bail, ensure};

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(super) fn encoded_length(bytes: usize) -> usize {
    bytes.div_ceil(3).saturating_mul(4)
}

pub(super) fn encode(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(encoded_length(bytes.len()));
    for group in bytes.chunks(3) {
        let first = group[0];
        let second = group.get(1).copied().unwrap_or_default();
        let third = group.get(2).copied().unwrap_or_default();
        let digit = |bits| char::from(ALPHABET[usize::from(bits)]);
        encoded.push(digit(first >> 2));
        encoded.push(digit((first << 4 | second >> 4) & 63));
        encoded.push(if group.len() > 1 {
            digit((second << 2 | third >> 6) & 63)
        } else {
            '='
        });
        encoded.push(if group.len() > 2 {
            digit(third & 63)
        } else {
            '='
        });
    }
    encoded
}

fn digit(byte: u8) -> Result<u8> {
    Ok(match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => bail!("The snapshot contains invalid Base64."),
    })
}

pub(super) fn decode(encoded: &str) -> Result<Vec<u8>> {
    ensure!(
        encoded.len().is_multiple_of(4),
        "The snapshot contains invalid Base64."
    );
    let mut decoded = Vec::with_capacity(encoded.len() / 4 * 3);
    let mut groups = encoded.as_bytes().chunks_exact(4).peekable();
    while let Some(group) = groups.next() {
        let a = digit(group[0])?;
        let b = digit(group[1])?;
        decoded.push(a << 2 | b >> 4);
        match (group[2], group[3]) {
            (b'=', b'=') if groups.peek().is_none() && b & 15 == 0 => {}
            (c, b'=') if groups.peek().is_none() => {
                let c = digit(c)?;
                ensure!(c & 3 == 0, "The snapshot contains invalid Base64.");
                decoded.push(b << 4 | c >> 2);
            }
            (c, d) => {
                let c = digit(c)?;
                decoded.push(b << 4 | c >> 2);
                decoded.push(c << 6 | digit(d)?);
            }
        }
    }
    Ok(decoded)
}
