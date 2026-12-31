//! Pure-Rust bounded ZIP reader and writer shared by onboarding seeding and desktop import/export.

use std::{collections::HashSet, io::Write};

use flate2::{Compression, Decompress, FlushDecompress, Status, write::DeflateEncoder};

use crate::{ClientError, ClientResult};

pub const LOCAL: &[u8; 4] = b"PK\x03\x04";
const CENTRAL: &[u8; 4] = b"PK\x01\x02";
const END: &[u8; 4] = b"PK\x05\x06";
const DESCRIPTOR: &[u8; 4] = b"PK\x07\x08";
pub const MAX_ENTRIES: usize = 2048;
pub const MAX_TOTAL: usize = 128 * 1024 * 1024;
pub const MAX_ENTRY: usize = 64 * 1024 * 1024;
const COMPRESS_SAMPLE_BYTES: usize = 64 * 1024;
const UTF8: u16 = 1 << 11;
const HAS_DESCRIPTOR: u16 = 1 << 3;

#[derive(Clone, Copy)]
enum Method {
    Stored,
    Deflate,
}

struct ParsedEntry<'a> {
    path: &'a str,
    method: Method,
    crc: u32,
    size: usize,
    data: &'a [u8],
}

fn err(msg: impl Into<String>) -> ClientError {
    ClientError::Store(msg.into())
}

fn ensure(cond: bool, msg: &str) -> ClientResult<()> {
    if cond { Ok(()) } else { Err(err(msg)) }
}

fn field<const N: usize>(bytes: &[u8], at: usize) -> ClientResult<[u8; N]> {
    bytes
        .get(at..)
        .and_then(<[u8]>::first_chunk)
        .copied()
        .ok_or_else(|| err("The ZIP is truncated."))
}

fn u16_at(bytes: &[u8], at: usize) -> ClientResult<u16> {
    Ok(u16::from_le_bytes(field(bytes, at)?))
}

fn u32_at(bytes: &[u8], at: usize) -> ClientResult<u32> {
    Ok(u32::from_le_bytes(field(bytes, at)?))
}

fn path_key(path: &str) -> ClientResult<&str> {
    let name = path.strip_suffix('/').unwrap_or(path);
    ensure(
        !name.contains('\\')
            && !name.chars().any(char::is_control)
            && !name.split('/').any(|part| matches!(part, "" | "." | ".."))
            && !name.as_bytes().get(1).is_some_and(|c| *c == b':'),
        "The ZIP contains an invalid path.",
    )?;
    Ok(name)
}

pub fn read(bytes: &[u8]) -> ClientResult<Vec<(&str, Vec<u8>)>> {
    read_within(bytes, MAX_ENTRIES, MAX_TOTAL)
}

/// Read a ZIP of at most `max_entries` entries that expand to at most `max_total` bytes.
pub fn read_within(
    bytes: &[u8],
    max_entries: usize,
    max_total: usize,
) -> ClientResult<Vec<(&str, Vec<u8>)>> {
    ensure(bytes.len() <= MAX_ENTRY, "The ZIP file is too large.")?;
    let end = (bytes.len().saturating_sub(22 + usize::from(u16::MAX))
        ..=bytes.len().saturating_sub(22))
        .rev()
        .find_map(|offset| {
            let tail = bytes.get(offset..)?;
            (tail.starts_with(END) && tail.len() == 22 + usize::from(u16_at(tail, 20).ok()?))
                .then_some(offset)
        })
        .ok_or_else(|| err("The ZIP has no central directory."))?;
    let end_record = &bytes[end..];
    let start = u32_at(end_record, 16)? as usize;
    let count = usize::from(u16_at(end_record, 10)?);
    ensure(
        u32_at(end_record, 4)? == 0
            && usize::from(u16_at(end_record, 8)?) == count
            && count <= max_entries.min(MAX_ENTRIES)
            && start.checked_add(u32_at(end_record, 12)? as usize) == Some(end),
        "The ZIP central directory is invalid or exceeds its limits.",
    )?;
    let mut directory = &bytes[start..end];
    let local_area = &bytes[..start];
    let mut paths = HashSet::with_capacity(count);
    let mut ranges = Vec::with_capacity(count);
    let mut parsed = Vec::with_capacity(count);
    let mut remaining = max_total.min(MAX_TOTAL);
    for _ in 0..count {
        ensure(
            directory.starts_with(CENTRAL),
            "The ZIP directory is invalid.",
        )?;
        let flags = u16_at(directory, 8)?;
        let method = u16_at(directory, 10)?;
        let crc = u32_at(directory, 16)?;
        let compressed = u32_at(directory, 20)? as usize;
        let size = u32_at(directory, 24)? as usize;
        let name_len = usize::from(u16_at(directory, 28)?);
        let record_len = 46
            + name_len
            + usize::from(u16_at(directory, 30)?)
            + usize::from(u16_at(directory, 32)?);
        let attrs = u32_at(directory, 38)?;
        let offset = u32_at(directory, 42)? as usize;
        ensure(
            flags & !(UTF8 | HAS_DESCRIPTOR | 6) == 0
                && u16_at(directory, 34)? == 0
                && matches!(attrs >> 28, 0 | 4 | 8),
            "The ZIP contains an unsupported entry.",
        )?;
        ensure(
            size <= MAX_ENTRY && size <= remaining,
            "The ZIP expands beyond its limits.",
        )?;
        let name = directory
            .get(46..46 + name_len)
            .ok_or_else(|| err("The ZIP path is truncated."))?;
        let path = std::str::from_utf8(name).map_err(|_| err("The ZIP paths must use UTF-8."))?;
        ensure(
            paths.insert(path_key(path)?),
            "The ZIP contains a duplicate path.",
        )?;
        directory = directory
            .get(record_len..)
            .ok_or_else(|| err("The ZIP directory is truncated."))?;

        let local = local_area
            .get(offset..)
            .ok_or_else(|| err("The ZIP entry offset is invalid."))?;
        let data_start = 30 + name_len + usize::from(u16_at(local, 28)?);
        let data_end = data_start
            .checked_add(compressed)
            .ok_or_else(|| err("The ZIP entry is too large."))?;
        ensure(
            local.starts_with(LOCAL)
                && u16_at(local, 6)? == flags
                && u16_at(local, 8)? == method
                && usize::from(u16_at(local, 26)?) == name_len
                && local.get(30..30 + name_len) == Some(name),
            "The ZIP entry header does not match its directory.",
        )?;
        let data = local
            .get(data_start..data_end)
            .ok_or_else(|| err("The ZIP entry is truncated."))?;
        let kind = match method {
            0 if data.len() == size => Method::Stored,
            8 => Method::Deflate,
            _ => return Err(err("The ZIP compression method or size is invalid.")),
        };
        let sizes = (crc, compressed as u32, size as u32);
        let mut entry_end = data_end;
        if flags & HAS_DESCRIPTOR != 0 {
            let descriptor = &local[data_end..];
            let fields = descriptor.strip_prefix(DESCRIPTOR).unwrap_or(descriptor);
            ensure(
                size_fields(fields)? == sizes,
                "The ZIP data descriptor is invalid.",
            )?;
            entry_end += 12 + (descriptor.len() - fields.len());
        } else {
            ensure(
                size_fields(&local[14..])? == sizes,
                "The ZIP entry sizes do not match.",
            )?;
        }
        ranges.push((offset, offset + entry_end));
        remaining -= size;
        parsed.push(ParsedEntry {
            path,
            method: kind,
            crc,
            size,
            data,
        });
    }
    crate::sort_slice(&mut ranges);
    ensure(
        directory.is_empty() && ranges.windows(2).all(|pair| pair[0].1 <= pair[1].0),
        "The ZIP entry boundaries are invalid.",
    )?;
    let mut entries = Vec::with_capacity(parsed.len());
    for entry in parsed {
        let decoded = match entry.method {
            Method::Stored => entry.data.to_vec(),
            Method::Deflate => inflate(entry.data, entry.size)?,
        };
        ensure(
            crc32_ieee(&decoded) == entry.crc,
            "The ZIP entry checksum is invalid.",
        )?;
        entries.push((entry.path, decoded));
    }
    Ok(entries)
}

/// Returns the IEEE CRC-32 of `bytes` from a 64-byte half-byte table.
pub fn crc32_ieee(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 16] = [
        0x0000_0000,
        0x1DB7_1064,
        0x3B6E_20C8,
        0x26D9_30AC,
        0x76DC_4190,
        0x6B6B_51F4,
        0x4DB2_6158,
        0x5005_713C,
        0xEDB8_8320,
        0xF00F_9344,
        0xD6D6_A3E8,
        0xCB61_B38C,
        0x9B64_C2B0,
        0x86D3_D2D4,
        0xA00A_E278,
        0xBDBD_F21C,
    ];
    !bytes.iter().fold(!0, |crc, &byte| {
        let crc = (crc >> 4) ^ TABLE[((crc ^ u32::from(byte)) & 15) as usize];
        (crc >> 4) ^ TABLE[((crc ^ u32::from(byte >> 4)) & 15) as usize]
    })
}

fn inflate(mut input: &[u8], size: usize) -> ClientResult<Vec<u8>> {
    const CHUNK: usize = 64 * 1024;
    let mut out = Vec::with_capacity(input.len().min(CHUNK));
    let mut inflater = Decompress::new(false);
    let mut buffer = [0; CHUNK];
    loop {
        let before_in = inflater.total_in();
        let before_out = inflater.total_out();
        let limit = buffer.len().min(size - out.len() + 1);
        let status = inflater
            .decompress(input, &mut buffer[..limit], FlushDecompress::None)
            .map_err(|e| err(e.to_string()))?;
        let consumed = (inflater.total_in() - before_in) as usize;
        let written = (inflater.total_out() - before_out) as usize;
        ensure(
            written <= size - out.len(),
            "The ZIP compressed data is invalid.",
        )?;
        out.extend_from_slice(&buffer[..written]);
        input = &input[consumed..];
        if status == Status::StreamEnd {
            ensure(
                input.is_empty() && out.len() == size,
                "The ZIP compressed data is invalid.",
            )?;
            return Ok(out);
        }
        ensure(
            consumed != 0 || written != 0,
            "The ZIP compressed data is invalid.",
        )?;
    }
}

fn size_fields(bytes: &[u8]) -> ClientResult<(u32, u32, u32)> {
    Ok((u32_at(bytes, 0)?, u32_at(bytes, 4)?, u32_at(bytes, 8)?))
}

fn encode_entry(bytes: &[u8], sample_incompressible: bool) -> ClientResult<(u16, Vec<u8>, bool)> {
    let sampled = sample_incompressible && bytes.len() > COMPRESS_SAMPLE_BYTES;
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    if sampled {
        encoder
            .write_all(&bytes[..COMPRESS_SAMPLE_BYTES])
            .map_err(|e| err(e.to_string()))?;
        encoder.flush().map_err(|e| err(e.to_string()))?;
        if encoder.get_ref().len() >= COMPRESS_SAMPLE_BYTES {
            return Ok((0, Vec::new(), true));
        }
        encoder
            .write_all(&bytes[COMPRESS_SAMPLE_BYTES..])
            .map_err(|e| err(e.to_string()))?;
    } else {
        encoder.write_all(bytes).map_err(|e| err(e.to_string()))?;
    }
    let compressed = encoder.finish().map_err(|e| err(e.to_string()))?;
    if compressed.len() < bytes.len() {
        Ok((8, compressed, sampled))
    } else {
        Ok((0, Vec::new(), sampled))
    }
}

fn write_entries(
    entries: &[(String, Vec<u8>)],
    sample_incompressible: bool,
    max_entry: usize,
) -> ClientResult<Option<Vec<u8>>> {
    ensure(
        entries.len() <= MAX_ENTRIES,
        "The ZIP has too many entries.",
    )?;
    let count = entries.len() as u16;
    let mut output = Vec::new();
    let mut index = Vec::new();
    let mut paths = HashSet::new();
    let mut remaining = MAX_TOTAL;
    let mut had_sampled = false;
    for (path, bytes) in entries {
        ensure(
            paths.insert(path_key(path)?),
            "The ZIP contains a duplicate path.",
        )?;
        let len = u16::try_from(path.len()).map_err(|_| err("The ZIP path is too long."))?;
        ensure(
            bytes.len() <= max_entry && bytes.len() <= remaining,
            "The ZIP exceeds its limits.",
        )?;
        remaining -= bytes.len();
        let offset = output.len() as u32;
        let (method, compressed, sampled) = encode_entry(bytes, sample_incompressible)?;
        had_sampled |= sampled;
        let payload = if method == 8 {
            compressed.as_slice()
        } else {
            bytes.as_slice()
        };
        let mut common = Vec::new();
        for v in [20u16, UTF8, method, 0, 0x21] {
            common.extend(v.to_le_bytes());
        }
        for v in [crc32_ieee(bytes), payload.len() as u32, bytes.len() as u32] {
            common.extend(v.to_le_bytes());
        }
        common.extend(len.to_le_bytes());
        common.extend([0; 2]);
        if output.len() + 30 + path.len() + payload.len() > max_entry {
            if had_sampled {
                return Ok(None);
            }
            return Err(err("The ZIP file is too large."));
        }
        output.extend(LOCAL);
        output.extend(&common);
        output.extend(path.as_bytes());
        output.extend(payload);
        index.extend(CENTRAL);
        index.extend(20u16.to_le_bytes());
        index.extend(&common);
        index.extend([0; 10]);
        index.extend(offset.to_le_bytes());
        index.extend(path.as_bytes());
    }
    if output.len() + index.len() + 22 > max_entry {
        if had_sampled {
            return Ok(None);
        }
        return Err(err("The ZIP file is too large."));
    }
    let index_start = output.len() as u32;
    let index_len = index.len() as u32;
    output.extend(index);
    output.extend(END);
    output.extend([0; 4]);
    output.extend(count.to_le_bytes());
    output.extend(count.to_le_bytes());
    output.extend(index_len.to_le_bytes());
    output.extend(index_start.to_le_bytes());
    output.extend([0; 2]);
    Ok(Some(output))
}

pub fn write(entries: Vec<(String, Vec<u8>)>) -> ClientResult<Vec<u8>> {
    write_with_limit(&entries, MAX_ENTRY)
}

pub fn write_with_limit(entries: &[(String, Vec<u8>)], max_entry: usize) -> ClientResult<Vec<u8>> {
    if let Some(zip) = write_entries(entries, true, max_entry)? {
        return Ok(zip);
    }
    write_entries(entries, false, max_entry)?.ok_or_else(|| err("The ZIP file is too large."))
}
