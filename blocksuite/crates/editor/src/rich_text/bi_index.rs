use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug)]
pub(super) struct Boundary {
    pub(super) byte: usize,
    pub(super) utf16: u64,
}

#[derive(Debug)]
enum BiIndexInner {
    Ascii {
        len: usize,
    },
    Unicode {
        chars: Vec<Boundary>,
        graphemes: Vec<Boundary>,
    },
}

/// Character and extended-grapheme boundaries, including a sentinel at the end.
/// Interior offsets snap towards the beginning of the character or grapheme.
#[derive(Debug)]
pub struct TextBiIndex(BiIndexInner);

impl TextBiIndex {
    pub fn new(text: &str) -> Self {
        if text.is_ascii() && !text.as_bytes().windows(2).any(|w| w == b"\r\n") {
            return Self(BiIndexInner::Ascii { len: text.len() });
        }
        let mut chars = Vec::new();
        let mut graphemes = Vec::new();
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
        Self(BiIndexInner::Unicode { chars, graphemes })
    }

    pub fn is_ascii(&self) -> bool {
        matches!(self.0, BiIndexInner::Ascii { .. })
    }

    pub fn utf16_len(&self) -> u64 {
        match &self.0 {
            BiIndexInner::Ascii { len } => *len as u64,
            BiIndexInner::Unicode { chars, .. } => chars.last().map_or(0, |b| b.utf16),
        }
    }

    pub fn utf16_to_utf8_clamped(&self, offset: u64) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { len } => offset.min(*len as u64) as usize,
            BiIndexInner::Unicode { chars, .. } => {
                chars[chars.partition_point(|b| b.utf16 <= offset) - 1].byte
            }
        }
    }

    pub fn utf8_to_utf16(&self, offset: usize) -> u64 {
        match &self.0 {
            BiIndexInner::Ascii { len } => offset.min(*len) as u64,
            BiIndexInner::Unicode { chars, .. } => {
                chars[chars.partition_point(|b| b.byte <= offset) - 1].utf16
            }
        }
    }

    pub fn grapheme_count(&self) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { len } => *len,
            BiIndexInner::Unicode { graphemes, .. } => graphemes.len() - 1,
        }
    }

    pub fn prev_grapheme_utf16(&self, offset: u64) -> u64 {
        match &self.0 {
            BiIndexInner::Ascii { len } => offset.min(*len as u64).saturating_sub(1),
            BiIndexInner::Unicode { graphemes, .. } => {
                graphemes[graphemes
                    .partition_point(|b| b.utf16 < offset.min(self.utf16_len()))
                    .saturating_sub(1)]
                .utf16
            }
        }
    }

    pub fn next_grapheme_utf16(&self, offset: u64) -> u64 {
        match &self.0 {
            BiIndexInner::Ascii { len } => offset.saturating_add(1).min(*len as u64),
            BiIndexInner::Unicode { graphemes, .. } => {
                graphemes[graphemes
                    .partition_point(|b| b.utf16 <= offset)
                    .min(graphemes.len() - 1)]
                .utf16
            }
        }
    }

    pub fn snap_to_grapheme_boundary_utf16(&self, offset: u64) -> u64 {
        match &self.0 {
            BiIndexInner::Ascii { len } => offset.min(*len as u64),
            BiIndexInner::Unicode { graphemes, .. } => {
                graphemes[graphemes.partition_point(|b| b.utf16 <= offset) - 1].utf16
            }
        }
    }

    pub(super) fn grapheme_byte(&self, i: usize) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { .. } => i,
            BiIndexInner::Unicode { graphemes, .. } => graphemes[i].byte,
        }
    }

    pub(super) fn grapheme_utf16(&self, i: usize) -> u64 {
        match &self.0 {
            BiIndexInner::Ascii { .. } => i as u64,
            BiIndexInner::Unicode { graphemes, .. } => graphemes[i].utf16,
        }
    }

    pub(super) fn exact_grapheme_at_byte(&self, byte: usize) -> Option<usize> {
        match &self.0 {
            BiIndexInner::Ascii { len } => (byte <= *len).then_some(byte),
            BiIndexInner::Unicode { graphemes, .. } => {
                graphemes.binary_search_by_key(&byte, |b| b.byte).ok()
            }
        }
    }

    pub(super) fn grapheme_at_or_before_byte_in(&self, range: Range<usize>, byte: usize) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { .. } => {
                let count = byte
                    .saturating_add(1)
                    .saturating_sub(range.start)
                    .min(range.len());
                range.start + count.saturating_sub(1)
            }
            BiIndexInner::Unicode { graphemes, .. } => {
                let slice = &graphemes[range.clone()];
                range.start + slice.partition_point(|b| b.byte <= byte).saturating_sub(1)
            }
        }
    }

    pub(super) fn grapheme_before_end_byte_in(
        &self,
        range: Range<usize>,
        end_byte: usize,
    ) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { .. } => end_byte.clamp(range.start, range.end),
            BiIndexInner::Unicode { graphemes, .. } => {
                let slice = &graphemes[range.clone()];
                range.start + slice.partition_point(|b| b.byte < end_byte)
            }
        }
    }

    pub(super) fn grapheme_at_or_before_byte(&self, byte: usize) -> usize {
        match &self.0 {
            BiIndexInner::Ascii { len } => byte.min(*len),
            BiIndexInner::Unicode { graphemes, .. } => {
                let i = graphemes
                    .partition_point(|b| b.byte <= byte)
                    .saturating_sub(1);
                graphemes[i].byte
            }
        }
    }

    pub(super) fn grapheme_range_for_bytes(
        &self,
        start_byte: usize,
        end_byte: usize,
    ) -> Range<usize> {
        match &self.0 {
            BiIndexInner::Ascii { len } => (start_byte.min(*len) + 1)..(end_byte.min(*len) + 1),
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
