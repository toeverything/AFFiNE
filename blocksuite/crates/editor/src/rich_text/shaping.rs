use std::cell::Cell;
use std::ops::Range;
use std::sync::Arc;

use ui::{
    Bounds, FontFallbacks, FontStyle, FontWeight, Hsla, LineText, Pixels, RenderImage, ShapedLine,
    Size, TextRun, WindowTextSystem, point, px, size,
};
use unicode_bidi::BidiInfo;

use crate::i18n::Key;

use super::{
    DecorationKind, InlineDecoration, PAGE_PREFIX, ParagraphView, RichParagraphStyle, RichSpan,
    TextBiIndex, reference_trailing_inset, span_color,
};

pub(super) fn is_complex_bidi(ch: char) -> bool {
    matches!(
        ch,
        '\u{0590}'..='\u{109F}' | '\u{1780}'..='\u{17FF}' | '\u{200C}'..='\u{206F}'
            | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}'
    )
}

pub(super) fn is_wide_cjk(ch: char) -> bool {
    matches!(
        ch,
        '\u{2E80}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}' | '\u{F900}'..='\u{FAFF}'
            | '\u{FF01}'..='\u{FF60}' | '\u{FFE0}'..='\u{FFE6}'
    )
}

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
        let byte = (bytes.start + g.index).min(bytes.end);
        if byte >= bytes.end {
            out.truncate(base_len);
            return false;
        }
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
fn append_general_cells(
    index: &TextBiIndex,
    shaped: &ShapedLine,
    bytes: &Range<usize>,
    inset_start: Pixels,
    base_rtl: Option<bool>,
    left: Pixels,
    right: Pixels,
    out: &mut Vec<GraphemeCell>,
) {
    let origin = left + inset_start;
    let mut clusters: Vec<_> = shaped
        .runs
        .iter()
        .flat_map(|r| &r.glyphs)
        .map(|g| {
            (
                index
                    .grapheme_at_or_before_byte(bytes.start + g.index)
                    .max(bytes.start),
                (origin + g.position.x).clamp(left, right),
            )
        })
        .collect();
    clusters.sort_by_key(|&(byte, x)| (byte, x));
    clusters.dedup_by_key(|entry| entry.0);
    if clusters.is_empty() {
        clusters.push((bytes.start, left));
    }
    // First recover visual extents independent of the order in which the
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
    let para_level = base_rtl.map(|rtl| {
        if rtl {
            unicode_bidi::Level::rtl()
        } else {
            unicode_bidi::Level::ltr()
        }
    });
    let levels = (!shaped.text.is_ascii()).then(|| BidiInfo::new(shaped.text.as_ref(), para_level));
    for (i, &(byte, mut start_x, mut end_x)) in edges.iter().enumerate() {
        let end = edges.get(i + 1).map_or(bytes.end, |c| c.0);
        if levels
            .as_ref()
            .is_some_and(|b| b.levels[byte - bytes.start].is_rtl())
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

pub(super) struct StyledFragment<'a> {
    pub(super) spans: &'a [RichSpan],
    pub(super) bytes: Range<usize>,
    pub(super) shaped: ShapedLine,
    pub(super) inset_start: Pixels,
    pub(super) inset_end: Pixels,
    pub(super) math: Option<(Arc<RenderImage>, Size<Pixels>, Pixels)>,
    pub(super) base_rtl: Option<bool>,
}

impl StyledFragment<'_> {
    pub(super) fn is_monotonic_ltr_run(&self) -> bool {
        if self.width() < Pixels::ZERO {
            return false;
        }
        if self.spans.first().is_some_and(|sp| sp.chip) {
            return true;
        }
        let mut prev = px(f32::NEG_INFINITY);
        self.base_rtl != Some(true)
            && self.shaped.runs.iter().all(|r| {
                !r.is_rtl()
                    && r.glyphs.iter().all(|g| {
                        let ok = g.position.x >= prev;
                        prev = g.position.x;
                        ok
                    })
            })
    }

    pub(super) fn width(&self) -> Pixels {
        let body = self
            .math
            .as_ref()
            .map_or_else(|| self.shaped.width(), |(_, sz, _)| sz.width);
        self.inset_start + body + self.inset_end
    }

    pub(super) fn cells(
        &self,
        index: &TextBiIndex,
        left: Pixels,
        right: Pixels,
    ) -> Vec<GraphemeCell> {
        let mut out = Vec::new();
        append_fragment_cells(
            index,
            &self.shaped,
            &self.bytes,
            self.inset_start,
            self.spans.first().is_some_and(|s| s.chip),
            self.base_rtl,
            left,
            right,
            &mut out,
        );
        out
    }

    pub(super) fn push_decorations(
        &self,
        index: &TextBiIndex,
        style: &RichParagraphStyle,
        fragment_cells: &[GraphemeCell],
        span_x: Range<Pixels>,
        line_y: (Pixels, Pixels, Pixels),
        decorations: &mut Vec<InlineDecoration>,
    ) {
        let (text_x, right) = (span_x.start, span_x.end);
        let (top, baseline_y, line_height) = line_y;
        let frag_start = index.utf8_to_utf16(self.bytes.start);
        let frag_end = index.utf8_to_utf16(self.bytes.end);
        for span in self.spans {
            let source =
                span.source_utf16.start.max(frag_start)..span.source_utf16.end.min(frag_end);
            for visual in visual_ranges(fragment_cells, source.clone()) {
                let width = visual.end - visual.start;
                let rect = |y, h| Bounds::new(point(visual.start, y), size(width, h));
                let mut decorate = |kind, bounds, color| {
                    decorations.push(InlineDecoration {
                        kind,
                        bounds,
                        color,
                        source_utf16: source.clone(),
                    })
                };
                let color = span_color(style, span);
                if !span.chip
                    && let Some(bg) = span
                        .marks
                        .background
                        .as_deref()
                        .and_then(|bg| style.theme.css_color(bg))
                {
                    decorate(DecorationKind::Highlight, rect(top, line_height), bg);
                }
                if span.chip
                    && let Some(reference) = span.marks.reference.as_deref()
                {
                    let icon_size = px(style.font_size).min(width);
                    let glyph_color = if span.deleted_reference {
                        color
                    } else {
                        style.icon_color
                    };
                    let icon_y = (top + (line_height - icon_size) * 0.5).floor();
                    let div_w = self.shaped.width().min(right - text_x);
                    decorate(
                        DecorationKind::ReferenceChip(reference.clone()),
                        rect(top, line_height),
                        style.chip_bg,
                    );
                    decorate(
                        DecorationKind::DocGlyph(span.link_icon),
                        Bounds::new(point(visual.start, icon_y), size(icon_size, icon_size)),
                        glyph_color,
                    );
                    decorate(
                        DecorationKind::ReferenceDivider,
                        Bounds::new(point(text_x, baseline_y + px(2.)), size(div_w, px(0.5))),
                        style.reference_divider,
                    );
                } else if span.chip
                    && let Some(mention) = span.marks.mention.as_deref()
                {
                    let state = span
                        .mention_state
                        .unwrap_or(super::MentionVisualState::Unknown);
                    decorate(
                        DecorationKind::MentionChip(mention.clone(), state),
                        rect(top, line_height),
                        ui::transparent_black(),
                    );
                } else if span.chip
                    && let Some(latex) = &span.marks.latex
                {
                    decorate(
                        DecorationKind::LatexChip(latex.clone()),
                        rect(top, line_height),
                        ui::transparent_black(),
                    );
                } else if span.marks.code {
                    let pill_h = style.code_baseline
                        + style.code_descent
                        + style.code_padding_bottom
                        + style.code_border_width;
                    decorate(
                        DecorationKind::CodePill,
                        rect(baseline_y - px(style.code_baseline), px(pill_h)),
                        style.code_bg,
                    );
                }
                if !span.marks.comments.is_empty() {
                    decorate(
                        DecorationKind::Comment(span.marks.comments.clone()),
                        rect(top, line_height),
                        ui::transparent_black(),
                    );
                }
                if let Some(link) = &span.marks.link {
                    let bounds = rect(top, line_height);
                    decorate(DecorationKind::Link(link.clone()), bounds, color);
                }
                let stroke = |y| {
                    let a = visual.start.max(text_x);
                    let b = visual.end.min((right - self.inset_end).max(a));
                    Bounds::new(point(a, y), size((b - a).max(Pixels::ZERO), px(1.)))
                };
                if span.marks.underline {
                    let bounds = stroke(baseline_y + px(1.));
                    decorate(DecorationKind::Underline, bounds, color);
                }
                if span.marks.strike || span.deleted_reference {
                    let bounds = stroke(baseline_y - self.shaped.ascent * 0.32);
                    decorate(DecorationKind::Strikethrough, bounds, color);
                }
            }
        }
    }
}

pub(super) struct ParagraphShaper<'a> {
    pub(super) paragraph: ParagraphView<'a>,
    pub(super) style: &'a RichParagraphStyle,
    ts: &'a WindowTextSystem,
    fallbacks: FontFallbacks,
    latex_color: Cell<Option<Hsla>>,
    latex_error_color: Cell<Option<Hsla>>,
    shape_calls: Cell<usize>,
    base_font: Option<ui::ResolvedFont>,
}

impl<'a> ParagraphShaper<'a> {
    pub(super) fn new(
        paragraph: ParagraphView<'a>,
        style: &'a RichParagraphStyle,
        ts: &'a WindowTextSystem,
    ) -> Self {
        Self {
            paragraph,
            style,
            ts,
            fallbacks: crate::default_font_fallbacks(),
            latex_color: Cell::new(None),
            latex_error_color: Cell::new(None),
            shape_calls: Cell::new(0),
            base_font: None,
        }
    }

    pub(super) fn with_base_font(mut self, base_font: Option<ui::ResolvedFont>) -> Self {
        self.base_font = base_font;
        self
    }

    pub(super) fn shape_calls(&self) -> usize {
        self.shape_calls.get()
    }

    fn latex_color(&self) -> Hsla {
        if let Some(color) = self.latex_color.get() {
            return color;
        }
        let color = self
            .style
            .theme
            .css_var("--affine-text-secondary-color")
            .unwrap_or(self.style.text_color);
        self.latex_color.set(Some(color));
        color
    }

    fn latex_error_color(&self) -> Hsla {
        if let Some(color) = self.latex_error_color.get() {
            return color;
        }
        let color = self
            .style
            .theme
            .css_var("--affine-v2-text-highlight-fg-red")
            .or_else(|| self.style.theme.css_var("--affine-error-color"))
            .unwrap_or(self.style.text_color);
        self.latex_error_color.set(Some(color));
        color
    }

    fn make_text_run(
        &self,
        s: &RichSpan,
        bytes: &Range<usize>,
        display_len: usize,
        is_code: bool,
        is_latex: bool,
        is_latex_error: bool,
    ) -> TextRun {
        let style = self.style;
        let mut font = ui::font(if is_code {
            &style.code_font_family
        } else {
            &style.font_family
        });
        font.fallbacks = Some(self.fallbacks.clone());
        let is_mention = s.chip && s.marks.mention.is_some();
        // CSS `bolder`: regular and medium text step to 700, heavier text to 900.
        font.weight = if is_latex || is_mention {
            FontWeight::MEDIUM
        } else if !s.marks.bold {
            style.base_weight
        } else if style.base_weight.0 <= 500.0 {
            FontWeight::BOLD
        } else {
            FontWeight::BLACK
        };
        if (s.marks.italic || style.base_italic) && !is_latex && !is_mention {
            font.style = FontStyle::Italic;
        }
        let color = if is_latex_error {
            self.latex_error_color()
        } else if is_latex {
            self.latex_color()
        } else {
            span_color(style, s)
        };
        let len = if s.chip {
            display_len
        } else {
            s.source_bytes.end.min(bytes.end) - s.source_bytes.start.max(bytes.start)
        };
        TextRun {
            len,
            font,
            color,
            ..Default::default()
        }
    }

    fn shape_runs(
        &self,
        text: LineText<'_>,
        font_size: Pixels,
        runs: &[TextRun],
        base_rtl: Option<bool>,
    ) -> ShapedLine {
        self.shape_calls.set(self.shape_calls.get() + 1);
        if base_rtl == Some(true) {
            self.ts.shape_line_borrowed_with_direction(
                text,
                font_size,
                runs,
                None,
                ui::BaseDirection::Rtl,
            )
        } else {
            self.ts
                .shape_line_with_spacing(text, font_size, runs, self.style.letter_spacing)
        }
    }

    pub(super) fn plain_fragment(&self, from: usize, to: usize) -> Option<StyledFragment<'a>> {
        let p = self.paragraph;
        let [span] = p.spans else { return None };
        if span.chip || self.style.gfx_per_delta_rtl || span.marks != Default::default() {
            return None;
        }
        let bytes = p.index.grapheme_byte(from)..p.index.grapheme_byte(to);
        if bytes.is_empty()
            || span.source_bytes.start > bytes.start
            || span.source_bytes.end < bytes.end
        {
            return None;
        }

        let text = &p.source[bytes.clone()];
        let shaped = self.base_font.and_then(|font| {
            self.ts.shape_resolved_line(
                LineText::Borrowed(text),
                px(self.style.font_size),
                font,
                self.style.text_color,
                self.style.letter_spacing,
                ui::BaseDirection::Ltr,
            )
        });
        let shaped = if let Some(shaped) = shaped {
            self.shape_calls.set(self.shape_calls.get() + 1);
            shaped
        } else {
            self.shape_plain_text(text)
        };
        Some(StyledFragment {
            spans: p.spans,
            bytes,
            shaped,
            inset_start: Pixels::ZERO,
            inset_end: Pixels::ZERO,
            math: None,
            base_rtl: None,
        })
    }

    fn shape_plain_text(&self, text: &str) -> ShapedLine {
        let mut font = ui::font(&self.style.font_family);
        font.fallbacks = Some(self.fallbacks.clone());
        font.weight = self.style.base_weight;
        if self.style.base_italic {
            font.style = FontStyle::Italic;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color: self.style.text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        self.shape_runs(
            LineText::Borrowed(text),
            px(self.style.font_size),
            &[run],
            None,
        )
    }

    pub(super) fn fragments(
        &self,
        from: usize,
        to: usize,
    ) -> impl Iterator<Item = StyledFragment<'a>> + '_ {
        let p = self.paragraph;
        let start = p.index.grapheme_byte(from);
        let end = p.index.grapheme_byte(to);
        let first = p.spans.partition_point(|s| s.source_bytes.end <= start);
        let last = p
            .spans
            .partition_point(|s| s.source_bytes.start < end)
            .max(first);
        let mut spans = &p.spans[first..last];
        std::iter::from_fn(move || {
            let first = spans.first()?;
            if start == end {
                return None;
            }
            let count = if first.chip || first.marks.code || self.style.gfx_per_delta_rtl {
                1
            } else {
                spans
                    .iter()
                    .take_while(|s| !s.chip && !s.marks.code)
                    .count()
            };
            let group;
            (group, spans) = spans.split_at(count);
            let last_span = group.last().unwrap_or(first);
            let bytes = start.max(first.source_bytes.start)..end.min(last_span.source_bytes.end);
            let style = self.style;
            let text = if first.chip {
                let raw = &p.display_text()[first.display_bytes.clone()];
                if first.marks.reference.is_some() {
                    raw.strip_prefix(PAGE_PREFIX).unwrap_or(raw)
                } else {
                    raw
                }
            } else {
                &p.source[bytes.clone()]
            };
            let is_code = !first.chip && first.marks.code;
            let is_latex = first.chip && first.marks.latex.is_some();
            let math_result = if is_latex {
                first.marks.latex.as_deref().map(|tex| {
                    if tex.trim().is_empty() {
                        crate::block_flow::MathRenderResult::Pending
                    } else {
                        // Match BlockSuite `0.27.5` KaTeX `.katex { font-size: 1.21em }` (~18.15px on 15px body).
                        crate::block_flow::render_math_cached(
                            tex,
                            false,
                            style.font_size * 1.21,
                            style.text_color,
                            style.dpr,
                        )
                    }
                })
            } else {
                None
            };
            let is_latex_error = matches!(
                math_result,
                Some(crate::block_flow::MathRenderResult::Error)
            );
            let font_size = if is_code {
                style.code_font_size
            } else if is_latex {
                12.0
            } else {
                style.font_size
            };
            let display_text = if is_latex {
                if is_latex_error {
                    LineText::Static(Key::EditorEquationError.t(self.paragraph.locale))
                } else {
                    let raw_tex = first.marks.latex.as_deref().unwrap_or("").trim();
                    if raw_tex.is_empty() {
                        LineText::Static(Key::EditorEquationPlaceholder.t(self.paragraph.locale))
                    } else {
                        LineText::Borrowed(text)
                    }
                }
            } else {
                LineText::Borrowed(text)
            };
            let display_len = display_text.as_str().len();
            let base_rtl = (style.gfx_per_delta_rtl && !first.chip)
                .then(|| crate::surface::is_gfx_text_rtl(display_text.as_str()));
            let make =
                |s| self.make_text_run(s, &bytes, display_len, is_code, is_latex, is_latex_error);
            let shaped = if let [single] = group {
                self.shape_runs(display_text, px(font_size), &[make(single)], base_rtl)
            } else {
                let text_runs: Vec<TextRun> = group.iter().map(make).collect();
                self.shape_runs(display_text, px(font_size), &text_runs, base_rtl)
            };
            let (inset_start, inset_end) = if first.chip && first.marks.reference.is_some() {
                (
                    px(font_size + 4.),
                    reference_trailing_inset(&p.source[bytes.end..]),
                )
            } else if first.chip && first.marks.mention.is_some() {
                (px(4.), px(4.))
            } else if is_code {
                let inset = px(style.code_padding_x + style.code_border_width);
                (inset, inset)
            } else {
                (Pixels::ZERO, Pixels::ZERO)
            };
            let math = match math_result {
                Some(crate::block_flow::MathRenderResult::Ready(slot)) => {
                    let h = (slot.ascent_pt + slot.descent_pt).max(12.0);
                    let w = slot.width_pt.max(8.0);
                    Some((slot.image, size(px(w), px(h)), px(slot.ascent_pt)))
                }
                _ => None,
            };
            Some(StyledFragment {
                spans: group,
                bytes,
                shaped,
                inset_start,
                inset_end,
                math,
                base_rtl,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;

    #[test]
    fn plain_fragment_retries_shaping_when_pass_font_is_stale_or_foreign() {
        let paragraph =
            crate::rich_text::RichParagraph::from_delta(vec![y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text("abc".into()),
                format: None,
            }])
            .unwrap();
        let platform = Arc::new(FixedTextSystem(vec![(0, 0.0), (1, 9.0), (2, 18.0)], 27.0));
        let system = Arc::new(ui::TextSystem::new(platform));
        let ts = WindowTextSystem::new(system.clone());
        let foreign = ui::TextSystem::new(Arc::new(FixedTextSystem(Vec::new(), 99.0)));
        let style = RichParagraphStyle::default();
        let font = ui::font(&style.font_family);
        let expected = ParagraphShaper::new(paragraph.view(), &style, &ts);
        let plain = expected.plain_fragment(0, 3).unwrap();
        let ours = system.resolve_font_handle(&font).unwrap();
        let other = foreign.resolve_font_handle(&font).unwrap();
        system.add_fonts(Vec::new()).unwrap();
        for handle in [ours, other] {
            let shaper =
                ParagraphShaper::new(paragraph.view(), &style, &ts).with_base_font(Some(handle));
            let actual = shaper.plain_fragment(0, 3).unwrap();
            assert_eq!(actual.width(), plain.width());
            assert_eq!(actual.bytes, plain.bytes);
            assert_eq!(shaper.shape_calls(), 1);
        }
    }
    use ui::{
        FontId, FontMetrics, FontRun, GlyphId, LineLayout, PlatformTextSystem, Point,
        RenderGlyphParams, ShapedGlyph, ShapedRun, TextRenderingMode,
    };

    struct FixedTextSystem(Vec<(usize, f32)>, f32);

    impl PlatformTextSystem for FixedTextSystem {
        fn add_fonts(&self, _: Vec<Cow<'static, [u8]>>) -> ui::Result<()> {
            Ok(())
        }
        fn all_font_names(&self) -> Vec<String> {
            Vec::new()
        }
        fn font_id(&self, _: &ui::Font) -> ui::Result<FontId> {
            Ok(FontId(0))
        }
        fn font_metrics(&self, _: FontId) -> FontMetrics {
            FontMetrics {
                units_per_em: 1000,
                ascent: 800.0,
                descent: -200.0,
                line_gap: 0.0,
                underline_position: -100.0,
                underline_thickness: 50.0,
                cap_height: 700.0,
                x_height: 500.0,
                bounding_box: Bounds::default(),
            }
        }
        fn typographic_bounds(&self, _: FontId, _: GlyphId) -> ui::Result<Bounds<f32>> {
            Ok(Bounds::default())
        }
        fn advance(&self, _: FontId, _: GlyphId) -> ui::Result<Size<f32>> {
            Ok(Size::default())
        }
        fn glyph_for_char(&self, _: FontId, _: char) -> Option<GlyphId> {
            Some(GlyphId(0))
        }
        fn glyph_raster_bounds(
            &self,
            _: &RenderGlyphParams,
        ) -> ui::Result<Bounds<ui::DevicePixels>> {
            Ok(Bounds::default())
        }
        fn rasterize_glyph(
            &self,
            _: &RenderGlyphParams,
            _: Bounds<ui::DevicePixels>,
        ) -> ui::Result<(Size<ui::DevicePixels>, Vec<u8>)> {
            Ok((Size::default(), Vec::new()))
        }
        fn layout_line(&self, text: &str, font_size: Pixels, _: &[FontRun]) -> LineLayout {
            LineLayout {
                font_size,
                width: px(self.1),
                ascent: px(12.0),
                descent: px(3.0),
                runs: vec![ShapedRun {
                    font_id: FontId(0),
                    glyphs: self
                        .0
                        .iter()
                        .map(|&(index, x)| ShapedGlyph {
                            id: GlyphId(0),
                            position: Point::new(px(x), px(0.0)),
                            index,
                            is_emoji: false,
                        })
                        .collect(),
                    bidi_level: 0,
                }],
                len: text.len(),
                base_direction: ui::BaseDirection::Ltr,
            }
        }
        fn recommended_rendering_mode(&self, _: FontId, _: Pixels) -> TextRenderingMode {
            TextRenderingMode::Subpixel
        }
    }

    fn make_shaped(text: &str, glyphs: &[(usize, f32)], width: f32) -> ShapedLine {
        let ts = WindowTextSystem::new(Arc::new(ui::TextSystem::new(Arc::new(FixedTextSystem(
            glyphs.to_vec(),
            width,
        )))));
        let run = TextRun {
            len: text.len(),
            font: ui::font("Inter"),
            color: ui::black(),
            ..Default::default()
        };
        ts.shape_line(text.to_owned().into(), px(15.0), &[run], None)
    }

    #[test]
    fn ascii_fast_cells_match_general_algorithm_for_ligatures_and_negative_kerning() {
        let cases = [
            ("ligature cluster", "ffi", vec![(0, 0.0)], 24.0, 0.0),
            (
                "negative kerning fallback",
                "AV",
                vec![(0, 0.0), (1, -2.0)],
                16.0,
                0.0,
            ),
            (
                "out of bounds index fallback",
                "ab",
                vec![(0, 0.0), (2, 12.0)],
                12.0,
                5.0,
            ),
            (
                "duplicate byte glyph keeps min x",
                "ab",
                vec![(0, 0.0), (0, 2.0), (1, 8.0)],
                16.0,
                4.0,
            ),
        ];
        for (name, text, glyphs, width, inset_start) in cases {
            let index = TextBiIndex::new(text);
            let shaped = make_shaped(text, &glyphs, width);
            let bytes = 0..text.len();
            let left = px(10.0);
            let right = px(10.0 + inset_start + width);

            let mut fast_out = Vec::new();
            append_fragment_cells(
                &index,
                &shaped,
                &bytes,
                px(inset_start),
                false,
                None,
                left,
                right,
                &mut fast_out,
            );
            let mut general_out = Vec::new();
            append_general_cells(
                &index,
                &shaped,
                &bytes,
                px(inset_start),
                None,
                left,
                right,
                &mut general_out,
            );
            assert_eq!(fast_out, general_out, "{name}");
        }
    }
}
