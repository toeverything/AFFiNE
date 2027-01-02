//! Image header probe: the format and the shown size of an image without a pixel decode.

/// Format and shown pixel size of an image. An EXIF orientation of 5 to 8 turns the image a
/// quarter, so it swaps the width and the height, as the decoders do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageHeader {
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
}

fn bytes_at<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn be16(b: &[u8], at: usize) -> Option<u32> {
    bytes_at(b, at).map(|v| u16::from_be_bytes(v).into())
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    bytes_at(b, at).map(u32::from_be_bytes)
}

fn le16(b: &[u8], at: usize) -> Option<u32> {
    bytes_at(b, at).map(|v| u16::from_le_bytes(v).into())
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    bytes_at(b, at).map(u32::from_le_bytes)
}

/// Most PNG or WebP chunks, JPEG markers and fill bytes, and TIFF IFD entries that the probe
/// reads. Data that needs more steps gets no header now, so a long or crafted header never holds
/// the UI thread. Such data can still be a valid image: the full decoder reads it.
const MAX_CHUNKS: usize = 1024;
const MAX_MARKERS: usize = 1024;
const MAX_IFD_ENTRIES: usize = 256;
const MAX_PNG_EXIF_CRC_BYTES: usize = 64 * 1024;

fn png_chunk_crc(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in kind.iter().chain(data) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// Result of reading the image container within the probe's scan budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageHeaderProbe {
    Header(ImageHeader),
    /// The container needs more work before its shown size is known.
    OverBudget(&'static str),
    Invalid,
}

impl ImageHeaderProbe {
    pub fn mime(self) -> Option<&'static str> {
        match self {
            Self::Header(header) => Some(header.mime),
            Self::OverBudget(mime) => Some(mime),
            Self::Invalid => None,
        }
    }

    pub fn header(self) -> Option<ImageHeader> {
        match self {
            Self::Header(header) => Some(header),
            _ => None,
        }
    }
}

enum ProbeError {
    Invalid,
    OverBudget,
}

use ProbeError::{Invalid, OverBudget};

type Dimensions = (u32, u32, Option<u32>);

/// Read orientation from the first TIFF IFD, using the scan budget of the whole image.
fn tiff_orientation(tiff: &[u8], remaining: &mut usize) -> Result<Option<u32>, ProbeError> {
    let big = match tiff.get(..4) {
        Some(b"MM\0*") => true,
        Some(b"II*\0") => false,
        _ => return Ok(None),
    };
    let u16_at = |bytes, at| {
        if big {
            be16(bytes, at)
        } else {
            le16(bytes, at)
        }
    };
    let u32_at = |bytes, at| {
        if big {
            be32(bytes, at)
        } else {
            le32(bytes, at)
        }
    };
    let Some(ifd) = u32_at(tiff, 4).and_then(|ifd| usize::try_from(ifd).ok()) else {
        return Ok(None);
    };
    let Some(count) = u16_at(tiff, ifd) else {
        return Ok(None);
    };
    let Some(entries) = ifd.checked_add(2).and_then(|start| tiff.get(start..)) else {
        return Ok(None);
    };
    for entry in entries.chunks_exact(12).take(count as usize) {
        *remaining = remaining.checked_sub(1).ok_or(OverBudget)?;
        if u16_at(entry, 0) == Some(0x0112)
            && u16_at(entry, 2) == Some(3)
            && u32_at(entry, 4) == Some(1)
        {
            return Ok(u16_at(entry, 8));
        }
    }
    Ok(None)
}

fn png(b: &[u8]) -> Result<Dimensions, ProbeError> {
    // The first chunk is the 13-byte IHDR, including its four-byte CRC after the payload.
    let ihdr = b.get(8..33).ok_or(Invalid)?;
    if !ihdr.starts_with(b"\0\0\0\x0DIHDR") {
        return Err(Invalid);
    }
    let width = be32(ihdr, 8).filter(|&width| width != 0).ok_or(Invalid)?;
    let height = be32(ihdr, 12)
        .filter(|&height| height != 0)
        .ok_or(Invalid)?;
    let (mut at, mut orientation, mut seen_exif, mut remaining_ifd, mut remaining_crc) =
        (33, None, false, MAX_IFD_ENTRIES, MAX_PNG_EXIF_CRC_BYTES);
    for _ in 1..MAX_CHUNKS {
        let header = bytes_at::<8>(b, at).ok_or(Invalid)?;
        let len = be32(&header, 0).ok_or(Invalid)? as usize;
        let start = at.checked_add(8).ok_or(Invalid)?;
        let end = start.checked_add(len).ok_or(Invalid)?;
        let next = end
            .checked_add(4)
            .filter(|&next| next <= b.len())
            .ok_or(Invalid)?;
        match &header[4..] {
            b"eXIf" if !seen_exif => {
                remaining_crc = remaining_crc.checked_sub(len).ok_or(OverBudget)?;
                let expected_crc = be32(b, end).ok_or(Invalid)?;
                if png_chunk_crc(b"eXIf", &b[start..end]) == expected_crc {
                    seen_exif = true;
                    orientation = tiff_orientation(&b[start..end], &mut remaining_ifd)?;
                }
            }
            b"IDAT" => return Ok((width, height, orientation)),
            b"IHDR" | b"IEND" => return Err(Invalid),
            _ => {}
        }
        at = next;
    }
    if at == b.len() {
        Err(Invalid)
    } else {
        Err(OverBudget)
    }
}

fn jpeg(b: &[u8]) -> Result<Dimensions, ProbeError> {
    let (mut at, mut orientation, mut remaining_ifd) = (2, None, MAX_IFD_ENTRIES);
    for _ in 0..MAX_MARKERS {
        let [fill, marker] = bytes_at(b, at).ok_or(Invalid)?;
        if fill != 0xFF || matches!(marker, 0 | 0xD9 | 0xDA) {
            return Err(Invalid);
        }
        if marker == 0xFF || matches!(marker, 0x01 | 0xD0..=0xD8) {
            at += if marker == 0xFF { 1 } else { 2 };
            continue;
        }
        let len = be16(b, at + 2).filter(|&len| len >= 2).ok_or(Invalid)? as usize;
        let start = at.checked_add(4).ok_or(Invalid)?;
        let end = at
            .checked_add(2)
            .and_then(|at| at.checked_add(len))
            .ok_or(Invalid)?;
        let segment = b.get(start..end).ok_or(Invalid)?;
        match marker {
            0xE1 => {
                // `zune-jpeg` keeps the last APP1 Exif segment, so later segments replace earlier
                // orientation state even when the later segment omits tag 0x0112.
                if let Some(tiff) = segment.strip_prefix(b"Exif\0\0") {
                    orientation = tiff_orientation(tiff, &mut remaining_ifd)?;
                }
            }
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                let count = *segment.get(5).ok_or(Invalid)? as usize;
                if count == 0 || segment.len() != 6 + 3 * count {
                    return Err(Invalid);
                }
                return Ok((
                    be16(segment, 3).ok_or(Invalid)?,
                    be16(segment, 1).ok_or(Invalid)?,
                    orientation,
                ));
            }
            _ => {}
        }
        at = end;
    }
    if at == b.len() {
        Err(Invalid)
    } else {
        Err(OverBudget)
    }
}

fn webp_size(kind: &[u8], data: &[u8]) -> Option<(u32, u32)> {
    match kind {
        b"VP8 " if data.get(3..6) == Some(&[0x9D, 0x01, 0x2A]) => {
            Some((le16(data, 6)? & 0x3FFF, le16(data, 8)? & 0x3FFF))
        }
        b"VP8L" if data.first() == Some(&0x2F) => {
            let bits = le32(data, 1)?;
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8X" if data.len() == 10 => Some(((le32(data, 3)? >> 8) + 1, (le32(data, 6)? >> 8) + 1)),
        _ => None,
    }
}

fn webp(b: &[u8]) -> Result<Dimensions, ProbeError> {
    let end = (le32(b, 4).ok_or(Invalid)? as usize)
        .checked_add(8)
        .ok_or(Invalid)?;
    let b = b.get(..end).filter(|b| b.len() > 12).ok_or(Invalid)?;
    let (mut at, mut size, mut has_vp8x, mut orientation, mut seen_exif, mut remaining_ifd) =
        (12, None, false, None, false, MAX_IFD_ENTRIES);
    for _ in 0..MAX_CHUNKS {
        if at == b.len() {
            break;
        }
        let header = bytes_at::<8>(b, at).ok_or(Invalid)?;
        let kind = &header[..4];
        let len = le32(&header, 4).ok_or(Invalid)? as usize;
        let start = at.checked_add(8).ok_or(Invalid)?;
        let end = start.checked_add(len).ok_or(Invalid)?;
        let data = b.get(start..end).ok_or(Invalid)?;
        let next = end
            .checked_add(len & 1)
            .filter(|&next| next <= b.len())
            .ok_or(Invalid)?;
        if at == 12 {
            has_vp8x = kind == b"VP8X";
            size = webp_size(kind, data).filter(|&(w, h)| w != 0 && h != 0);
            if size.is_none() {
                return Err(Invalid);
            }
        } else if has_vp8x && kind == b"EXIF" && !seen_exif {
            seen_exif = true;
            let tiff = data.strip_prefix(b"Exif\0\0").unwrap_or(data);
            orientation = tiff_orientation(tiff, &mut remaining_ifd)?;
        }
        at = next;
    }
    if at != b.len() {
        return Err(OverBudget);
    }
    let (width, height) = size.ok_or(Invalid)?;
    Ok((width, height, orientation))
}

fn gif(b: &[u8]) -> Option<Dimensions> {
    let flags = *b.get(10)?;
    let color_table = if flags & 0x80 != 0 {
        3 * (2 << (flags & 7))
    } else {
        0
    };
    b.get(..13 + color_table)?;
    Some((le16(b, 6)?, le16(b, 8)?, None))
}

fn bmp(b: &[u8]) -> Option<Dimensions> {
    let header =
        le32(b, 14).filter(|size| matches!(size, 12 | 16 | 40 | 52 | 56 | 64 | 108 | 124))?;
    b.get(..14 + header as usize)?;
    let (width, height) = if header == 12 {
        (le16(b, 18)?, le16(b, 20)?)
    } else {
        let signed = |v: u32| i32::from_le_bytes(v.to_le_bytes()).unsigned_abs();
        (signed(le32(b, 18)?), signed(le32(b, 22)?))
    };
    Some((width, height, None))
}

/// Read the container and its shown size without decoding pixels. Format signatures alone
/// do not admit a blob. When the scan budget ends, the decoder must read the rest.
pub fn probe_image_header_status(bytes: &[u8]) -> ImageHeaderProbe {
    if bytes.len() > super::MAX_IMAGE_DECODE_BYTES {
        return ImageHeaderProbe::Invalid;
    }
    let (mime, dimensions) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("image/png", png(bytes))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("image/jpeg", jpeg(bytes))
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        ("image/webp", webp(bytes))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ("image/gif", gif(bytes).ok_or(Invalid))
    } else if bytes.starts_with(b"BM") {
        ("image/bmp", bmp(bytes).ok_or(Invalid))
    } else {
        return ImageHeaderProbe::Invalid;
    };
    match dimensions {
        Ok((width, height, orientation)) if width != 0 && height != 0 => {
            let (width, height) = if matches!(orientation, Some(5..=8)) {
                (height, width)
            } else {
                (width, height)
            };
            ImageHeaderProbe::Header(ImageHeader {
                mime,
                width,
                height,
            })
        }
        Err(OverBudget) => ImageHeaderProbe::OverBudget(mime),
        _ => ImageHeaderProbe::Invalid,
    }
}

/// Read the shown size when it fits within the probe's budget.
pub fn probe_image_header(bytes: &[u8]) -> Option<ImageHeader> {
    probe_image_header_status(bytes).header()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, RgbaImage};
    use std::io::Cursor;

    fn encoded(format: ImageFormat) -> Vec<u8> {
        let image = RgbaImage::from_pixel(5, 3, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Cursor::new(Vec::new());
        match format {
            ImageFormat::Jpeg => image::DynamicImage::ImageRgba8(image)
                .to_rgb8()
                .write_to(&mut bytes, format),
            _ => image.write_to(&mut bytes, format),
        }
        .unwrap();
        bytes.into_inner()
    }

    fn tiff(big: bool, orientation: u16) -> Vec<u8> {
        let (u16b, u32b): (fn(u16) -> [u8; 2], fn(u32) -> [u8; 4]) = if big {
            (u16::to_be_bytes, u32::to_be_bytes)
        } else {
            (u16::to_le_bytes, u32::to_le_bytes)
        };
        let mut t = if big {
            b"MM\0*".to_vec()
        } else {
            b"II*\0".to_vec()
        };
        t.extend(u32b(8));
        t.extend(u16b(2));
        for (tag, value) in [(0x0100, 7), (0x0112, orientation)] {
            t.extend(u16b(tag));
            t.extend(u16b(3));
            t.extend(u32b(1));
            t.extend(u16b(value));
            t.extend([0, 0]);
        }
        t.extend(u32b(0));
        t
    }

    fn jpeg_exif_segment(tiff: &[u8]) -> Vec<u8> {
        let mut segment = vec![0xFF, 0xE1];
        segment.extend((tiff.len() as u16 + 8).to_be_bytes());
        segment.extend(b"Exif\0\0");
        segment.extend(tiff);
        segment
    }

    fn webp_riff(chunks: &[u8]) -> Vec<u8> {
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((chunks.len() as u32 + 4).to_le_bytes());
        bytes.extend(b"WEBP");
        bytes.extend(chunks);
        bytes
    }

    /// Put an EXIF orientation into an encoded PNG, JPEG or WebP image.
    fn with_orientation(format: ImageFormat, orientation: u16, big: bool) -> Vec<u8> {
        let bytes = encoded(format);
        let exif = tiff(big, orientation);
        match format {
            ImageFormat::Png => {
                let chunk = png_chunk(b"eXIf", &exif);
                [&bytes[..33], &chunk, &bytes[33..]].concat()
            }
            ImageFormat::Jpeg => {
                let app1 = jpeg_exif_segment(&exif);
                [&bytes[..2], &app1, &bytes[2..]].concat()
            }
            ImageFormat::WebP => {
                let extended = b"VP8X\x0A\0\0\0\x08\0\0\0\x04\0\0\x02\0\0";
                let mut chunk = b"EXIF".to_vec();
                chunk.extend((exif.len() as u32).to_le_bytes());
                chunk.extend(&exif);
                webp_riff(&[&extended[..], &bytes[12..], &chunk].concat())
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn probe_reads_size_of_each_format_and_turns_exif_orientations() {
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::WebP,
            ImageFormat::Gif,
            ImageFormat::Bmp,
        ] {
            let header = probe_image_header(&encoded(format)).unwrap();
            assert_eq!((header.width, header.height), (5, 3), "{format:?}");
            assert_eq!(header.mime, format.to_mime_type(), "{format:?}");
        }
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            for (orientation, big, size) in [(1, false, (5, 3)), (4, true, (5, 3))]
                .into_iter()
                .chain((5..=8).map(|o| (o, o % 2 == 0, (3, 5))))
            {
                let bytes = with_orientation(format, orientation, big);
                let header = probe_image_header(&bytes).unwrap();
                let decoded = crate::block_flow::decode_image(&bytes).unwrap().size(0);
                assert_eq!(
                    (header.width, header.height),
                    (decoded.width.0 as u32, decoded.height.0 as u32)
                );
                assert_eq!(
                    (header.width, header.height),
                    size,
                    "{format:?} {orientation}"
                );
            }
        }
        for bytes in [
            &b"not an image"[..],
            &[],
            &[0xFF, 0xD8, 0xFF],
            b"\x89PNG\r\n\x1a\n",
            b"RIFF\x04\0\0\0WEBP",
            b"GIF89a",
            b"BM",
        ] {
            assert_eq!(probe_image_header_status(bytes), ImageHeaderProbe::Invalid);
            assert!(crate::block_flow::decode_image(bytes).is_none());
        }
    }

    /// PNG chunk with its CRC, so the decoder takes it.
    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
        chunk.extend(kind);
        chunk.extend(data);
        chunk.extend(png_chunk_crc(kind, data).to_be_bytes());
        chunk
    }

    /// JPEG EXIF segment with `count` entries; entry `orientation_at` holds orientation 6.
    fn jpeg_ifd_segment(count: usize, orientation_at: Option<usize>) -> Vec<u8> {
        let mut t = b"II*\0".to_vec();
        t.extend(8u32.to_le_bytes());
        t.extend((count as u16).to_le_bytes());
        for entry in 0..count {
            let (tag, value) = if Some(entry) == orientation_at {
                (0x0112u16, 6u16)
            } else {
                (0x0100, 7)
            };
            t.extend(tag.to_le_bytes());
            t.extend(3u16.to_le_bytes());
            t.extend(1u32.to_le_bytes());
            t.extend(value.to_le_bytes());
            t.extend([0, 0]);
        }
        t.extend(0u32.to_le_bytes());
        jpeg_exif_segment(&t)
    }

    #[test]
    fn webp_checks_chunk_bounds_and_accepts_eof_at_the_chunk_limit() {
        let webp = encoded(ImageFormat::WebP);
        let first_chunk = &webp[12..];
        for suffix in [
            &b"JUNK\xFB\xFF\xFF\xFF"[..],
            b"JUNK\x01\0\0\0X",
            b"JUNK\x02\0\0\0X",
            b"JUNK\x00",
        ] {
            let bytes = webp_riff(&[first_chunk, suffix].concat());
            assert_eq!(
                probe_image_header_status(&bytes),
                ImageHeaderProbe::Invalid,
                "{suffix:?}"
            );
        }
        let chunks = b"JUNK\0\0\0\0".repeat(MAX_CHUNKS - 1);
        let exact_limit = webp_riff(&[first_chunk, &chunks].concat());
        assert_eq!(
            probe_image_header_status(&exact_limit),
            ImageHeaderProbe::Header(ImageHeader {
                mime: "image/webp",
                width: 5,
                height: 3
            })
        );
    }

    #[test]
    fn jpeg_checks_segment_lengths_and_exif_entry_fields() {
        for bad_segment in [
            &b"\xFF\xEF\0\x01"[..],
            b"\xFF\xC0\0\x03\x08\xFF\xD9",
            b"\xFF\xC0\0\x11\x08\0\x03\0\x05\x03",
        ] {
            let bytes = [&[0xFF, 0xD8][..], bad_segment].concat();
            assert_eq!(probe_image_header_status(&bytes), ImageHeaderProbe::Invalid);
        }
        let jpeg = encoded(ImageFormat::Jpeg);
        for field in [24, 26] {
            let mut exif = tiff(false, 6);
            exif[field] = 2;
            let bytes = [&jpeg[..2], &jpeg_exif_segment(&exif), &jpeg[2..]].concat();
            let ImageHeaderProbe::Header(header) = probe_image_header_status(&bytes) else {
                panic!("the invalid EXIF entry must not invalidate the image");
            };
            let decoded = crate::block_flow::decode_image(&bytes).unwrap().size(0);
            assert_eq!((header.width, header.height), (5, 3));
            assert_eq!((decoded.width.0, decoded.height.0), (5, 3));
        }
    }

    #[test]
    fn probe_stops_at_its_step_budget_without_rejecting_images_the_decoder_reads() {
        let png = encoded(ImageFormat::Png);
        let png_with = |chunks: usize| {
            let extra = png_chunk(b"prVt", &[]).repeat(chunks);
            [&png[..33], &extra, &png[33..]].concat()
        };
        let jpeg = encoded(ImageFormat::Jpeg);
        let jpeg_with = |segments: usize| {
            let extra = [0xFF, 0xEF, 0, 2].repeat(segments);
            [&jpeg[..2], &extra, &jpeg[2..]].concat()
        };
        let webp = encoded(ImageFormat::WebP);
        let webp_with =
            |chunks: usize| webp_riff(&[&webp[12..], &b"JUNK\0\0\0\0".repeat(chunks)].concat());
        let with_ifd =
            |count, orient| [&jpeg[..2], &jpeg_ifd_segment(count, orient), &jpeg[2..]].concat();
        let first_ifd = jpeg_ifd_segment(MAX_IFD_ENTRIES / 2, None);
        let next_ifd = jpeg_ifd_segment(MAX_IFD_ENTRIES / 2 + 1, None);
        let shared_ifd = [&jpeg[..2], &first_ifd, &next_ifd, &jpeg[2..]].concat();
        // (case, bytes, probed size): over the budget the size is not known yet.
        let cases = [
            ("png under budget", png_with(MAX_CHUNKS - 4), Some((5, 3))),
            ("png over budget", png_with(MAX_CHUNKS), None),
            (
                "jpeg under budget",
                jpeg_with(MAX_MARKERS - 16),
                Some((5, 3)),
            ),
            ("jpeg over budget", jpeg_with(MAX_MARKERS), None),
            ("webp under budget", webp_with(MAX_CHUNKS - 4), Some((5, 3))),
            ("webp over budget", webp_with(MAX_CHUNKS), None),
            (
                "ifd under budget",
                with_ifd(MAX_IFD_ENTRIES, None),
                Some((5, 3)),
            ),
            ("ifd over budget", with_ifd(MAX_IFD_ENTRIES + 1, None), None),
            (
                "ifd orientation in budget",
                with_ifd(MAX_IFD_ENTRIES + 1, Some(3)),
                Some((3, 5)),
            ),
            (
                "ifd orientation past budget",
                with_ifd(MAX_IFD_ENTRIES + 1, Some(MAX_IFD_ENTRIES)),
                None,
            ),
            ("ifd budget shared across segments", shared_ifd, None),
        ];
        for (case, bytes, size) in cases {
            let status = probe_image_header_status(&bytes);
            let Some(mime) = status.mime() else {
                panic!("expected a decodable format in {case}");
            };
            match size {
                Some((width, height)) => assert_eq!(
                    status,
                    ImageHeaderProbe::Header(ImageHeader {
                        mime,
                        width,
                        height
                    }),
                    "{case}"
                ),
                None => assert_eq!(status, ImageHeaderProbe::OverBudget(mime), "{case}"),
            }
            assert!(crate::block_flow::decode_image(&bytes).is_some(), "{case}");
        }
    }

    #[test]
    fn later_exif_segment_matches_decode_image_orientation() {
        fn tiff_without_orientation(big: bool) -> Vec<u8> {
            let (u16b, u32b): (fn(u16) -> [u8; 2], fn(u32) -> [u8; 4]) = if big {
                (u16::to_be_bytes, u32::to_be_bytes)
            } else {
                (u16::to_le_bytes, u32::to_le_bytes)
            };
            let mut t = if big {
                b"MM\0*".to_vec()
            } else {
                b"II*\0".to_vec()
            };
            t.extend(u32b(8));
            t.extend(u16b(1));
            t.extend(u16b(0x0100));
            t.extend(u16b(3));
            t.extend(u32b(1));
            t.extend(u16b(7));
            t.extend([0, 0]);
            t.extend(u32b(0));
            t
        }

        let with_two_exifs = |format: ImageFormat, first: &[u8], second: &[u8]| match format {
            ImageFormat::Jpeg => {
                let bytes = encoded(format);
                [
                    &bytes[..2],
                    &jpeg_exif_segment(first),
                    &jpeg_exif_segment(second),
                    &bytes[2..],
                ]
                .concat()
            }
            ImageFormat::Png => {
                let bytes = encoded(format);
                [
                    &bytes[..33],
                    &png_chunk(b"eXIf", first),
                    &png_chunk(b"eXIf", second),
                    &bytes[33..],
                ]
                .concat()
            }
            ImageFormat::WebP => {
                let bytes = encoded(format);
                let extended = b"VP8X\x0A\0\0\0\x08\0\0\0\x04\0\0\x02\0\0";
                let wrap = |payload: &[u8]| {
                    let mut chunk = b"EXIF".to_vec();
                    chunk.extend((payload.len() as u32).to_le_bytes());
                    chunk.extend(payload);
                    if payload.len() % 2 == 1 {
                        chunk.push(0);
                    }
                    chunk
                };
                webp_riff(&[&extended[..], &bytes[12..], &wrap(first), &wrap(second)].concat())
            }
            _ => unreachable!(),
        };

        let rot6 = tiff(false, 6);
        let rot1 = tiff(true, 1);
        let no_orient = tiff_without_orientation(false);
        // (label, first EXIF, second EXIF, expected JPEG size, expected PNG/WebP size).
        let cases: [(&str, &[u8], &[u8], (u32, u32), (u32, u32)); 3] = [
            (
                "second_lacks_orientation",
                &rot6,
                &no_orient,
                (5, 3),
                (3, 5),
            ),
            ("second_sets_orientation_1", &rot6, &rot1, (5, 3), (3, 5)),
            ("first_lacks_orientation", &no_orient, &rot6, (3, 5), (5, 3)),
        ];
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            for (label, first, second, want_jpeg, want_first_exif) in cases {
                let want = if format == ImageFormat::Jpeg {
                    want_jpeg
                } else {
                    want_first_exif
                };
                let bytes = with_two_exifs(format, first, second);
                let header = probe_image_header(&bytes)
                    .unwrap_or_else(|| panic!("{format:?} {label}: expected header"));
                let decoded = crate::block_flow::decode_image(&bytes)
                    .unwrap_or_else(|| panic!("{format:?} {label}: expected decoded image"))
                    .size(0);
                let decoded_size = (decoded.width.0 as u32, decoded.height.0 as u32);
                assert_eq!(
                    (header.width, header.height),
                    decoded_size,
                    "{format:?} {label}: header must match decode_image"
                );
                assert_eq!((header.width, header.height), want, "{format:?} {label}");
            }
        }

        // A PNG whose first eXIf chunk has a bad CRC skips it without blocking the second chunk.
        let png_base = encoded(ImageFormat::Png);
        for (label, first, second, want) in [
            ("png_bad_crc_rot6_then_rot1", &rot6, &rot1, (5, 3)),
            ("png_bad_crc_rot1_then_rot6", &rot1, &rot6, (3, 5)),
        ] {
            let mut bad_first = png_chunk(b"eXIf", first);
            *bad_first.last_mut().unwrap() ^= 1;
            let bytes = [
                &png_base[..33],
                &bad_first,
                &png_chunk(b"eXIf", second),
                &png_base[33..],
            ]
            .concat();
            let header =
                probe_image_header(&bytes).unwrap_or_else(|| panic!("{label}: expected header"));
            let decoded = crate::block_flow::decode_image(&bytes)
                .unwrap_or_else(|| panic!("{label}: expected decoded image"))
                .size(0);
            let decoded_size = (decoded.width.0 as u32, decoded.height.0 as u32);
            assert_eq!(
                (header.width, header.height),
                decoded_size,
                "{label}: header must match decode_image"
            );
            assert_eq!((header.width, header.height), want, "{label}");
        }

        // A PNG eXIf chunk over the CRC byte budget defers size via OverBudget.
        let mut big_exif = rot6.clone();
        big_exif.resize(MAX_PNG_EXIF_CRC_BYTES + 1, 0);
        let big_png = [
            &png_base[..33],
            &png_chunk(b"eXIf", &big_exif),
            &png_base[33..],
        ]
        .concat();
        assert_eq!(
            probe_image_header_status(&big_png),
            ImageHeaderProbe::OverBudget("image/png")
        );
        assert!(crate::block_flow::decode_image(&big_png).is_some());

        // A simple VP8L WebP without VP8X checks chunk bounds but ignores trailing EXIF chunks.
        let webp_base = encoded(ImageFormat::WebP);
        let wrap_webp_exif = |payload: &[u8]| {
            let mut chunk = b"EXIF".to_vec();
            chunk.extend((payload.len() as u32).to_le_bytes());
            chunk.extend(payload);
            if payload.len() % 2 == 1 {
                chunk.push(0);
            }
            chunk
        };
        let simple_webp = webp_riff(
            &[
                &webp_base[12..],
                &wrap_webp_exif(&rot6),
                &wrap_webp_exif(&rot1),
            ]
            .concat(),
        );
        let header = probe_image_header(&simple_webp).expect("simple VP8L header");
        let decoded = crate::block_flow::decode_image(&simple_webp)
            .expect("simple VP8L decode_image")
            .size(0);
        let decoded_size = (decoded.width.0 as u32, decoded.height.0 as u32);
        assert_eq!(
            (header.width, header.height),
            decoded_size,
            "simple_vp8l_webp: header must match decode_image"
        );
        assert_eq!((header.width, header.height), (5, 3), "simple_vp8l_webp");
    }
}
