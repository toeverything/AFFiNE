use super::canvas_fallback::classify_single_grapheme;
use super::script_fallback::joins_next;
use crate::{
    BaseDirection, FontId, FontRun, GlyphId, LineLayout, Pixels, Point, ShapedGlyph, ShapedRun,
    has_rtl_or_bidi_controls, point, px,
};
use smallvec::SmallVec;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

pub(crate) fn next_canvas_size(cur: (u32, u32), req: (u32, u32)) -> (u32, u32) {
    let cap = |c: u32, r: u32| if r <= 256 && c <= 256 { c.max(r) } else { r };
    (cap(cur.0, req.0), cap(cur.1, req.1))
}

pub(crate) const CANVAS_FONT_BIT: usize = 1 << (usize::BITS - 1);
pub(crate) type DirectGrapheme = (usize, usize, usize, bool);
pub(crate) type DirectPlan = (Vec<DirectGrapheme>, SmallVec<[(Pixels, Pixels); 4]>);

pub(crate) fn plan_direct_line(
    text: &str,
    font_runs: &[FontRun],
    accept: impl Fn(&str, bool) -> bool,
) -> Option<Vec<DirectGrapheme>> {
    let mut out = Vec::new();
    let (mut r_i, mut r_end) = (0, font_runs.first().map_or(0, |r| r.len));
    for (start, grapheme) in text.grapheme_indices(true) {
        while start >= r_end {
            r_i += 1;
            r_end += font_runs.get(r_i)?.len;
        }
        let fid = font_runs[r_i].font_id;
        while font_runs.get(r_i + 1).is_some_and(|n| n.font_id == fid) {
            r_i += 1;
            r_end += font_runs[r_i].len;
        }
        let end = start + grapheme.len();
        if end > r_end || grapheme.chars().nth(1).is_some() {
            return None;
        }
        let fb =
            classify_single_grapheme(grapheme).filter(|f| accept(&text[start..], f.is_emoji))?;
        out.push((start, end, r_i, fb.emoji_presentation));
    }
    (!out.is_empty()).then_some(out)
}

#[allow(clippy::type_complexity)]
pub(crate) fn layout_direct_line(
    text: &str,
    font_size: Pixels,
    runs: &[FontRun],
    base_direction: BaseDirection,
    emoji_only: Option<bool>,
    with_context: impl FnOnce(
        &dyn Fn(&dyn Fn(&str) -> bool, SmallVec<[(Pixels, Pixels); 4]>) -> Option<DirectPlan>,
    ) -> Option<DirectPlan>,
    mut resolve_glyph: impl FnMut(FontId, &str, bool) -> Option<(FontId, GlyphId, f32)>,
) -> Option<LineLayout> {
    let emoji_only = emoji_only?;
    if text.is_empty()
        || text.bytes().any(|b| b.is_ascii())
        || !f32::from(font_size).is_finite()
        || font_size <= px(0.)
        || base_direction == BaseDirection::Rtl
        || has_rtl_or_bidi_controls(text)
        || runs.iter().any(|r| r.font_id.0 & CANVAS_FONT_BIT != 0)
        || runs.iter().try_fold(0usize, |a, r| a.checked_add(r.len)) != Some(text.len())
    {
        return None;
    }
    let (directs, metrics) = with_context(&|miss, m| {
        let p = plan_direct_line(text, runs, |t, e| (!emoji_only || e) && miss(t))?;
        Some((p, m))
    })?;
    let (mut out, mut x, mut asc, mut desc) = (Vec::<ShapedRun>::new(), px(0.), px(0.), px(0.));
    for (s, e, r, is_emoji) in directs {
        let (font_id, id, adv) = resolve_glyph(runs[r].font_id, &text[s..e], is_emoji)?;
        (asc, desc) = (asc.max(metrics[r].0), desc.max(metrics[r].1));
        let glyph = ShapedGlyph {
            id,
            position: point(x, px(0.)),
            index: s,
            is_emoji,
        };
        x += px(adv);
        match out.last_mut() {
            Some(last) if last.font_id == font_id => last.glyphs.push(glyph),
            _ => out.push(ShapedRun {
                font_id,
                glyphs: vec![glyph],
                bidi_level: 0,
            }),
        }
    }
    Some(LineLayout {
        font_size,
        width: x,
        ascent: asc,
        descent: desc,
        runs: out,
        len: text.len(),
        base_direction,
    })
}

#[derive(Debug, PartialEq)]
pub(crate) struct Candidate {
    pub(crate) source: Range<usize>,
    pub(crate) font_id: FontId,
    pub(crate) is_emoji: bool,
    pub(crate) color: bool,
    pub(crate) glyphs: Option<GlyphSpan>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct GlyphSpan {
    pub(crate) range: Range<usize>,
    pub(crate) position: Point<Pixels>,
    pub(crate) end_x: Pixels,
    pub(crate) contiguous: bool,
    pub(crate) missing: bool,
    pub(crate) native_color: bool,
}

pub(crate) fn collect_candidates(
    text: &str,
    font_runs: &[FontRun],
    layout: &LineLayout,
) -> Vec<Candidate> {
    let mut font_runs = font_runs.iter().peekable();
    let mut font_run = font_runs.next();
    let mut run_end = font_run.map_or(0, |run| run.len);
    let mut candidates: Vec<Candidate> = Vec::new();
    for (start, grapheme) in text.grapheme_indices(true) {
        while start >= run_end {
            font_run = font_runs.next();
            let Some(run) = font_run else { break };
            run_end += run.len;
        }
        let Some(run) = font_run else { break };
        // Paint-only run boundaries must not split a fallback grapheme.
        while let Some(next_run) = font_runs.next_if(|next| next.font_id == run.font_id) {
            run_end += next_run.len;
        }
        let end = start + grapheme.len();
        if end > run_end {
            continue;
        }
        let Some(fallback) = classify_single_grapheme(grapheme) else {
            continue;
        };
        if let Some(previous) = candidates.last_mut()
            && previous.source.end == start
            && previous.font_id == run.font_id
            && joins_next(&text[previous.source.clone()], grapheme)
        {
            previous.source.end = end;
            continue;
        }
        candidates.push(Candidate {
            source: start..end,
            font_id: run.font_id,
            is_emoji: fallback.is_emoji,
            color: fallback.emoji_presentation,
            glyphs: None,
        });
    }
    if candidates.is_empty() {
        return candidates;
    }

    let mut glyphs = layout
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter())
        .enumerate()
        .peekable();
    while let Some((index, glyph)) = glyphs.next() {
        let candidate_index =
            candidates.partition_point(|candidate| candidate.source.end <= glyph.index);
        let Some(candidate) = candidates
            .get_mut(candidate_index)
            .filter(|candidate| candidate.source.contains(&glyph.index))
        else {
            continue;
        };
        let span = candidate.glyphs.get_or_insert_with(|| GlyphSpan {
            range: index..index,
            position: glyph.position,
            end_x: glyph.position.x,
            contiguous: true,
            missing: false,
            native_color: true,
        });
        span.contiguous &= span.range.end == index;
        span.range.end = index + 1;
        span.end_x = glyphs
            .peek()
            .map_or(layout.width, |(_, next)| next.position.x);
        span.missing |= glyph.id.0 == 0;
        span.native_color &= glyph.is_emoji;
    }
    candidates
}

pub(crate) struct Replacement {
    pub(crate) glyph_range: Range<usize>,
    pub(crate) font_id: FontId,
    pub(crate) glyph: ShapedGlyph,
    pub(crate) width_delta: Pixels,
}

struct Segment {
    font_id: FontId,
    length: usize,
}

/// Ranges refer to the original flattened glyph stream and must be sorted,
/// non-overlapping, nonempty, and in bounds.
pub(crate) fn apply_replacements(layout: &mut LineLayout, replacements: Vec<Replacement>) {
    if replacements.is_empty() {
        return;
    }

    let mut replacements = replacements.into_iter().peekable();
    let mut original_index = 0;
    let mut consumed_end = 0;
    let mut shift = Pixels::ZERO;
    let mut segments_by_run: SmallVec<[SmallVec<[Segment; 4]>; 4]> = SmallVec::new();
    let mut spare_buffers: SmallVec<[Vec<ShapedGlyph>; 4]> = SmallVec::new();
    let mut final_run_count = 0;

    layout.runs.retain_mut(|run| {
        let mut segments: SmallVec<[Segment; 4]> = SmallVec::new();
        run.glyphs.retain_mut(|glyph| {
            let index = original_index;
            original_index += 1;
            if index < consumed_end {
                return false;
            }

            let font_id = if let Some(replacement) =
                replacements.next_if(|replacement| replacement.glyph_range.start == index)
            {
                consumed_end = replacement.glyph_range.end;
                *glyph = replacement.glyph;
                glyph.position.x += shift;
                shift += replacement.width_delta;
                replacement.font_id
            } else {
                glyph.position.x += shift;
                run.font_id
            };

            if let Some(segment) = segments.last_mut().filter(|last| last.font_id == font_id) {
                segment.length += 1;
            } else {
                segments.push(Segment { font_id, length: 1 });
            }
            true
        });

        if segments.is_empty() {
            spare_buffers.push(std::mem::take(&mut run.glyphs));
            false
        } else {
            final_run_count += segments.len();
            segments_by_run.push(segments);
            true
        }
    });
    layout.width += shift;

    let source_run_count = layout.runs.len();
    layout.runs.resize_with(final_run_count, || ShapedRun {
        font_id: FontId(0),
        glyphs: Vec::new(),
        bidi_level: 0,
    });

    // Every destination is at or after its source. Expanding from the right
    // therefore cannot overwrite an original run that still needs processing.
    let mut destination_end = final_run_count;
    for (source_index, segments) in (0..source_run_count).zip(segments_by_run).rev() {
        let destination_start = destination_end - segments.len();
        let source_bidi_level = layout.runs[source_index].bidi_level;
        let mut glyph_end = layout.runs[source_index].glyphs.len();
        for (segment_index, segment) in segments.into_iter().enumerate().rev() {
            let destination_index = destination_start + segment_index;
            if segment_index == 0 {
                layout.runs[source_index].font_id = segment.font_id;
                layout.runs.swap(source_index, destination_index);
            } else {
                let glyph_start = glyph_end - segment.length;
                let mut glyphs = spare_buffers.pop().unwrap_or_default();
                glyphs.extend(
                    layout.runs[source_index]
                        .glyphs
                        .drain(glyph_start..glyph_end),
                );
                layout.runs[destination_index] = ShapedRun {
                    font_id: segment.font_id,
                    glyphs,
                    bidi_level: source_bidi_level,
                };
                glyph_end = glyph_start;
            }
        }
        destination_end = destination_start;
    }
}
