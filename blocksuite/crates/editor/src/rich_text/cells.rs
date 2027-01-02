use std::ops::Range;

use ui::{Pixels, ShapedLine};
use unicode_bidi::{BidiInfo, Level};

use super::TextBiIndex;

/// Logical ends of a grapheme have decreasing x in an RTL run.
#[derive(Debug, PartialEq)]
pub(super) struct GraphemeCell {
    pub(super) source: Range<u64>,
    pub(super) leading: Pixels,
    pub(super) trailing: Pixels,
}

pub(super) fn visual_ranges(cells: &[GraphemeCell], source: Range<u64>) -> Vec<Range<Pixels>> {
    let first = cells.partition_point(|cell| cell.source.end <= source.start);
    let mut ranges: Vec<_> = cells[first..]
        .iter()
        .take_while(|c| c.source.start < source.end)
        .map(|c| c.leading.min(c.trailing)..c.leading.max(c.trailing))
        .collect();
    ranges.sort_by_key(|r| r.start);
    let mut merged = Vec::<Range<Pixels>>::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

#[inline]
fn push_ascii_cluster_cells(
    start_byte: usize,
    end_byte: usize,
    start_x: Pixels,
    end_x: Pixels,
    out: &mut Vec<GraphemeCell>,
) {
    let count = end_byte - start_byte;
    if count == 1 {
        out.push(GraphemeCell {
            source: start_byte as u64..end_byte as u64,
            leading: start_x,
            trailing: end_x,
        });
        return;
    }
    let mut leading = start_x;
    for n in 0..count {
        let trailing = if n + 1 == count {
            end_x
        } else {
            start_x + (end_x - start_x) * ((n + 1) as f32 / count as f32)
        };
        let b = (start_byte + n) as u64;
        out.push(GraphemeCell {
            source: b..b + 1,
            leading,
            trailing,
        });
        leading = trailing;
    }
}

#[allow(clippy::too_many_arguments)]
fn append_ascii_ltr_cells(
    shaped: &ShapedLine,
    bytes: &Range<usize>,
    inset_start: Pixels,
    left: Pixels,
    right: Pixels,
    out: &mut Vec<GraphemeCell>,
) -> bool {
    let base_len = out.len();
    let origin = left + inset_start;
    let mut cur: Option<(usize, Pixels)> = None;
    let mut prev_byte = 0;
    let mut prev_glyph_x = Pixels::ZERO;
    for g in shaped.runs.iter().flat_map(|r| &r.glyphs) {
        let Some(byte) = (g.index < bytes.len())
            .then(|| bytes.start.checked_add(g.index))
            .flatten()
            .filter(|&b| b < bytes.end)
        else {
            out.truncate(base_len);
            return false;
        };
        let x = (origin + g.position.x).clamp(left, right);
        if let Some((cur_byte, cur_x)) = cur {
            if byte < prev_byte || x < prev_glyph_x {
                out.truncate(base_len);
                return false;
            }
            if byte == prev_byte {
                continue;
            }
            push_ascii_cluster_cells(cur_byte, byte, cur_x, x, out);
            cur = Some((byte, x));
            prev_byte = byte;
            prev_glyph_x = x;
        } else {
            cur = Some((bytes.start, left));
            prev_byte = byte;
            prev_glyph_x = x;
        }
    }
    if let Some((cur_byte, cur_x)) = cur {
        push_ascii_cluster_cells(cur_byte, bytes.end, cur_x, right, out);
    } else if !bytes.is_empty() {
        push_ascii_cluster_cells(bytes.start, bytes.end, left, right, out);
    }
    true
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_fragment_cells(
    index: &TextBiIndex,
    shaped: &ShapedLine,
    bytes: &Range<usize>,
    inset_start: Pixels,
    is_chip: bool,
    base_rtl: Option<bool>,
    left: Pixels,
    right: Pixels,
    out: &mut Vec<GraphemeCell>,
) {
    if is_chip {
        out.push(GraphemeCell {
            source: index.utf8_to_utf16(bytes.start)..index.utf8_to_utf16(bytes.end),
            leading: left,
            trailing: right,
        });
        return;
    }
    if index.is_ascii()
        && shaped.text.is_ascii()
        && base_rtl != Some(true)
        && shaped.runs.iter().all(|r| !r.is_rtl())
        && append_ascii_ltr_cells(shaped, bytes, inset_start, left, right, out)
    {
        return;
    }
    append_general_cells(
        index,
        shaped,
        bytes,
        inset_start,
        base_rtl,
        left,
        right,
        out,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_general_cells(
    index: &TextBiIndex,
    shaped: &ShapedLine,
    bytes: &Range<usize>,
    inset_start: Pixels,
    base_rtl: Option<bool>,
    left: Pixels,
    right: Pixels,
    out: &mut Vec<GraphemeCell>,
) {
    if bytes.is_empty() {
        return;
    }
    let origin = left + inset_start;
    let max_byte = bytes.end.saturating_sub(1);
    let text_len = shaped.text.len().min(bytes.len());
    let mut clusters: Vec<_> = shaped
        .runs
        .iter()
        .flat_map(|r| &r.glyphs)
        .filter_map(|g| {
            let abs_byte = (g.index < text_len)
                .then(|| bytes.start.checked_add(g.index))
                .flatten()
                .filter(|&b| b < bytes.end)?;
            Some((
                index
                    .grapheme_at_or_before_byte(abs_byte)
                    .clamp(bytes.start, max_byte),
                (origin + g.position.x).clamp(left, right),
            ))
        })
        .collect();
    clusters.sort_by_key(|&(byte, x)| (byte, x));
    clusters.dedup_by_key(|entry| entry.0);
    if clusters.is_empty() {
        clusters.push((bytes.start, left));
    }
    // Recover visual extents independent of the order in which the
    // platform enumerates glyphs. Then walk those extents in logical order.
    clusters.sort_by_key(|&(_, x)| x);
    if let Some(first) = clusters.first_mut() {
        first.1 = left;
    }
    let mut edges: Vec<_> = clusters
        .iter()
        .enumerate()
        .map(|(i, &(byte, x))| {
            (
                byte,
                x,
                clusters.get(i + 1).map_or(right, |&(_, next)| next),
            )
        })
        .collect();
    edges.sort_by_key(|&(byte, _, _)| byte);
    if let Some(first) = edges.first_mut() {
        first.0 = bytes.start;
    }
    let bidi = (!shaped.text.is_ascii()).then(|| {
        let para_level = base_rtl.map(|rtl| if rtl { Level::rtl() } else { Level::ltr() });
        BidiInfo::new(shaped.text.as_ref(), para_level)
    });
    for (i, &(byte, mut start_x, mut end_x)) in edges.iter().enumerate() {
        let end = edges.get(i + 1).map_or(bytes.end, |c| c.0);
        if bidi
            .as_ref()
            .and_then(|b| {
                byte.checked_sub(bytes.start)
                    .and_then(|rel| b.levels.get(rel))
            })
            .is_some_and(|level| level.is_rtl())
        {
            std::mem::swap(&mut start_x, &mut end_x);
        }
        let range = index.grapheme_range_for_bytes(byte, end);
        let count = range.len();
        let mut leading = start_x;
        for (n, idx) in range.enumerate() {
            let trailing = if n + 1 == count {
                end_x
            } else {
                start_x + (end_x - start_x) * ((n + 1) as f32 / count as f32)
            };
            out.push(GraphemeCell {
                source: index.grapheme_utf16(idx - 1)..index.grapheme_utf16(idx),
                leading,
                trailing,
            });
            leading = trailing;
        }
    }
}
