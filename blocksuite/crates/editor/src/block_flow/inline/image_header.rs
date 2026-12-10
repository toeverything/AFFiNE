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

/// Orientation tag (`0x0112`) of the first IFD of TIFF-structured EXIF data.
fn tiff_orientation(tiff: &[u8]) -> Option<u32> {
    let big = match tiff.get(..4)? {
        b"MM\0*" => true,
        b"II*\0" => false,
        _ => return None,
    };
    let u16_at = |at| if big { be16(tiff, at) } else { le16(tiff, at) };
    let ifd = usize::try_from(if big { be32(tiff, 4)? } else { le32(tiff, 4)? }).ok()?;
    (0..u16_at(ifd)? as usize).find_map(|entry| {
        let at = ifd + 2 + entry * 12;
        (u16_at(at)? == 0x0112).then(|| u16_at(at + 8)).flatten()
    })
}

fn exif_orientation(exif: &[u8]) -> Option<u32> {
    tiff_orientation(exif.strip_prefix(b"Exif\0\0").unwrap_or(exif))
}

fn png(b: &[u8]) -> Option<(&'static str, u32, u32, Option<u32>)> {
    let (mut at, mut orientation) = (8, None);
    while let (Some(len), Some(kind)) = (be32(b, at), b.get(at + 4..at + 8)) {
        let data = b.get(at + 8..(at + 8).checked_add(len as usize)?)?;
        match kind {
            b"eXIf" => orientation = tiff_orientation(data),
            b"IDAT" | b"IEND" => break,
            _ => {}
        }
        at += 12 + len as usize;
    }
    Some(("image/png", be32(b, 16)?, be32(b, 20)?, orientation))
}

fn jpeg(b: &[u8]) -> Option<(&'static str, u32, u32, Option<u32>)> {
    let (mut at, mut orientation) = (2, None);
    loop {
        let [fill, marker] = bytes_at(b, at)?;
        if fill != 0xFF {
            return None;
        }
        if marker == 0xFF || matches!(marker, 0x01 | 0xD0..=0xD8) {
            at += if marker == 0xFF { 1 } else { 2 };
            continue;
        }
        let len = be16(b, at + 2)? as usize;
        match marker {
            0xE1 if b.get(at + 4..at + 10) == Some(b"Exif\0\0") => {
                orientation = tiff_orientation(b.get(at + 10..at + 2 + len)?);
            }
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                return Some((
                    "image/jpeg",
                    be16(b, at + 7)?,
                    be16(b, at + 5)?,
                    orientation,
                ));
            }
            0xD9 | 0xDA => return None,
            _ => {}
        }
        at += 2 + len;
    }
}

fn webp(b: &[u8]) -> Option<(&'static str, u32, u32, Option<u32>)> {
    let (width, height) = match b.get(12..16)? {
        b"VP8 " if b.get(23..26) == Some(&[0x9D, 0x01, 0x2A]) => {
            (le16(b, 26)? & 0x3FFF, le16(b, 28)? & 0x3FFF)
        }
        b"VP8L" if b.get(20) == Some(&0x2F) => {
            let bits = le32(b, 21)?;
            ((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
        }
        b"VP8X" => (
            (le32(b, 24)? & 0xFF_FFFF) + 1,
            (le32(b, 27)? & 0xFF_FFFF) + 1,
        ),
        _ => return None,
    };
    let mut at = 12;
    let mut orientation = None;
    while let Some(kind) = bytes_at::<4>(b, at) {
        let Some(len) = le32(b, at + 4).map(|len| len as usize) else {
            break;
        };
        if &kind == b"EXIF" {
            orientation = exif_orientation(b.get(at + 8..(at + 8).checked_add(len)?)?);
        }
        at = at.saturating_add(len).saturating_add(8 + (len & 1));
    }
    Some(("image/webp", width, height, orientation))
}

fn bmp(b: &[u8]) -> Option<(&'static str, u32, u32, Option<u32>)> {
    let header =
        le32(b, 14).filter(|size| matches!(size, 12 | 16 | 40 | 52 | 56 | 64 | 108 | 124))?;
    let (width, height) = if header == 12 {
        (le16(b, 18)?, le16(b, 20)?)
    } else {
        let signed = |v: u32| i32::from_le_bytes(v.to_le_bytes()).unsigned_abs();
        (signed(le32(b, 18)?), signed(le32(b, 22)?))
    };
    Some(("image/bmp", width, height, None))
}

/// Read the header of a PNG, JPEG, WebP, GIF or BMP image of at most
/// [`super::MAX_IMAGE_DECODE_BYTES`]. Gives `None` for any other data or an empty image.
pub fn probe_image_header(bytes: &[u8]) -> Option<ImageHeader> {
    if bytes.len() > super::MAX_IMAGE_DECODE_BYTES {
        return None;
    }
    let (mime, width, height, orientation) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(bytes)?
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        jpeg(bytes)?
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        webp(bytes)?
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ("image/gif", le16(bytes, 6)?, le16(bytes, 8)?, None)
    } else if bytes.starts_with(b"BM") {
        bmp(bytes)?
    } else {
        return None;
    };
    if width == 0 || height == 0 {
        return None;
    }
    let turned = matches!(orientation, Some(5..=8));
    let (width, height) = if turned {
        (height, width)
    } else {
        (width, height)
    };
    Some(ImageHeader {
        mime,
        width,
        height,
    })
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

    /// Put an EXIF orientation into an encoded PNG, JPEG or WebP image.
    fn with_orientation(format: ImageFormat, orientation: u16, big: bool) -> Vec<u8> {
        let bytes = encoded(format);
        let exif = tiff(big, orientation);
        match format {
            ImageFormat::Png => {
                let mut chunk = (exif.len() as u32).to_be_bytes().to_vec();
                chunk.extend(b"eXIf");
                chunk.extend(&exif);
                chunk.extend([0; 4]);
                [&bytes[..33], &chunk, &bytes[33..]].concat()
            }
            ImageFormat::Jpeg => {
                let mut app1 = vec![0xFF, 0xE1];
                app1.extend((exif.len() as u16 + 8).to_be_bytes());
                app1.extend(b"Exif\0\0");
                app1.extend(&exif);
                [&bytes[..2], &app1, &bytes[2..]].concat()
            }
            _ => {
                let mut chunk = b"EXIF".to_vec();
                chunk.extend((exif.len() as u32).to_le_bytes());
                chunk.extend(&exif);
                [&bytes[..], &chunk].concat()
            }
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
        ] {
            assert_eq!(probe_image_header(bytes), None);
        }
    }
}
