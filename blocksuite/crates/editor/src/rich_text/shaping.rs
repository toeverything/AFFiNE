use std::borrow::Cow;
use std::cell::Cell;
use std::ops::Range;
use std::sync::Arc;

use ui::{
    Bounds, FontFallbacks, FontStyle, FontWeight, Hsla, Pixels, RenderImage, ShapedLine, Size,
    TextRun, WindowTextSystem, point, px, size,
};
use unicode_bidi::BidiInfo;

use super::{
    DecorationKind, InlineDecoration, PAGE_PREFIX, RichParagraph, RichParagraphStyle, RichSpan,
    TextBiIndex, reference_trailing_inset, span_color,
};

/// Logical ends of a grapheme have decreasing x in an RTL run.
#[derive(Debug)]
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
        let source = index.utf8_to_utf16(self.bytes.start)..index.utf8_to_utf16(self.bytes.end);
        if self.spans.first().is_some_and(|s| s.chip) {
            return vec![GraphemeCell {
                source,
                leading: left,
                trailing: right,
            }];
        }
        let origin = left + self.inset_start;
        let bounds = index.graphemes();
        let mut clusters: Vec<_> = self
            .shaped
            .runs
            .iter()
            .flat_map(|r| &r.glyphs)
            .map(|g| {
                let i = bounds
                    .partition_point(|b| b.byte <= self.bytes.start + g.index)
                    .saturating_sub(1);
                (
                    bounds[i].byte.max(self.bytes.start),
                    (origin + g.position.x).clamp(left, right),
                )
            })
            .collect();
        clusters.sort_by_key(|&(byte, x)| (byte, x));
        clusters.dedup_by_key(|entry| entry.0);
        if clusters.is_empty() {
            clusters.push((self.bytes.start, left));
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
            first.0 = self.bytes.start;
        }
        let para_level = self.base_rtl.map(|rtl| {
            if rtl {
                unicode_bidi::Level::rtl()
            } else {
                unicode_bidi::Level::ltr()
            }
        });
        let levels = (!self.shaped.text.is_ascii())
            .then(|| BidiInfo::new(self.shaped.text.as_ref(), para_level));
        let mut cells = Vec::new();
        for (i, &(byte, mut start_x, mut end_x)) in edges.iter().enumerate() {
            let end = edges.get(i + 1).map_or(self.bytes.end, |c| c.0);
            if levels
                .as_ref()
                .is_some_and(|b| b.levels[byte - self.bytes.start].is_rtl())
            {
                std::mem::swap(&mut start_x, &mut end_x);
            }
            let first = bounds.partition_point(|b| b.byte <= byte);
            let last = bounds.partition_point(|b| b.byte <= end);
            let count = last - first;
            let mut leading = start_x;
            for (n, b) in bounds[first..last].iter().enumerate() {
                let trailing = if n + 1 == count {
                    end_x
                } else {
                    start_x + (end_x - start_x) * ((n + 1) as f32 / count as f32)
                };
                cells.push(GraphemeCell {
                    source: bounds[first + n - 1].utf16..b.utf16,
                    leading,
                    trailing,
                });
                leading = trailing;
            }
        }
        cells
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
                    && let Some(reference) = &span.marks.reference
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
    pub(super) paragraph: &'a RichParagraph,
    pub(super) style: &'a RichParagraphStyle,
    ts: &'a WindowTextSystem,
    fallbacks: FontFallbacks,
    latex_color: Cell<Option<Hsla>>,
    latex_error_color: Cell<Option<Hsla>>,
    shape_calls: Cell<usize>,
}

impl<'a> ParagraphShaper<'a> {
    pub(super) fn new(
        paragraph: &'a RichParagraph,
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
        }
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

    pub(super) fn fragments(
        &self,
        from: usize,
        to: usize,
    ) -> impl Iterator<Item = StyledFragment<'a>> + '_ {
        let p = self.paragraph;
        let graphemes = p.index.graphemes();
        let start = graphemes[from].byte;
        let end = graphemes[to].byte;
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
                let raw = &p.display[first.display_bytes.clone()];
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
            let display_text: Cow<'_, str> = if is_latex {
                if is_latex_error {
                    Cow::Borrowed("Error equation")
                } else {
                    let raw_tex = first.marks.latex.as_deref().unwrap_or("").trim();
                    if raw_tex.is_empty() {
                        Cow::Borrowed("Equation")
                    } else {
                        Cow::Borrowed(text)
                    }
                }
            } else {
                Cow::Borrowed(text)
            };
            let text_runs = group
                .iter()
                .map(|s| {
                    let mut font = ui::font(if is_code {
                        &style.code_font_family
                    } else {
                        &style.font_family
                    });
                    font.fallbacks = Some(self.fallbacks.clone());
                    // CSS `bolder`: regular and medium text step to 700, heavier text to 900.
                    font.weight = if is_latex {
                        FontWeight::MEDIUM
                    } else if !s.marks.bold {
                        style.base_weight
                    } else if style.base_weight.0 <= 500.0 {
                        FontWeight::BOLD
                    } else {
                        FontWeight::BLACK
                    };
                    if (s.marks.italic || style.base_italic) && !is_latex {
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
                        display_text.len()
                    } else {
                        s.source_bytes.end.min(bytes.end) - s.source_bytes.start.max(bytes.start)
                    };
                    TextRun {
                        len,
                        font,
                        color,
                        ..Default::default()
                    }
                })
                .collect::<Vec<_>>();
            let base_rtl = (style.gfx_per_delta_rtl && !first.chip)
                .then(|| crate::surface::is_gfx_text_rtl(&display_text));
            self.shape_calls.set(self.shape_calls.get() + 1);
            let shaped = if base_rtl == Some(true) {
                self.ts.shape_line_with_direction(
                    display_text.into_owned().into(),
                    px(font_size),
                    &text_runs,
                    None,
                    ui::BaseDirection::Rtl,
                )
            } else {
                self.ts.shape_line_with_spacing(
                    display_text.into_owned().into(),
                    px(font_size),
                    &text_runs,
                    style.letter_spacing,
                )
            };
            let (inset_start, inset_end) = if first.chip && first.marks.reference.is_some() {
                (
                    px(font_size + 4.),
                    reference_trailing_inset(&p.source[bytes.end..]),
                )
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
