pub(super) fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else if is_avif(bytes) {
        Some("image/avif")
    } else {
        None
    }
}

fn is_avif(bytes: &[u8]) -> bool {
    let Some((file_type, mut rest)) = BoxHeader::read(bytes, true) else {
        return false;
    };
    let brand = |brand: &[u8]| matches!(brand, b"avif" | b"avis");
    let Some(major) = file_type.payload.get(..4) else {
        return false;
    };
    let Some(compatible) = file_type.payload.get(8..) else {
        return false;
    };
    if file_type.kind != b"ftyp"
        || !compatible.len().is_multiple_of(4)
        || !(brand(major) || compatible.chunks_exact(4).any(brand))
    {
        return false;
    }

    let mut has_meta = false;
    let mut has_media_data = false;
    while !rest.is_empty() {
        let Some((header, tail)) = BoxHeader::read(rest, true) else {
            return false;
        };
        match header.kind {
            b"meta" => {
                let Some(mut children) = header.payload.get(4..) else {
                    return false;
                };
                if children.is_empty() {
                    return false;
                }
                while !children.is_empty() {
                    let Some((child, tail)) = BoxHeader::read(children, false) else {
                        return false;
                    };
                    has_media_data |= child.kind == b"idat" && !child.payload.is_empty();
                    children = tail;
                }
                has_meta = true;
            }
            b"mdat" => has_media_data |= !header.payload.is_empty(),
            _ => {}
        }
        rest = tail;
    }
    has_meta && has_media_data
}

struct BoxHeader<'a> {
    kind: &'a [u8; 4],
    payload: &'a [u8],
}

impl<'a> BoxHeader<'a> {
    fn read(bytes: &'a [u8], allow_size_zero: bool) -> Option<(Self, &'a [u8])> {
        let size = u32::from_be_bytes(*bytes.first_chunk()?);
        let kind = bytes.get(4..)?.first_chunk()?;
        let (header_len, end) = match size {
            0 if allow_size_zero => (8, bytes.len()),
            0 => return None,
            1 => (
                16,
                usize::try_from(u64::from_be_bytes(*bytes.get(8..)?.first_chunk()?)).ok()?,
            ),
            size => (8, usize::try_from(size).ok()?),
        };
        let header_len = header_len + if kind == b"uuid" { 16 } else { 0 };
        let payload = bytes.get(header_len..end)?;
        Some((Self { kind, payload }, &bytes[end..]))
    }
}

#[cfg(test)]
mod tests {
    use super::sniff;

    #[test]
    fn avif_requires_complete_brands_metadata_and_media_data() {
        const META: &[u8] = b"\0\0\0\x14meta\0\0\0\0\0\0\0\x08free";
        const MDAT: &[u8] = b"\0\0\0\x09mdat\x01";
        for (ftyp, expected) in [
            (b"\0\0\0\x10ftypavif\0\0\0\0".as_slice(), Some("image/avif")),
            (b"\0\0\0\x14ftypmif1\0\0\0\0avis", Some("image/avif")),
            (
                b"\0\0\0\x01ftyp\0\0\0\0\0\0\0\x18avis\0\0\0\0",
                Some("image/avif"),
            ),
            (b"\0\0\0\x0cftypavis", None),
            (b"\0\0\0\x0dftypavif\0", None),
            (b"\0\0\0\x11ftypavif\0\0\0\0a", None),
            (b"\0\0\0\x10ftypmif1avif", None),
            (b"\0\0\0\x01ftyp\0\0\0\0\0\0\0\x10", None),
        ] {
            assert_eq!(sniff(&[ftyp, META, MDAT].concat()), expected, "{ftyp:?}");
        }

        let ftyp = b"\0\0\0\x10ftypavif\0\0\0\0".as_slice();
        for boxes in [
            vec![ftyp],
            vec![ftyp, META],
            vec![ftyp, MDAT],
            vec![ftyp, b"\0\0\0\x0cmeta\0\0\0\0", MDAT],
            vec![ftyp, META, &MDAT[..8]],
            vec![ftyp, META, b"\0\0\0\x08mdat"],
            vec![ftyp, META, MDAT, b"\0"],
        ] {
            assert_eq!(sniff(&boxes.concat()), None, "{boxes:?}");
        }
    }

    #[test]
    fn avif_checks_box_sizes_and_requires_media_data() {
        let ftyp = b"\0\0\0\x10ftypavif\0\0\0\0".as_slice();
        let mdat = b"\0\0\0\x09mdat\x01".as_slice();
        for (name, meta, after_meta, expected) in [
            (
                "empty item data",
                b"\0\0\0\x14meta\0\0\0\0\0\0\0\x08idat".as_slice(),
                b"".as_slice(),
                None,
            ),
            (
                "truncated child after item data",
                b"\0\0\0\x1dmeta\0\0\0\0\0\0\0\x09idat\x01\0\0\0\x09free",
                mdat,
                None,
            ),
            (
                "trailing byte",
                b"\0\0\0\x16meta\0\0\0\0\0\0\0\x09idat\x01\xff",
                mdat,
                None,
            ),
            ("short FullBox header", b"\0\0\0\x0bmeta\0\0\0", mdat, None),
            ("no children", b"\0\0\0\x0cmeta\0\0\0\0", mdat, None),
            (
                "nested item data has size zero",
                b"\0\0\0\x15meta\0\0\0\0\0\0\0\0idat\x01",
                b"\0\0\0\x08free",
                None,
            ),
            (
                "nested free box has size zero",
                b"\0\0\0\x14meta\0\0\0\0\0\0\0\0free",
                mdat,
                None,
            ),
            (
                "final media data extends to the end of the file",
                b"\0\0\0\x14meta\0\0\0\0\0\0\0\x08free",
                b"\0\0\0\0mdat\x01",
                Some("image/avif"),
            ),
            (
                "meta and item data use extended sizes",
                b"\0\0\0\x01meta\0\0\0\0\0\0\0\x25\0\0\0\0\0\0\0\x01idat\0\0\0\0\0\0\0\x11\x01",
                b"",
                Some("image/avif"),
            ),
        ] {
            assert_eq!(
                sniff(&[ftyp, meta, after_meta].concat()),
                expected,
                "{name}"
            );
        }
    }
}
