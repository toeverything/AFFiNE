use std::{collections::HashSet, io::Write};

use anyhow::{Context as _, Result, bail, ensure};
use flate2::{Compression, Decompress, FlushDecompress, Status, write::DeflateEncoder};

pub(super) const LOCAL: &[u8; 4] = b"PK\x03\x04";
const CENTRAL: &[u8; 4] = b"PK\x01\x02";
const END: &[u8; 4] = b"PK\x05\x06";
const DESCRIPTOR: &[u8; 4] = b"PK\x07\x08";
pub(super) const MAX_ENTRIES: usize = 2048;
pub(super) const MAX_TOTAL: usize = 128 * 1024 * 1024;
const MAX_ENTRY: usize = super::MAX_FILE_BYTES;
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

fn field<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N]> {
    bytes
        .get(at..)
        .and_then(<[u8]>::first_chunk)
        .copied()
        .context("The ZIP is truncated.")
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(field(bytes, at)?))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(field(bytes, at)?))
}

fn path_key(path: &str) -> Result<&str> {
    let name = path.strip_suffix('/').unwrap_or(path);
    ensure!(
        !name.contains('\\')
            && !name.chars().any(char::is_control)
            && !name.split('/').any(|part| matches!(part, "" | "." | ".."))
            && !name.as_bytes().get(1).is_some_and(|c| *c == b':'),
        "The ZIP contains an invalid path."
    );
    Ok(name)
}

pub(super) fn read(bytes: &[u8]) -> Result<Vec<(&str, Vec<u8>)>> {
    read_within(bytes, MAX_ENTRIES, MAX_TOTAL)
}

/// Read a ZIP of at most `max_entries` entries that expand to at most `max_total` bytes.
pub(super) fn read_within(
    bytes: &[u8],
    max_entries: usize,
    max_total: usize,
) -> Result<Vec<(&str, Vec<u8>)>> {
    ensure!(bytes.len() <= MAX_ENTRY, "The ZIP file is too large.");
    let end = (bytes.len().saturating_sub(22 + usize::from(u16::MAX))
        ..=bytes.len().saturating_sub(22))
        .rev()
        .find_map(|offset| {
            let tail = bytes.get(offset..)?;
            (tail.starts_with(END) && tail.len() == 22 + usize::from(u16_at(tail, 20).ok()?))
                .then_some(offset)
        })
        .context("The ZIP has no central directory.")?;
    let end_record = &bytes[end..];
    let start = u32_at(end_record, 16)? as usize;
    let count = usize::from(u16_at(end_record, 10)?);
    ensure!(
        u32_at(end_record, 4)? == 0
            && usize::from(u16_at(end_record, 8)?) == count
            && count <= max_entries.min(MAX_ENTRIES)
            && start.checked_add(u32_at(end_record, 12)? as usize) == Some(end),
        "The ZIP central directory is invalid or exceeds its limits."
    );
    let mut directory = &bytes[start..end];
    let local_area = &bytes[..start];
    let mut paths = HashSet::with_capacity(count);
    let mut ranges = Vec::with_capacity(count);
    let mut parsed = Vec::with_capacity(count);
    let mut remaining = max_total.min(MAX_TOTAL);
    for _ in 0..count {
        ensure!(
            directory.starts_with(CENTRAL),
            "The ZIP directory is invalid."
        );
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
        ensure!(
            flags & !(UTF8 | HAS_DESCRIPTOR | 6) == 0
                && u16_at(directory, 34)? == 0
                && matches!(attrs >> 28, 0 | 4 | 8),
            "The ZIP contains an unsupported entry."
        );
        ensure!(
            size <= MAX_ENTRY && size <= remaining,
            "The ZIP expands beyond its limits."
        );
        let name = directory
            .get(46..46 + name_len)
            .context("The ZIP path is truncated.")?;
        let path = std::str::from_utf8(name).context("The ZIP paths must use UTF-8.")?;
        ensure!(
            paths.insert(path_key(path)?),
            "The ZIP contains a duplicate path."
        );
        directory = directory
            .get(record_len..)
            .context("The ZIP directory is truncated.")?;

        let local = local_area
            .get(offset..)
            .context("The ZIP entry offset is invalid.")?;
        let data_start = 30 + name_len + usize::from(u16_at(local, 28)?);
        let data_end = data_start
            .checked_add(compressed)
            .context("The ZIP entry is too large.")?;
        ensure!(
            local.starts_with(LOCAL)
                && u16_at(local, 6)? == flags
                && u16_at(local, 8)? == method
                && usize::from(u16_at(local, 26)?) == name_len
                && local.get(30..30 + name_len) == Some(name),
            "The ZIP entry header does not match its directory."
        );
        let data = local
            .get(data_start..data_end)
            .context("The ZIP entry is truncated.")?;
        let kind = match method {
            0 if data.len() == size => Method::Stored,
            8 => Method::Deflate,
            _ => bail!("The ZIP compression method or size is invalid."),
        };
        let sizes = (crc, compressed as u32, size as u32);
        let mut entry_end = data_end;
        if flags & HAS_DESCRIPTOR != 0 {
            let descriptor = &local[data_end..];
            let fields = descriptor.strip_prefix(DESCRIPTOR).unwrap_or(descriptor);
            ensure!(
                size_fields(fields)? == sizes,
                "The ZIP data descriptor is invalid."
            );
            entry_end += 12 + (descriptor.len() - fields.len());
        } else {
            ensure!(
                size_fields(&local[14..])? == sizes,
                "The ZIP entry sizes do not match."
            );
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
    ranges.sort_unstable_by_key(|&(start, end)| (start, end));
    ensure!(
        directory.is_empty() && ranges.windows(2).all(|pair| pair[0].1 <= pair[1].0),
        "The ZIP entry boundaries are invalid."
    );
    let mut entries = Vec::with_capacity(parsed.len());
    for entry in parsed {
        let decoded = match entry.method {
            Method::Stored => entry.data.to_vec(),
            Method::Deflate => inflate(entry.data, entry.size)?,
        };
        ensure!(
            crc32_ieee(&decoded) == entry.crc,
            "The ZIP entry checksum is invalid."
        );
        entries.push((entry.path, decoded));
    }
    Ok(entries)
}

/// Returns the IEEE CRC-32 of `bytes` from a 64-byte half-byte table.
fn crc32_ieee(bytes: &[u8]) -> u32 {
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

fn inflate(mut input: &[u8], size: usize) -> Result<Vec<u8>> {
    const CHUNK: usize = 64 * 1024;
    let mut out = Vec::with_capacity(input.len().min(CHUNK));
    let mut inflater = Decompress::new(false);
    let mut buffer = [0; CHUNK];
    loop {
        let before_in = inflater.total_in();
        let before_out = inflater.total_out();
        let limit = buffer.len().min(size - out.len() + 1);
        let status = inflater.decompress(input, &mut buffer[..limit], FlushDecompress::None)?;
        let consumed = (inflater.total_in() - before_in) as usize;
        let written = (inflater.total_out() - before_out) as usize;
        ensure!(
            written <= size - out.len(),
            "The ZIP compressed data is invalid."
        );
        out.extend_from_slice(&buffer[..written]);
        input = &input[consumed..];
        if status == Status::StreamEnd {
            ensure!(
                input.is_empty() && out.len() == size,
                "The ZIP compressed data is invalid."
            );
            return Ok(out);
        }
        ensure!(
            consumed != 0 || written != 0,
            "The ZIP compressed data is invalid."
        );
    }
}

fn size_fields(bytes: &[u8]) -> Result<(u32, u32, u32)> {
    Ok((u32_at(bytes, 0)?, u32_at(bytes, 4)?, u32_at(bytes, 8)?))
}

fn encode_entry(bytes: &[u8], sample_incompressible: bool) -> Result<(u16, Vec<u8>, bool)> {
    let sampled = sample_incompressible && bytes.len() > COMPRESS_SAMPLE_BYTES;
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    if sampled {
        encoder.write_all(&bytes[..COMPRESS_SAMPLE_BYTES])?;
        encoder.flush()?;
        if encoder.get_ref().len() >= COMPRESS_SAMPLE_BYTES {
            return Ok((0, Vec::new(), true));
        }
        encoder.write_all(&bytes[COMPRESS_SAMPLE_BYTES..])?;
    } else {
        encoder.write_all(bytes)?;
    }
    let compressed = encoder.finish()?;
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
) -> Result<Option<Vec<u8>>> {
    ensure!(
        entries.len() <= MAX_ENTRIES,
        "The ZIP has too many entries."
    );
    let count = entries.len() as u16;
    let mut output = Vec::new();
    let mut index = Vec::new();
    let mut paths = HashSet::new();
    let mut remaining = MAX_TOTAL;
    let mut had_sampled = false;
    for (path, bytes) in entries {
        ensure!(
            paths.insert(path_key(path)?),
            "The ZIP contains a duplicate path."
        );
        let len = u16::try_from(path.len()).context("The ZIP path is too long.")?;
        ensure!(
            bytes.len() <= max_entry && bytes.len() <= remaining,
            "The ZIP exceeds its limits."
        );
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
            bail!("The ZIP file is too large.");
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
        bail!("The ZIP file is too large.");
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

pub(super) fn write(entries: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>> {
    write_with_limit(&entries, MAX_ENTRY)
}

fn write_with_limit(entries: &[(String, Vec<u8>)], max_entry: usize) -> Result<Vec<u8>> {
    if let Some(zip) = write_entries(entries, true, max_entry)? {
        return Ok(zip);
    }
    write_entries(entries, false, max_entry)?.context("The ZIP file is too large.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_ieee_matches_crc32fast() {
        let mut seed = 0x9E37_79B9u32;
        let noise: Vec<u8> = (0..4099)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        for len in [0, 1, 2, 3, 15, 16, 17, 255, 256, 1024, 4099] {
            assert_eq!(
                crc32_ieee(&noise[..len]),
                crc32fast::hash(&noise[..len]),
                "len={len}"
            );
        }
    }

    #[test]
    fn preflight_rejects_malformed_archives_before_decompression() -> Result<()> {
        fn find_sig(haystack: &[u8], sig: &[u8; 4], from: usize) -> Result<usize> {
            haystack[from..]
                .windows(4)
                .position(|w| w == sig)
                .map(|rel| from + rel)
                .context("signature")
        }

        // Build a valid 2-entry archive where entry 0 is Deflate-compressed (> 200 bytes compressed).
        let mut seed = 0x1234_5678u32;
        let first_payload: Vec<u8> = (0..16 * 1024)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if i % 3 == 0 { (seed >> 24) as u8 } else { b'A' }
            })
            .collect();
        let second_payload = b"second-entry-payload".to_vec();
        let base_zip = write(vec![
            ("first.bin".into(), first_payload.clone()),
            ("second.bin".into(), second_payload.clone()),
        ])?;

        let local1_off = find_sig(&base_zip, b"PK\x03\x04", 4)?;
        let cd0_off = find_sig(&base_zip, b"PK\x01\x02", local1_off)?;
        let cd1_off = find_sig(&base_zip, b"PK\x01\x02", cd0_off + 4)?;
        let end_off = find_sig(&base_zip, b"PK\x05\x06", cd1_off)?;

        // Corrupt entry 0's compressed stream; Pass 2 inflate would fail here.
        let mut corrupt_base = base_zip.clone();
        corrupt_base[30 + "first.bin".len()..30 + "first.bin".len() + 16].fill(0xff);
        let err = read(&corrupt_base).expect_err("corrupt entry 0 deflate must fail in pass 2");
        assert!(!err.to_string().contains("boundaries") && !err.to_string().contains("limits"));

        // 1. Entry 1 exceeds remaining max_total -> rejected in Pass 1 before entry 0 is inflated.
        let err = read_within(&corrupt_base, 16, first_payload.len() + 4)
            .expect_err("over-budget entry 1");
        assert_eq!(err.to_string(), "The ZIP expands beyond its limits.");

        // 2. Entry 1 local record placed inside entry 0's range -> rejected as overlapping boundaries.
        let mut overlap = corrupt_base.clone();
        let local1_bytes = base_zip[local1_off..cd0_off].to_vec();
        let overlap_off = 30 + "first.bin".len() + 24;
        overlap[overlap_off..overlap_off + local1_bytes.len()].copy_from_slice(&local1_bytes);
        overlap[cd1_off + 42..cd1_off + 46].copy_from_slice(&(overlap_off as u32).to_le_bytes());
        let err = read(&overlap).expect_err("overlapping entry");
        assert_eq!(err.to_string(), "The ZIP entry boundaries are invalid.");

        // 3. Trailing garbage in central directory -> rejected in Pass 1 before inflating entry 0.
        let mut trailing_cd = corrupt_base.clone();
        trailing_cd.splice(end_off..end_off, [0xaa, 0xbb, 0xcc, 0xdd]);
        let new_cd_size =
            u32::from_le_bytes(trailing_cd[end_off + 4 + 12..end_off + 4 + 16].try_into()?) + 4;
        trailing_cd[end_off + 4 + 12..end_off + 4 + 16].copy_from_slice(&new_cd_size.to_le_bytes());
        let err = read(&trailing_cd).expect_err("trailing cd bytes");
        assert_eq!(err.to_string(), "The ZIP entry boundaries are invalid.");

        // 4. Unsupported compression method on entry 1 -> rejected in Pass 1 before inflating entry 0.
        let mut bad_method = corrupt_base.clone();
        bad_method[local1_off + 8..local1_off + 10].copy_from_slice(&99u16.to_le_bytes());
        bad_method[cd1_off + 10..cd1_off + 12].copy_from_slice(&99u16.to_le_bytes());
        let err = read(&bad_method).expect_err("invalid method on entry 1");
        assert_eq!(
            err.to_string(),
            "The ZIP compression method or size is invalid."
        );

        // 5. Data descriptor (HAS_DESCRIPTOR) support + overlap against descriptor bytes.
        let mut desc_zip = base_zip.clone();
        let flags0 = u16::from_le_bytes(desc_zip[6..8].try_into()?) | (1 << 3);
        desc_zip[6..8].copy_from_slice(&flags0.to_le_bytes());
        desc_zip[cd0_off + 8..cd0_off + 10].copy_from_slice(&flags0.to_le_bytes());
        let sizes0 = desc_zip[14..26].to_vec();
        desc_zip[14..26].fill(0);
        let mut desc_record = b"PK\x07\x08".to_vec();
        desc_record.extend_from_slice(&sizes0);
        desc_zip.splice(local1_off..local1_off, desc_record);
        let shift = 16u32;
        let new_local1 = local1_off as u32 + shift;
        let new_cd1 = cd1_off + shift as usize;
        let new_end = end_off + shift as usize;
        desc_zip[new_cd1 + 42..new_cd1 + 46].copy_from_slice(&new_local1.to_le_bytes());
        let new_cd_start =
            u32::from_le_bytes(desc_zip[new_end + 16..new_end + 20].try_into()?) + shift;
        desc_zip[new_end + 16..new_end + 20].copy_from_slice(&new_cd_start.to_le_bytes());
        let decoded = read(&desc_zip)?;
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].1, first_payload);
        assert_eq!(decoded[1].1, second_payload);

        // Overlap entry 1's Stored payload right across entry 0's intact data descriptor.
        let mut desc_overlap = desc_zip.clone();
        let desc_crc = crc32_ieee(&desc_zip[local1_off..local1_off + 16]);
        let overlap_at = local1_off - 30 - "second.bin".len();
        let mut hdr = Vec::new();
        hdr.extend_from_slice(LOCAL);
        for v in [20u16, UTF8, 0u16, 0u16, 0x21u16] {
            hdr.extend_from_slice(&v.to_le_bytes());
        }
        for v in [desc_crc, 16u32, 16u32] {
            hdr.extend_from_slice(&v.to_le_bytes());
        }
        hdr.extend_from_slice(&("second.bin".len() as u16).to_le_bytes());
        hdr.extend_from_slice(&0u16.to_le_bytes());
        hdr.extend_from_slice(b"second.bin");
        desc_overlap[overlap_at..local1_off].copy_from_slice(&hdr);
        desc_overlap[new_cd1 + 8..new_cd1 + 12].copy_from_slice(&[
            UTF8 as u8,
            (UTF8 >> 8) as u8,
            0,
            0,
        ]);
        for (slot, val) in [
            (16, desc_crc),
            (20, 16u32),
            (24, 16u32),
            (42, overlap_at as u32),
        ] {
            desc_overlap[new_cd1 + slot..new_cd1 + slot + 4].copy_from_slice(&val.to_le_bytes());
        }
        let err = read(&desc_overlap).expect_err("data descriptor overlap");
        assert_eq!(err.to_string(), "The ZIP entry boundaries are invalid.");

        // 6. >64 KiB compressible and incompressible entries both roundtrip cleanly.
        let compressible = vec![b'Z'; 192 * 1024];
        let mut rng = 0x9e37_79b9u32;
        let incompressible: Vec<u8> = (0..192 * 1024)
            .map(|_| {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                rng as u8
            })
            .collect();
        let media_zip = write(vec![
            ("big.json".into(), compressible.clone()),
            ("photo.png".into(), incompressible.clone()),
        ])?;
        assert!(media_zip.len() < compressible.len() + incompressible.len());
        let media_entries = read(&media_zip)?;
        assert_eq!(media_entries[0].1, compressible);
        assert_eq!(media_entries[1].1, incompressible);
        Ok(())
    }

    const TEST_MAX_ENTRY: usize = 256 * 1024;

    #[test]
    fn production_zip_entry_limit_is_64_mib() {
        assert_eq!(MAX_ENTRY, 64 * 1024 * 1024);
    }

    fn random_prefix_then_zeros(total_len: usize, prefix_len: usize, seed0: u32) -> Vec<u8> {
        let mut rng = seed0;
        let mut out = vec![0u8; total_len];
        for byte in &mut out[..prefix_len] {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            *byte = rng as u8;
        }
        out
    }

    #[test]
    fn sampled_store_falls_back_to_full_deflate_when_multiple_entries_exceed_max_entry()
    -> Result<()> {
        let first = random_prefix_then_zeros(144 * 1024, COMPRESS_SAMPLE_BYTES, 0x1122_3344);
        let second = random_prefix_then_zeros(144 * 1024, COMPRESS_SAMPLE_BYTES, 0x5566_7788);
        assert_eq!(encode_entry(&first, true)?.0, 0);
        assert_eq!(encode_entry(&second, true)?.0, 0);
        let entries = vec![
            ("first.bin".to_owned(), first.clone()),
            ("second.bin".to_owned(), second.clone()),
        ];
        assert!(write_entries(&entries, true, TEST_MAX_ENTRY)?.is_none());
        let zip = write_with_limit(&entries, TEST_MAX_ENTRY)?;
        assert!(zip.len() < 136 * 1024);
        let decoded = read(&zip)?;
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].1, first);
        assert_eq!(decoded[1].1, second);
        Ok(())
    }

    #[test]
    fn sampled_store_falls_back_to_full_deflate_when_central_directory_exceeds_max_entry()
    -> Result<()> {
        // Local entry (30 + 14 + payload) fits inside TEST_MAX_ENTRY, while appending central
        // directory + EOCD (46 + 14 + 22) pushes the archive past TEST_MAX_ENTRY.
        let payload =
            random_prefix_then_zeros(TEST_MAX_ENTRY - 60, COMPRESS_SAMPLE_BYTES, 0x99aa_bbcc);
        let entries = vec![("near-limit.bin".to_owned(), payload.clone())];
        assert_eq!(encode_entry(&payload, true)?.0, 0);
        assert!(30 + entries[0].0.len() + payload.len() <= TEST_MAX_ENTRY);
        assert!(30 + 46 + 2 * entries[0].0.len() + payload.len() + 22 > TEST_MAX_ENTRY);
        assert!(write_entries(&entries, true, TEST_MAX_ENTRY)?.is_none());
        let zip = write_with_limit(&entries, TEST_MAX_ENTRY)?;
        assert!(zip.len() < 68 * 1024);
        let decoded = read(&zip)?;
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].1, payload);
        Ok(())
    }

    #[test]
    fn sampled_deflate_falls_back_to_full_deflate_when_flush_overhead_exceeds_max_entry()
    -> Result<()> {
        let mut bulk = vec![0u8; TEST_MAX_ENTRY - 32 * 1024];
        let mut rng = 0x2468_ace1u32;
        for byte in &mut bulk[32 * 1024..] {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            *byte = rng as u8;
        }
        let (sampled_method, sampled, _) = encode_entry(&bulk, true)?;
        let (full_method, full, _) = encode_entry(&bulk, false)?;
        assert_eq!((sampled_method, full_method), (8, 8));
        assert!(sampled.len() > full.len());
        let base_len = write_entries(
            &[("bulk.bin".to_owned(), bulk.clone())],
            false,
            TEST_MAX_ENTRY,
        )?
        .context("base bulk fits in TEST_MAX_ENTRY")?
        .len();
        let overhead = 30 + "data-0".len() + 46 + "data-0".len();
        let pad_len = TEST_MAX_ENTRY - base_len - overhead;
        let pad = random_prefix_then_zeros(pad_len, pad_len, 0x1357_9bdf);
        let entries = vec![
            ("bulk.bin".to_owned(), bulk.clone()),
            ("data-0".to_owned(), pad.clone()),
        ];
        assert_eq!(
            write_entries(&entries, false, TEST_MAX_ENTRY)?.map(|z| z.len()),
            Some(TEST_MAX_ENTRY)
        );
        assert!(write_entries(&entries, true, TEST_MAX_ENTRY)?.is_none());
        let zip = write_with_limit(&entries, TEST_MAX_ENTRY)?;
        assert_eq!(zip.len(), TEST_MAX_ENTRY);
        let decoded = read(&zip)?;
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].1, bulk);
        assert_eq!(decoded[1].1, pad);
        Ok(())
    }
}
