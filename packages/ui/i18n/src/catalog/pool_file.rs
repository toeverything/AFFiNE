//! The file form of one pool, which a host loads at run time.
//!
//! A pool file is `UIP1`, the 64-bit catalog ID (little endian), the byte length of the bit set
//! as a 32-bit number (little endian), the bit set, and the NUL-terminated texts.
//! `scripts/generate-i18n.mjs --pools-out <dir>` writes one file for each locale.

use std::fmt;

const MAGIC: &[u8; 4] = b"UIP1";
const HEADER: usize = MAGIC.len() + 8 + 4;

/// Why a catalog refused a pool file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PoolError {
    /// The file was made for another key list.
    WrongCatalog,
    /// The file is not a pool file, or its texts do not match its bit set.
    Malformed,
}

impl fmt::Display for PoolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::WrongCatalog => "the pool file belongs to another catalog",
            Self::Malformed => "the pool file is malformed",
        })
    }
}

impl std::error::Error for PoolError {}

/// Make the file form of a pool.
pub fn encode_pool(catalog_id: u64, text: &str, present: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + present.len() + text.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&catalog_id.to_le_bytes());
    out.extend_from_slice(
        &u32::try_from(present.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    out.extend_from_slice(present);
    out.extend_from_slice(text.as_bytes());
    out
}

/// Read a pool file of a catalog of `len` keys. Return its texts and its bit set.
pub(super) fn decode_pool(
    bytes: &[u8],
    catalog_id: u64,
    len: usize,
) -> Result<(Box<str>, Box<[u8]>), PoolError> {
    let header = bytes.get(..HEADER).ok_or(PoolError::Malformed)?;
    let (magic, rest) = header.split_at(MAGIC.len());
    let (id, present_len) = rest.split_at(8);
    if magic != MAGIC {
        return Err(PoolError::Malformed);
    }
    let id = u64::from_le_bytes(id.try_into().map_err(|_| PoolError::Malformed)?);
    if id != catalog_id {
        return Err(PoolError::WrongCatalog);
    }
    let present_len =
        u32::from_le_bytes(present_len.try_into().map_err(|_| PoolError::Malformed)?) as usize;
    if present_len != len.div_ceil(8) {
        return Err(PoolError::Malformed);
    }
    let present = bytes
        .get(HEADER..HEADER + present_len)
        .ok_or(PoolError::Malformed)?;
    let text =
        std::str::from_utf8(&bytes[HEADER + present_len..]).map_err(|_| PoolError::Malformed)?;
    let keys = (0..len)
        .filter(|&index| present[index / 8] & (1 << (index % 8)) != 0)
        .count();
    let spare_bits =
        (len..present_len * 8).any(|index| present[index / 8] & (1 << (index % 8)) != 0);
    let complete = text.is_empty() || text.ends_with('\0');
    if spare_bits || !complete || text.matches('\0').count() != keys {
        return Err(PoolError::Malformed);
    }
    Ok((text.into(), present.into()))
}
