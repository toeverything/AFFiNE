use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug)]
pub(super) struct Boundary {
    pub(super) byte: usize,
    pub(super) utf16: u64,
}

// Leave one byte each for the enum tag and the inline length.
const INLINE_BMP_SLOTS: usize = 2 * size_of::<Vec<Boundary>>() - 2;
const _: () = assert!(3 * (INLINE_BMP_SLOTS - 1) <= u8::MAX as usize);

#[inline(always)]
fn inline_bytes(len: u8, bytes: &[u8; INLINE_BMP_SLOTS]) -> &[u8] {
    &bytes[..=usize::from(len).min(INLINE_BMP_SLOTS - 1)]
}

#[derive(Debug)]
enum BiIndexInner {
    Ascii {
        len: usize,
    },
    InlineBmp {
        len: u8,
        bytes: [u8; INLINE_BMP_SLOTS],
    },
    Bmp {
        bytes: Box<[u32]>,
    },
    Unicode {
        chars: Box<[Boundary]>,
        graphemes: Vec<Boundary>,
    },
}

#[inline]
fn is_single_bmp_grapheme_scalar(cp: u32) -> bool {
    // Unicode 17.0: these scalars have Grapheme_Cluster_Break=Other, except for TAB and LF.
    // They have neither Indic_Conjunct_Break nor Extended_Pictographic properties.
    // In UAX #29, GB4 and GB5 split controls, and GB999 splits the remaining pairs.
    matches!(
        cp,
        0x0009
            | 0x000a
            | 0x0020..=0x007e
            | 0x00b7
            | 0x00c0..=0x024f
            | 0x2010..=0x2027
            | 0x3000..=0x3029
            | 0x3031..=0x303c
            | 0x303e..=0x303f
            | 0x3041..=0x3096
            | 0x30a1..=0x30fa
            | 0x30fc
            | 0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xff01..=0xff5e
    )
}

#[cfg(test)]
#[inline]
fn is_single_bmp_grapheme(ch: char) -> bool {
    is_single_bmp_grapheme_scalar(u32::from(ch))
}

/// Returns the UTF-8 byte length of the scalar at `i` when it is a single BMP grapheme.
/// Caller must pass a valid UTF-8 slice and a character boundary `i < bytes.len()`.
#[inline(always)]
fn bmp_char_len(bytes: &[u8], i: usize) -> Option<usize> {
    let b0 = bytes[i];
    if b0 < 0x80 {
        return (b0 == b'\t' || b0 == b'\n' || (0x20..=0x7e).contains(&b0)).then_some(1);
    }
    if (0xe5..=0xe9).contains(&b0) {
        // UTF-8 leading bytes 0xE5..=0xE9 cover U+5000..=U+9FFF, all inside U+4E00..=U+9FFF.
        return Some(3);
    }
    if b0 == 0xe4 && bytes.get(i + 1).is_some_and(|&b1| b1 >= 0xb8) {
        // UTF-8 0xE4 0xB8..=0xBF covers U+4E00..=U+4FFF, all inside U+4E00..=U+9FFF.
        return Some(3);
    }
    if b0 >= 0xf0 {
        return None;
    }
    if b0 < 0xe0 {
        let &b1 = bytes.get(i + 1)?;
        let cp = (u32::from(b0 & 0x1f) << 6) | u32::from(b1 & 0x3f);
        return is_single_bmp_grapheme_scalar(cp).then_some(2);
    }
    let &b1 = bytes.get(i + 1)?;
    let &b2 = bytes.get(i + 2)?;
    let cp = (u32::from(b0 & 0x0f) << 12) | (u32::from(b1 & 0x3f) << 6) | u32::from(b2 & 0x3f);
    is_single_bmp_grapheme_scalar(cp).then_some(3)
}

#[inline]
fn bmp_byte_len(len: usize) -> Option<u32> {
    u32::try_from(len).ok()
}

/// Character and extended-grapheme boundaries, including a sentinel at the end.
/// Interior offsets snap towards the beginning of the character or grapheme.
#[derive(Debug)]
pub struct TextBiIndex(BiIndexInner);

impl TextBiIndex {
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        if bytes.is_ascii() && (!bytes.contains(&b'\r') || !bytes.windows(2).any(|w| w == b"\r\n"))
        {
            return Self(BiIndexInner::Ascii { len: bytes.len() });
        }
        Self::new_bmp(text).unwrap_or_else(|| Self::new_unicode(text))
    }

    #[inline]
    fn new_bmp(text: &str) -> Option<Self> {
        let end = bmp_byte_len(text.len())?;
        let src = text.as_bytes();
        let mut inline = [0u8; INLINE_BMP_SLOTS];
        let mut i = 0;
        for (len, slot) in inline[..INLINE_BMP_SLOTS - 1].iter_mut().enumerate() {
            if i == src.len() {
                *slot = i as u8;
                return Some(Self(BiIndexInner::InlineBmp {
                    len: len as u8,
                    bytes: inline,
                }));
            }
            let step = bmp_char_len(src, i)?;
            *slot = i as u8;
            i += step;
        }
        if i == src.len() {
            inline[INLINE_BMP_SLOTS - 1] = i as u8;
            return Some(Self(BiIndexInner::InlineBmp {
                len: (INLINE_BMP_SLOTS - 1) as u8,
                bytes: inline,
            }));
        }

        // Spill once to the heap and continue from the current byte offset in one pass.
        let mut bytes = Vec::with_capacity(INLINE_BMP_SLOTS + (src.len() - i) / 3);
        bytes.extend(inline[..INLINE_BMP_SLOTS - 1].iter().map(|&b| u32::from(b)));
        while i < src.len() {
            let step = bmp_char_len(src, i)?;
            bytes.push(i as u32);
            i += step;
        }
        bytes.push(end);
        Some(Self(BiIndexInner::Bmp {
            bytes: bytes.into_boxed_slice(),
        }))
    }

    fn new_unicode(text: &str) -> Self {
        let char_capacity = text.chars().count() + 1;
        let mut chars = Vec::with_capacity(char_capacity);
        let mut graphemes = Vec::with_capacity(char_capacity);
        let mut utf16 = 0;
        for (start, cluster) in text.grapheme_indices(true) {
            graphemes.push(Boundary { byte: start, utf16 });
            for (offset, ch) in cluster.char_indices() {
                chars.push(Boundary {
                    byte: start + offset,
                    utf16,
                });
                utf16 += ch.len_utf16() as u64;
            }
        }
        let end = Boundary {
            byte: text.len(),
            utf16,
        };
        chars.push(end);
        graphemes.push(end);
        Self(BiIndexInner::Unicode {
            chars: chars.into_boxed_slice(),
            graphemes,
        })
    }

    #[inline]
    pub fn is_ascii(&self) -> bool {
        matches!(self.0, BiIndexInner::Ascii { .. })
    }

    #[inline]
    pub fn utf16_len(&self) -> u64 {
        match &self.0 {
            BiIndexInner::Ascii { len } => *len as u64,
            BiIndexInner::InlineBmp { len, .. } => u64::from(*len),
            BiIndexInner::Bmp { bytes } => (bytes.len() - 1) as u64,
            BiIndexInner::Unicode { chars, .. } => chars.last().map_or(0, |b| b.utf16),
        }
    }

    #[inline]
    pub fn utf16_to_utf8_clamped(&self, offset: u64) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { len } => offset.min(*len as u64) as usize,
            BiIndexInner::InlineBmp { len, bytes } => {
                usize::from(inline_bytes(*len, bytes)[offset.min(u64::from(*len)) as usize])
            }
            BiIndexInner::Bmp { bytes } => {
                bytes[offset.min((bytes.len() - 1) as u64) as usize] as usize
            }
            BiIndexInner::Unicode { chars, .. } => {
                chars[chars.partition_point(|b| b.utf16 <= offset) - 1].byte
            }
        }
    }

    #[inline]
    pub fn utf8_to_utf16(&self, offset: usize) -> u64 {
        match &self.0 {
            BiIndexInner::Ascii { len } => offset.min(*len) as u64,
            BiIndexInner::InlineBmp { len, bytes } => {
                (inline_bytes(*len, bytes).partition_point(|&b| usize::from(b) <= offset) - 1)
                    as u64
            }
            BiIndexInner::Bmp { bytes } => {
                (bytes.partition_point(|&b| b as usize <= offset) - 1) as u64
            }
            BiIndexInner::Unicode { chars, .. } => {
                chars[chars.partition_point(|b| b.byte <= offset) - 1].utf16
            }
        }
    }

    #[inline]
    pub fn grapheme_count(&self) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { len } => *len,
            BiIndexInner::InlineBmp { len, .. } => usize::from(*len),
            BiIndexInner::Bmp { bytes } => bytes.len() - 1,
            BiIndexInner::Unicode { graphemes, .. } => graphemes.len() - 1,
        }
    }

    #[inline]
    pub fn prev_grapheme_utf16(&self, offset: u64) -> u64 {
        match &self.0 {
            BiIndexInner::Unicode { graphemes, .. } => {
                graphemes[graphemes
                    .partition_point(|b| b.utf16 < offset.min(self.utf16_len()))
                    .saturating_sub(1)]
                .utf16
            }
            _ => offset.min(self.utf16_len()).saturating_sub(1),
        }
    }

    #[inline]
    pub fn next_grapheme_utf16(&self, offset: u64) -> u64 {
        match &self.0 {
            BiIndexInner::Unicode { graphemes, .. } => {
                graphemes[graphemes
                    .partition_point(|b| b.utf16 <= offset)
                    .min(graphemes.len() - 1)]
                .utf16
            }
            _ => offset.saturating_add(1).min(self.utf16_len()),
        }
    }

    #[inline]
    pub fn snap_to_grapheme_boundary_utf16(&self, offset: u64) -> u64 {
        match &self.0 {
            BiIndexInner::Unicode { graphemes, .. } => {
                graphemes[graphemes.partition_point(|b| b.utf16 <= offset) - 1].utf16
            }
            _ => offset.min(self.utf16_len()),
        }
    }

    #[inline]
    pub(super) fn grapheme_byte(&self, i: usize) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { .. } => i,
            BiIndexInner::InlineBmp { len, bytes } => usize::from(inline_bytes(*len, bytes)[i]),
            BiIndexInner::Bmp { bytes } => bytes[i] as usize,
            BiIndexInner::Unicode { graphemes, .. } => graphemes[i].byte,
        }
    }

    #[inline]
    pub(super) fn grapheme_utf16(&self, i: usize) -> u64 {
        debug_assert!(i <= self.grapheme_count());
        match &self.0 {
            BiIndexInner::Unicode { graphemes, .. } => graphemes[i].utf16,
            _ => i as u64,
        }
    }

    #[inline]
    pub(super) fn exact_grapheme_at_byte(&self, byte: usize) -> Option<usize> {
        match &self.0 {
            BiIndexInner::Ascii { len } => (byte <= *len).then_some(byte),
            BiIndexInner::InlineBmp { len, bytes } => inline_bytes(*len, bytes)
                .binary_search(&u8::try_from(byte).ok()?)
                .ok(),
            BiIndexInner::Bmp { bytes } => bytes.binary_search(&u32::try_from(byte).ok()?).ok(),
            BiIndexInner::Unicode { graphemes, .. } => {
                graphemes.binary_search_by_key(&byte, |b| b.byte).ok()
            }
        }
    }

    #[inline]
    pub(super) fn grapheme_at_or_before_byte_in(&self, range: Range<usize>, byte: usize) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { .. } => {
                let count = byte
                    .saturating_add(1)
                    .saturating_sub(range.start)
                    .min(range.len());
                range.start + count.saturating_sub(1)
            }
            BiIndexInner::InlineBmp { len, bytes } => {
                let slice = &inline_bytes(*len, bytes)[range.clone()];
                range.start
                    + slice
                        .partition_point(|&b| usize::from(b) <= byte)
                        .saturating_sub(1)
            }
            BiIndexInner::Bmp { bytes } => {
                let slice = &bytes[range.clone()];
                range.start
                    + slice
                        .partition_point(|&b| b as usize <= byte)
                        .saturating_sub(1)
            }
            BiIndexInner::Unicode { graphemes, .. } => {
                let slice = &graphemes[range.clone()];
                range.start + slice.partition_point(|b| b.byte <= byte).saturating_sub(1)
            }
        }
    }

    #[inline]
    pub(super) fn grapheme_before_end_byte_in(
        &self,
        range: Range<usize>,
        end_byte: usize,
    ) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { .. } => end_byte.clamp(range.start, range.end),
            BiIndexInner::InlineBmp { len, bytes } => {
                let slice = &inline_bytes(*len, bytes)[range.clone()];
                range.start + slice.partition_point(|&b| usize::from(b) < end_byte)
            }
            BiIndexInner::Bmp { bytes } => {
                let slice = &bytes[range.clone()];
                range.start + slice.partition_point(|&b| (b as usize) < end_byte)
            }
            BiIndexInner::Unicode { graphemes, .. } => {
                let slice = &graphemes[range.clone()];
                range.start + slice.partition_point(|b| b.byte < end_byte)
            }
        }
    }

    #[inline]
    pub(super) fn grapheme_at_or_before_byte(&self, byte: usize) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { len } => byte.min(*len),
            BiIndexInner::InlineBmp { len, bytes } => {
                let bytes = inline_bytes(*len, bytes);
                usize::from(bytes[bytes.partition_point(|&b| usize::from(b) <= byte) - 1])
            }
            BiIndexInner::Bmp { bytes } => {
                bytes[bytes.partition_point(|&b| b as usize <= byte) - 1] as usize
            }
            BiIndexInner::Unicode { graphemes, .. } => {
                let i = graphemes
                    .partition_point(|b| b.byte <= byte)
                    .saturating_sub(1);
                graphemes[i].byte
            }
        }
    }

    #[inline]
    pub(super) fn grapheme_range_for_bytes(
        &self,
        start_byte: usize,
        end_byte: usize,
    ) -> Range<usize> {
        match &self.0 {
            BiIndexInner::Ascii { len } => (start_byte.min(*len) + 1)..(end_byte.min(*len) + 1),
            BiIndexInner::InlineBmp { len, bytes } => {
                let bytes = inline_bytes(*len, bytes);
                bytes.partition_point(|&b| usize::from(b) <= start_byte)
                    ..bytes.partition_point(|&b| usize::from(b) <= end_byte)
            }
            BiIndexInner::Bmp { bytes } => {
                bytes.partition_point(|&b| b as usize <= start_byte)
                    ..bytes.partition_point(|&b| b as usize <= end_byte)
            }
            BiIndexInner::Unicode { graphemes, .. } => {
                let first = graphemes.partition_point(|b| b.byte <= start_byte);
                let last = graphemes.partition_point(|b| b.byte <= end_byte);
                first..last
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_unicode_parity(text: &str) {
        let index = TextBiIndex::new(text);
        let reference = TextBiIndex::new_unicode(text);
        assert_eq!(index.is_ascii(), reference.is_ascii(), "{text:?}");
        assert_eq!(index.utf16_len(), reference.utf16_len(), "{text:?}");
        assert_eq!(
            index.grapheme_count(),
            reference.grapheme_count(),
            "{text:?}"
        );
        let count = reference.grapheme_count();
        let offsets = 0..=text.len() + 1;
        for byte in offsets.clone().chain([usize::MAX]) {
            assert_eq!(
                index.utf8_to_utf16(byte),
                reference.utf8_to_utf16(byte),
                "{text:?}"
            );
            assert_eq!(
                index.exact_grapheme_at_byte(byte),
                reference.exact_grapheme_at_byte(byte),
                "{text:?}"
            );
            assert_eq!(
                index.grapheme_at_or_before_byte(byte),
                reference.grapheme_at_or_before_byte(byte),
                "{text:?}"
            );
            for range in [0..0, 0..count + 1, 1..count, count..count + 1] {
                assert_eq!(
                    index.grapheme_at_or_before_byte_in(range.clone(), byte),
                    reference.grapheme_at_or_before_byte_in(range.clone(), byte),
                    "{text:?}",
                );
                assert_eq!(
                    index.grapheme_before_end_byte_in(range.clone(), byte),
                    reference.grapheme_before_end_byte_in(range, byte),
                    "{text:?}",
                );
            }
            for start in [0, byte, text.len(), usize::MAX] {
                assert_eq!(
                    index.grapheme_range_for_bytes(start, byte),
                    reference.grapheme_range_for_bytes(start, byte),
                    "{text:?}",
                );
            }
        }
        for utf16 in (0..=reference.utf16_len() + 1).chain([1 << 32, u64::MAX]) {
            assert_eq!(
                index.utf16_to_utf8_clamped(utf16),
                reference.utf16_to_utf8_clamped(utf16),
                "{text:?}"
            );
            assert_eq!(
                index.prev_grapheme_utf16(utf16),
                reference.prev_grapheme_utf16(utf16),
                "{text:?}"
            );
            assert_eq!(
                index.next_grapheme_utf16(utf16),
                reference.next_grapheme_utf16(utf16),
                "{text:?}"
            );
            assert_eq!(
                index.snap_to_grapheme_boundary_utf16(utf16),
                reference.snap_to_grapheme_boundary_utf16(utf16),
                "{text:?}"
            );
        }
        for i in 0..=count {
            assert_eq!(
                index.grapheme_byte(i),
                reference.grapheme_byte(i),
                "{text:?}"
            );
            assert_eq!(
                index.grapheme_utf16(i),
                reference.grapheme_utf16(i),
                "{text:?}"
            );
        }
    }

    #[test]
    fn bmp_whitelist_preserves_uax29_boundaries_and_all_index_methods() {
        assert_eq!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0));
        let witnesses = [
            '\t', '\n', ' ', 'A', '~', '\u{00b7}', 'À', '\u{24f}', '\u{2010}', '–', '—', '‘', '’',
            '“', '”', '•', '…', '\u{2027}', '\u{3000}', '\u{3029}', '\u{3031}', '\u{303c}',
            '\u{303e}', '\u{303f}', 'ぁ', 'ゖ', 'ァ', 'ヺ', 'ー', '㐀', '䶿', '一', '\u{9fff}',
            '！', '～',
        ];
        let mut text = String::with_capacity(9);
        for ch in (0..=u32::from(char::MAX))
            .filter_map(char::from_u32)
            .filter(|&ch| is_single_bmp_grapheme(ch))
        {
            assert_eq!(ch.len_utf16(), 1);
            assert_ne!(ch, '\r');
            for other in std::iter::once(ch).chain(witnesses) {
                for sample in [
                    [ch, other].as_slice(),
                    &[other, ch],
                    &[ch, other, ch],
                    &[other, ch, other],
                ] {
                    text.clear();
                    text.extend(sample);
                    assert!(
                        text.grapheme_indices(true)
                            .map(|(byte, _)| byte)
                            .eq(text.char_indices().map(|(byte, _)| byte)),
                        "invalid BMP boundaries for {text:?} (U+{:04X}, U+{:04X})",
                        u32::from(ch),
                        u32::from(other),
                    );
                }
            }
            text.clear();
            text.extend(['中', ch, 'A']);
            assert_unicode_parity(&text);
        }

        // Verify newly whitelisted punctuation against non-BMP, combining, and control boundaries.
        let added = std::iter::once('\u{00b7}')
            .chain('\u{2010}'..='\u{2027}')
            .chain(std::iter::once('\u{30fc}'));
        let fallback_witnesses = ["\u{200d}", "\u{fe0f}", "\u{0301}", "\r\n", "🇨🇳", "😀", "👨‍👩‍👧‍👦"];
        for ch in added {
            for witness in fallback_witnesses {
                for sample in [format!("{ch}{witness}"), format!("{witness}{ch}")] {
                    assert!(
                        matches!(TextBiIndex::new(&sample).0, BiIndexInner::Unicode { .. }),
                        "{sample:?}"
                    );
                    assert_unicode_parity(&sample);
                }
            }
        }
    }

    #[test]
    fn bmp_storage_limits_and_unicode_fallback_preserve_index_methods() {
        assert_eq!(bmp_byte_len(u32::MAX as usize), Some(u32::MAX));
        if let Some(overflow) = (u32::MAX as usize).checked_add(1) {
            assert_eq!(bmp_byte_len(overflow), None);
        }
        assert_eq!(size_of::<TextBiIndex>(), 2 * size_of::<Vec<Boundary>>());

        let full = "中".repeat(INLINE_BMP_SLOTS - 1);
        let spill = "日".repeat(INLINE_BMP_SLOTS);
        let spill_plus_one = "文".repeat(INLINE_BMP_SLOTS + 1);
        let long_120 = "中文段落标点测试。".repeat(14);
        let long_300 = "汉".repeat(300);
        let short_punct = "“中文”‘测试’—省略…间隔·长音ー";
        let long_punct = format!("{}“引言”—补充…细节·长音ー", "中文段落测试".repeat(10));
        assert!(
            matches!(TextBiIndex::new(&full).0, BiIndexInner::InlineBmp { len, .. } if usize::from(len) == INLINE_BMP_SLOTS - 1)
        );
        assert!(
            matches!(TextBiIndex::new(&spill).0, BiIndexInner::Bmp { ref bytes } if bytes.len() == INLINE_BMP_SLOTS + 1)
        );
        assert!(matches!(
            TextBiIndex::new(short_punct).0,
            BiIndexInner::InlineBmp { .. }
        ));
        assert!(matches!(
            TextBiIndex::new(&long_punct).0,
            BiIndexInner::Bmp { .. }
        ));
        for text in [
            full.as_str(),
            spill.as_str(),
            spill_plus_one.as_str(),
            long_120.as_str(),
            long_300.as_str(),
            short_punct,
            long_punct.as_str(),
            &"字".repeat(85),
            &format!("{}a", "字".repeat(85)),
            &"段落。ABC".repeat(20),
        ] {
            assert_unicode_parity(text);
        }
        for len in [255, 256] {
            let text = format!("{}{}", "字".repeat(85), "a".repeat(len - 255));
            assert_eq!(text.len(), len);
            assert!(
                matches!(TextBiIndex::new(&text).0, BiIndexInner::Bmp { ref bytes } if bytes.last() == Some(&(len as u32)))
            );
        }

        // Verify the 0xE4..=0xE9 CJK fast-path byte boundaries.
        for (ch, expect_inline) in [
            ('\u{4dbf}', true),
            ('\u{4dc0}', false),
            ('\u{4dff}', false),
            ('\u{4e00}', true),
            ('\u{4fff}', true),
            ('\u{5000}', true),
            ('\u{9fff}', true),
            ('\u{a000}', false),
        ] {
            let sample = format!("中{ch}文");
            let index = TextBiIndex::new(&sample);
            assert_eq!(
                matches!(index.0, BiIndexInner::InlineBmp { .. }),
                expect_inline,
                "U+{:04X}",
                u32::from(ch)
            );
            assert_unicode_parity(&sample);
        }

        for unsupported in [
            "\u{301}",
            "\u{302a}",
            "\u{3099}",
            "\u{200d}",
            "\r",
            "\r\n",
            "😀",
            "🇨🇳",
            "가",
            "👩‍💻",
            "〽",
        ] {
            for prefix in ["中", &full, &spill, &"字".repeat(85)] {
                let text = format!("{prefix}{unsupported}A");
                assert!(
                    matches!(TextBiIndex::new(&text).0, BiIndexInner::Unicode { .. }),
                    "{text:?}"
                );
                assert_unicode_parity(&text);
            }
        }
    }

    #[test]
    fn text_bi_index_clamps_characters_and_moves_by_extended_grapheme() {
        let text = "A中😀👨‍👩‍👧‍👦";
        let index = TextBiIndex::new(text);
        assert_eq!((index.utf16_len(), index.grapheme_count()), (15, 4));
        for (byte, _) in text
            .char_indices()
            .chain(std::iter::once((text.len(), ' ')))
        {
            let expected = text[..byte].encode_utf16().count() as u64;
            assert_eq!(index.utf8_to_utf16(byte), expected);
            assert_eq!(index.utf16_to_utf8_clamped(expected), byte);
        }
        assert_eq!(index.utf16_to_utf8_clamped(3), "A中".len());
        assert_eq!(index.utf8_to_utf16(5), 2);
        assert_eq!(index.utf16_to_utf8_clamped(u64::MAX), text.len());
        assert_eq!(index.utf8_to_utf16(usize::MAX), 15);
        assert_eq!(index.prev_grapheme_utf16(15), 4);
        assert_eq!(index.next_grapheme_utf16(4), 15);
        for inside in 5..15 {
            assert_eq!(index.prev_grapheme_utf16(inside), 4);
            assert_eq!(index.snap_to_grapheme_boundary_utf16(inside), 4);
            assert_eq!(index.next_grapheme_utf16(inside), 15);
        }
        let empty = TextBiIndex::new("");
        assert_eq!(
            (empty.prev_grapheme_utf16(1), empty.next_grapheme_utf16(0)),
            (0, 0)
        );
    }

    #[test]
    fn character_and_grapheme_boundaries_match_for_each_script() {
        for (text, utf16_boundaries, grapheme_boundaries) in [
            ("word", &[0, 1, 2, 3, 4][..], &[0, 1, 2, 3, 4][..]),
            ("中文段落", &[0, 1, 2, 3, 4][..], &[0, 1, 2, 3, 4][..]),
            ("😀👩‍💻", &[0, 2, 4, 5, 7][..], &[0, 2, 7][..]),
            ("e\u{0301}o\u{0308}", &[0, 1, 2, 3, 4][..], &[0, 2, 4][..]),
        ] {
            let index = TextBiIndex::new(text);
            let bytes = text.char_indices().map(|(offset, _)| offset);
            for (byte, &utf16) in bytes.chain([text.len()]).zip(utf16_boundaries) {
                assert_eq!(index.utf8_to_utf16(byte), utf16, "{text}");
                assert_eq!(index.utf16_to_utf8_clamped(utf16), byte, "{text}");
            }
            assert_eq!(
                index.grapheme_count() + 1,
                grapheme_boundaries.len(),
                "{text}"
            );
            for (offset, &utf16) in grapheme_boundaries.iter().enumerate() {
                assert_eq!(index.grapheme_utf16(offset), utf16, "{text}");
            }
        }
    }

    #[test]
    fn ascii_fast_index_handles_crlf_clamping_and_out_of_bounds() {
        let ascii = TextBiIndex::new("hello");
        assert!(ascii.is_ascii());
        assert_eq!(ascii.utf16_len(), 5);
        assert_eq!(ascii.grapheme_count(), 5);
        assert_eq!(ascii.utf16_to_utf8_clamped(u64::MAX), 5);
        assert_eq!(ascii.utf16_to_utf8_clamped((1u64 << 32) + 2), 5);
        assert_eq!(ascii.prev_grapheme_utf16(10), 4);
        assert_eq!(ascii.prev_grapheme_utf16(5), 4);
        assert_eq!(ascii.prev_grapheme_utf16(0), 0);
        assert_eq!(ascii.next_grapheme_utf16(10), 5);
        assert_eq!(ascii.snap_to_grapheme_boundary_utf16(10), 5);
        assert_eq!(ascii.grapheme_at_or_before_byte_in(1..4, 0), 1);
        assert_eq!(ascii.grapheme_at_or_before_byte_in(1..4, 2), 2);
        assert_eq!(ascii.grapheme_at_or_before_byte_in(1..4, 9), 3);
        assert_eq!(ascii.grapheme_before_end_byte_in(1..4, 0), 1);
        assert_eq!(ascii.grapheme_before_end_byte_in(1..4, 3), 3);
        assert_eq!(ascii.grapheme_before_end_byte_in(1..4, 9), 4);

        let crlf = TextBiIndex::new("a\r\nb");
        assert!(!crlf.is_ascii());
        assert_eq!((crlf.utf16_len(), crlf.grapheme_count()), (4, 3));
        assert_eq!(crlf.prev_grapheme_utf16(3), 1);
        assert_eq!(crlf.next_grapheme_utf16(1), 3);
        assert_eq!(crlf.snap_to_grapheme_boundary_utf16(2), 1);
    }
}
