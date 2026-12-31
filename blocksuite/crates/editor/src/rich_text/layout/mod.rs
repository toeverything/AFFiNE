use std::ops::{Deref, Range};
use std::sync::{Arc, OnceLock};

use ui::{
    Bounds, FontStyle, Pixels, Point, ShapedLine, Size, TextAlign, WindowTextSystem, point, px,
    size,
};
use unicode_linebreak::linebreaks;

use super::shaping::{
    GraphemeCell, ParagraphShaper, StyledFragment, append_fragment_cells, is_complex_bidi,
    is_wide_cjk, visual_ranges,
};
mod wrap;

use wrap::{LineFrags, LineSearch, MAX_PROBE_WINDOW, ParagraphLayout, ProbeResult, WrapState};

use super::{
    CaretPosition, InlineDecoration, ParagraphPaintStyle, ParagraphView, PreparedRichParagraph,
    PreparedSpans, RichParagraph, RichParagraphStyle, RichSpan, TextBiIndex, WrapAffinity,
};

#[derive(Debug)]
pub(super) struct Fragment {
    pub(super) shaped: ShapedLine,
    pub(super) math: Option<(Arc<ui::RenderImage>, Size<Pixels>, Pixels)>,
    cell_left: Pixels,
    cell_right: Pixels,
    inset_start: Pixels,
    bytes_start: usize,
    is_chip: bool,
    base_rtl: Option<bool>,
}

impl Fragment {
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn new(
        shaped: ShapedLine,
        math: Option<(Arc<ui::RenderImage>, Size<Pixels>, Pixels)>,
        cell_left: Pixels,
        cell_right: Pixels,
        inset_start: Pixels,
        bytes: Range<usize>,
        is_chip: bool,
        base_rtl: Option<bool>,
    ) -> Self {
        let built = Self {
            shaped,
            math,
            cell_left,
            cell_right,
            inset_start,
            bytes_start: bytes.start,
            is_chip,
            base_rtl,
        };
        debug_assert_eq!(built.bytes().len(), bytes.len());
        built
    }

    pub(super) fn bytes(&self) -> Range<usize> {
        let len = if self.is_chip {
            1
        } else {
            self.shaped.text.len()
        };
        self.bytes_start..self.bytes_start + len
    }

    pub(super) fn text_x(&self, line_x: Pixels) -> Pixels {
        let mut x = (self.cell_left + self.inset_start).min(self.cell_right);
        if line_x > Pixels::ZERO {
            x += line_x;
        }
        x
    }
}

#[derive(Debug)]
pub struct LaidOutRichLine {
    pub source_utf16: Range<u64>,
    /// Left edge of the line inside the layout width (non-zero for centered and
    /// right-aligned text).
    pub x: Pixels,
    pub width: Pixels,
    pub baseline_y: Pixels,
    pub top: Pixels,
    cells: OnceLock<Box<[GraphemeCell]>>,
    many_fragments: Box<[Fragment]>,
}

impl LaidOutRichLine {
    pub(super) fn cells(&self, index: &TextBiIndex, fragments: &[Fragment]) -> &[GraphemeCell] {
        self.cells.get_or_init(|| {
            let total_cells = fragments.iter().fold(0usize, |acc, fragment| {
                acc + if fragment.is_chip {
                    1
                } else {
                    let bytes = fragment.bytes();
                    index.grapheme_range_for_bytes(bytes.start, bytes.end).len()
                }
            });
            let mut cells = Vec::with_capacity(total_cells);
            for fragment in fragments {
                let bytes = fragment.bytes();
                append_fragment_cells(
                    index,
                    &fragment.shaped,
                    &bytes,
                    fragment.inset_start,
                    fragment.is_chip,
                    fragment.base_rtl,
                    fragment.cell_left,
                    fragment.cell_right,
                    &mut cells,
                );
            }
            if self.x > Pixels::ZERO {
                for cell in &mut cells {
                    cell.leading += self.x;
                    cell.trailing += self.x;
                }
            }
            debug_assert_eq!(cells.len(), total_cells);
            cells.into_boxed_slice()
        })
    }

    fn x_for_offset(&self, index: &TextBiIndex, fragments: &[Fragment], offset: u64) -> Pixels {
        let cells = self.cells(index, fragments);
        cells
            .get(cells.partition_point(|c| c.source.end <= offset))
            .map(|c| c.leading)
            .or_else(|| cells.last().map(|c| c.trailing))
            .unwrap_or(self.x)
    }

    fn nearest_offset(&self, index: &TextBiIndex, fragments: &[Fragment], x: Pixels) -> u64 {
        let cells = self.cells(index, fragments);
        cells
            .iter()
            .map(|c| (c.source.start, c.leading))
            .chain(std::iter::once((
                self.source_utf16.end,
                cells.last().map_or(self.x, |c| c.trailing),
            )))
            .min_by_key(|(_, pos)| (*pos - x).abs())
            .map_or(self.source_utf16.end, |(offset, _)| offset)
    }
}

#[derive(Debug)]
enum ParagraphLines {
    Single(Box<(LaidOutRichLine, Fragment)>),
    Many(Box<[LaidOutRichLine]>),
}

impl ParagraphLines {
    fn as_slice(&self) -> &[LaidOutRichLine] {
        match self {
            Self::Single(pair) => std::slice::from_ref(&pair.0),
            Self::Many(lines) => lines,
        }
    }

    fn line_fragments(&self, idx: usize) -> &[Fragment] {
        match self {
            Self::Single(pair) => {
                debug_assert_eq!(idx, 0);
                std::slice::from_ref(&pair.1)
            }
            Self::Many(lines) => &lines[idx].many_fragments,
        }
    }
}

pub(super) enum LineAccum {
    Empty,
    Single(Box<(LaidOutRichLine, Fragment)>),
    Many(Vec<LaidOutRichLine>),
}

impl LineAccum {
    #[inline]
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    pub(super) fn push_single_boxed(&mut self, boxed: Box<(LaidOutRichLine, Fragment)>) {
        debug_assert!(matches!(self, Self::Empty));
        *self = Self::Single(boxed);
    }

    pub(super) fn push_many(&mut self, line: LaidOutRichLine, capacity_hint: usize) {
        match self {
            Self::Empty => {
                let mut vec = Vec::with_capacity(capacity_hint.max(1));
                vec.push(line);
                *self = Self::Many(vec);
            }
            Self::Single(_) => {
                let Self::Single(boxed) = std::mem::replace(self, Self::Empty) else {
                    return;
                };
                let (mut first_line, first_frag) = *boxed;
                first_line.many_fragments = Box::new([first_frag]);
                let mut vec = Vec::with_capacity(capacity_hint.max(2));
                vec.push(first_line);
                vec.push(line);
                *self = Self::Many(vec);
            }
            Self::Many(vec) => {
                vec.push(line);
            }
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Single(_) => 1,
            Self::Many(vec) => vec.len(),
        }
    }

    #[inline]
    fn finish(self) -> ParagraphLines {
        match self {
            Self::Empty => ParagraphLines::Many(Box::default()),
            Self::Single(boxed) => ParagraphLines::Single(boxed),
            Self::Many(vec) => ParagraphLines::Many(vec.into_boxed_slice()),
        }
    }
}

#[derive(Debug)]
pub struct LaidOutRichParagraph {
    lines: ParagraphLines,
    pub(super) decorations: Box<[InlineDecoration]>,
    index: ParagraphIndex,
    pub(super) style: ParagraphPaintStyle,
    size: Size<Pixels>,
    line_height: Pixels,
    pub(crate) wrap_key: Option<(u64, u32, TextAlign)>,
}

type WrapEdit<'a> = (&'a LaidOutRichParagraph, Range<usize>);
type WrapHistory<'a> = (u64, &'a str, Option<WrapEdit<'a>>);

#[derive(Debug)]
enum ParagraphIndex {
    Owned(TextBiIndex),
    Shared(Arc<TextBiIndex>),
}

impl Deref for ParagraphIndex {
    type Target = TextBiIndex;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Owned(index) => index,
            Self::Shared(index) => index,
        }
    }
}

impl PreparedRichParagraph<'_> {
    pub(crate) fn index(&self) -> &TextBiIndex {
        &self.index
    }

    pub(super) fn view(&self) -> ParagraphView<'_> {
        ParagraphView {
            source: &self.source,
            display: self.display.as_deref(),
            spans: match &self.spans {
                PreparedSpans::Empty => &[],
                PreparedSpans::One(span) => std::slice::from_ref(span),
                PreparedSpans::Many(spans) => spans,
            },
            index: &self.index,
            locale: self.locale,
        }
    }

    pub(crate) fn into_layout(
        self,
        ts: &WindowTextSystem,
        style: &RichParagraphStyle,
        width: f32,
    ) -> LaidOutRichParagraph {
        self.into_layout_with_font(ts, style, width, None)
    }

    pub(crate) fn has_plain_span(&self) -> bool {
        matches!(self.view().spans, [span] if !span.chip && span.marks == Default::default())
    }

    pub(crate) fn into_layout_with_font(
        self,
        ts: &WindowTextSystem,
        style: &RichParagraphStyle,
        width: f32,
        font: Option<ui::ResolvedFont>,
    ) -> LaidOutRichParagraph {
        let (finish, _) = self.view().layout_counted(ts, style, width, None, font);
        finish(ParagraphIndex::Owned(self.index))
    }

    pub(crate) fn into_layout_after_edit(
        self,
        ts: &WindowTextSystem,
        style: &RichParagraphStyle,
        width: f32,
        history: WrapHistory<'_>,
        font: Option<ui::ResolvedFont>,
    ) -> LaidOutRichParagraph {
        let (finish, _) = self
            .view()
            .layout_counted(ts, style, width, Some(history), font);
        finish(ParagraphIndex::Owned(self.index))
    }
}

impl ParagraphView<'_> {
    /// Byte offsets into `source` where a line may end. A reference breaks like an inline
    /// object (UAX #14 class CB) rather than like the space that stands for it in the
    /// document, so the words before it stay on their line when only the reference wraps.
    fn break_opportunities(&self) -> Vec<usize> {
        if self.display.is_none() {
            return linebreaks(self.source).map(|(byte, _)| byte).collect();
        }
        const OBJECT: char = '\u{fffc}';
        let mut text = String::with_capacity(self.source.len());
        let mut references = Vec::new();
        for span in self.spans {
            if span.chip {
                references.push(text.len());
                text.push(OBJECT);
            } else {
                text.push_str(&self.source[span.source_bytes.clone()]);
            }
        }
        // Every reference is one source byte but `OBJECT.len_utf8()` bytes of `text`.
        let extra = OBJECT.len_utf8() - 1;
        linebreaks(&text)
            .map(|(byte, _)| byte - extra * references.partition_point(|&at| at < byte))
            .collect()
    }

    // Finish after the view releases its borrow of the index.
    fn layout_counted(
        self,
        ts: &WindowTextSystem,
        style: &RichParagraphStyle,
        max_width: f32,
        history: Option<WrapHistory<'_>>,
        font: Option<ui::ResolvedFont>,
    ) -> (
        impl FnOnce(ParagraphIndex) -> LaidOutRichParagraph + use<>,
        usize,
    ) {
        let eligible = |plain| {
            self.index.is_ascii()
                && self.source == plain
                && self.source.bytes().all(|b| (b' '..=b'~').contains(&b))
                && style.letter_spacing == 0.0
                && !style.gfx_per_delta_rtl
                && matches!(self.spans, [span] if !span.chip && span.marks == Default::default())
        };
        let key = |environment| (environment, max_width.to_bits(), style.align);
        let mut prior =
            history.as_ref().and_then(|(env, plain, edit)| {
                let (old, edit) = edit.as_ref()?;
                let old_lines = old.lines();
                let len = old_lines.last()?.source_utf16.end as usize;
                (old.wrap_key == Some(key(*env)) && edit.start < len && eligible(*plain))
                    .then_some((old_lines.iter().peekable(), edit, len))
            });
        let line_height = px(style.line_height.max(1.));
        let baseline = style.baseline_offset.map(px).unwrap_or_else(|| {
            let mut font = ui::font(style.font_family.clone());
            font.weight = style.base_weight;
            if style.base_italic {
                font.style = FontStyle::Italic;
            }
            let id = ts.resolve_font(&font);
            let ascent = ts.ascent(id, px(style.font_size));
            let descent = ts.descent(id, px(style.font_size)).abs();
            ((line_height + ascent - descent) / 2.).round()
        });
        let layout = ParagraphLayout {
            shaper: ParagraphShaper::new(self, style, ts).with_base_font(font),
            limit: px(max_width.max(0.)),
            line_height,
            baseline,
        };
        let prior_valid = prior.is_some();
        let mut ws = WrapState {
            stable_window: prior_valid,
            ..WrapState::default()
        };
        let capacity_hint = prior.as_ref().map_or(1, |(old, _, _)| old.len().max(1));
        let (mut lines, mut decorations) = (LineAccum::Empty, Vec::new());
        let (mut width, mut top, mut start) = (Pixels::ZERO, Pixels::ZERO, 0usize);
        let mut layout_hard_segment = |end: usize, is_last_segment: bool| {
            let mut push = |a, b, frags| {
                let is_only_line = lines.is_empty() && is_last_segment && b == end;
                let line_right = layout.push_line_from_fragments(
                    a,
                    b,
                    top,
                    frags,
                    is_only_line,
                    capacity_hint,
                    &mut lines,
                    &mut decorations,
                );
                width = width.max(line_right);
                top += line_height;
            };
            if start == end {
                push(start, end, LineFrags::Empty);
            }
            while start < end {
                let fitted_hint = prior.as_mut().and_then(|(old_lines, edit, old_len)| {
                    let breaks = ws.breaks.get_or_insert_with(|| self.break_opportunities());
                    let shift = |offset| end.saturating_sub(old_len.saturating_sub(offset));
                    let limit = start.saturating_add(MAX_PROBE_WINDOW);
                    let pasted_end = shift(edit.end);
                    let defer_suffix = start < pasted_end
                        && pasted_end.saturating_sub(edit.start) > MAX_PROBE_WINDOW;
                    let (line, old_end, hint, i) = loop {
                        let &line = old_lines.peek()?;
                        let old_end = line.source_utf16.end as usize;
                        let hint = if old_end < edit.start {
                            old_end
                        } else {
                            shift(old_end)
                        };
                        if hint > limit || (defer_suffix && old_end >= edit.end) {
                            return None;
                        }
                        old_lines.next();
                        let i = breaks.partition_point(|&b| b < hint);
                        if hint > start && breaks.get(i) == Some(&hint) {
                            break (line, old_end, hint, i);
                        }
                    };
                    let search = LineSearch(&layout, start, Some(breaks));
                    // The search uses the same monotonic word breaks as the cold path.
                    let fitted = match layout.probe(start, hint) {
                        ProbeResult::Fits(fitted) => fitted,
                        ProbeResult::Overflow(pw, of) => {
                            let lo = breaks.partition_point(|&b| b <= start);
                            if lo == i || !of.is_monotonic_ltr_run() {
                                return None;
                            }
                            let guess = layout.guess_fit_end(start, hint, pw, &of);
                            let offset = breaks[lo..i].partition_point(|&b| b <= guess);
                            return search
                                .fit_from(lo..i, lo + offset.saturating_sub(1))
                                .ok()
                                .filter(|(end, _)| *end > start + 1);
                        }
                    };
                    let old_start = line.source_utf16.start as usize;
                    let same_suffix = old_start >= edit.end && start == shift(old_start);
                    let next = breaks.get(i + 1).copied().unwrap_or(hint);
                    if same_suffix || hint == end || (next < edit.start && hint == old_end) {
                        return Some((hint, Some(fitted)));
                    }
                    let next = (next > hint && next <= limit).then_some(next)?;
                    let Some(f) = search.try_fit(i + 1) else {
                        return Some((hint, Some(fitted)));
                    };
                    if next != end
                        && !f
                            .as_slice()
                            .iter()
                            .all(StyledFragment::is_monotonic_ltr_run)
                    {
                        return None;
                    }
                    let hi = breaks.partition_point(|&b| b <= limit);
                    let result = search.bisect(i + 1..hi, Some(f), true);
                    // A fit at the budget edge does not prove overflow.
                    (result.0 == end || result.0 < breaks[hi - 1]).then_some(result)
                });
                let (next, fitted) =
                    fitted_hint.unwrap_or_else(|| layout.fit_wrapped_line(start, end, &mut ws));
                let frags = fitted.unwrap_or_else(|| layout.line_fragments(start, next));
                push(start, next, frags);
                start = next;
            }
            start = end + 1;
        };
        if self.index.has_hard_break() {
            let ascii_br = |b| matches!(b, b'\n' | b'\r' | 0x0b | 0x0c);
            let bytes = self.source.as_bytes();
            let maybe_hard_break = |b| ascii_br(b) || b == 0xc2 || b == 0xe2;
            if self.index.is_ascii() {
                for (i, _) in bytes.iter().enumerate().filter(|&(_, &b)| ascii_br(b)) {
                    layout_hard_segment(i, false);
                }
            } else if bytes.iter().copied().any(maybe_hard_break) {
                for i in 0..self.index.grapheme_count() {
                    let r = self.index.grapheme_byte(i)..self.index.grapheme_byte(i + 1);
                    match &self.source[r] {
                        "\n" | "\r" | "\r\n" | "\u{000b}" | "\u{000c}" | "\u{0085}"
                        | "\u{2028}" | "\u{2029}" => layout_hard_segment(i, false),
                        _ => {}
                    }
                }
            }
        }
        layout_hard_segment(self.index.grapheme_count(), true);
        let wrap_key = history
            .filter(|(_, plain, _)| lines.len() > 1 && (prior_valid || eligible(*plain)))
            .map(|(env, _, _)| key(env));
        let shape_calls = layout.shaper.shape_calls();
        let lines = lines.finish();
        let decorations = decorations.into_boxed_slice();
        let paint_style = ParagraphPaintStyle::from_style(style);
        let finish = move |index| LaidOutRichParagraph {
            lines,
            decorations,
            index,
            style: paint_style,
            size: size(width, top),
            line_height,
            wrap_key,
        };
        (finish, shape_calls)
    }
}

impl RichParagraph {
    pub(super) fn view(&self) -> ParagraphView<'_> {
        ParagraphView {
            source: &self.source,
            display: self.display.as_deref(),
            spans: &self.spans,
            index: &self.index,
            locale: self.locale,
        }
    }

    pub fn layout(
        &self,
        ts: &WindowTextSystem,
        style: &RichParagraphStyle,
        max_width: f32,
    ) -> LaidOutRichParagraph {
        self.layout_counted(ts, style, max_width, None).0
    }

    fn layout_counted(
        &self,
        ts: &WindowTextSystem,
        style: &RichParagraphStyle,
        max_width: f32,
        history: Option<WrapHistory<'_>>,
    ) -> (LaidOutRichParagraph, usize) {
        let (finish, shapes) = self
            .view()
            .layout_counted(ts, style, max_width, history, None);
        (
            finish(ParagraphIndex::Shared(Arc::clone(&self.index))),
            shapes,
        )
    }
}

impl LaidOutRichParagraph {
    pub fn size(&self) -> Size<Pixels> {
        self.size
    }
    pub fn lines(&self) -> &[LaidOutRichLine] {
        self.lines.as_slice()
    }
    pub(super) fn line_fragments(&self, idx: usize) -> &[Fragment] {
        self.lines.line_fragments(idx)
    }
    pub(super) fn iter_lines_with_fragments(
        &self,
    ) -> impl Iterator<Item = (&LaidOutRichLine, &[Fragment])> {
        self.lines()
            .iter()
            .enumerate()
            .map(|(idx, line)| (line, self.line_fragments(idx)))
    }
    pub fn inline_decorations(&self) -> &[InlineDecoration] {
        &self.decorations
    }
    pub fn line_height(&self) -> Pixels {
        self.line_height
    }

    /// Return the shared text of the shaped line when this paragraph has a single non-math
    /// fragment covering `expected` verbatim, avoiding a duplicate heap allocation.
    pub fn shared_full_text(&self, expected: &str) -> Option<ui::SharedString> {
        let ParagraphLines::Single(pair) = &self.lines else {
            return None;
        };
        let frag = &pair.1;
        if frag.math.is_none()
            && frag.bytes() == (0..expected.len())
            && frag.shaped.text.as_ref() == expected
        {
            return Some(frag.shaped.text.clone());
        }
        None
    }

    /// Append the shaped text, including the displayed labels of inline references.
    pub(crate) fn append_accessibility_text(&self, text: &mut String) {
        let mut prev_end = None;
        for (line, fragments) in self.iter_lines_with_fragments() {
            if prev_end.is_some_and(|end| line.source_utf16.start > end) {
                text.push('\n');
            }
            for fragment in fragments {
                text.push_str(fragment.shaped.text.as_ref());
            }
            prev_end = Some(line.source_utf16.end);
        }
    }

    pub fn block_align(&self) -> blocksuite_playground_doc::read::TextAlign {
        use blocksuite_playground_doc::read::TextAlign as BlockAlign;
        match self.style.align {
            TextAlign::Left => BlockAlign::Left,
            TextAlign::Center => BlockAlign::Center,
            TextAlign::Right => BlockAlign::Right,
        }
    }

    /// Index of the line holding `position` and the caret's x on that line.
    pub fn caret_line_and_x(&self, position: CaretPosition) -> (usize, Pixels) {
        let lines = self.lines();
        let offset = position.utf16_offset;
        let i = match position.affinity {
            WrapAffinity::Upstream => lines.partition_point(|l| l.source_utf16.end < offset),
            WrapAffinity::Downstream => lines
                .partition_point(|l| l.source_utf16.start <= offset)
                .saturating_sub(1),
        };
        let i = i.min(lines.len().saturating_sub(1));
        (
            i,
            lines[i].x_for_offset(&self.index, self.line_fragments(i), offset),
        )
    }

    pub fn caret_rect(&self, position: CaretPosition) -> Bounds<Pixels> {
        let (line, x) = self.caret_line_and_x(position);
        Bounds::new(
            point(x, self.lines()[line].top),
            size(px(1.), self.line_height),
        )
    }

    pub fn hit_test(&self, local_point: Point<Pixels>) -> CaretPosition {
        let lines = self.lines();
        let i = lines
            .partition_point(|l| l.top + self.line_height <= local_point.y)
            .min(lines.len().saturating_sub(1));
        let line = &lines[i];
        let offset = line.nearest_offset(&self.index, self.line_fragments(i), local_point.x);
        let at_wrap_end = offset == line.source_utf16.end
            && lines
                .get(i + 1)
                .is_some_and(|next| next.source_utf16.start == offset);
        CaretPosition {
            utf16_offset: offset,
            affinity: if at_wrap_end {
                WrapAffinity::Upstream
            } else {
                WrapAffinity::Downstream
            },
        }
    }

    pub fn selection_rects(&self, a: u64, b: u64) -> Vec<Bounds<Pixels>> {
        let (start, end) = (a.min(b), a.max(b));
        if start == end {
            return Vec::new();
        }
        let lines = self.lines();
        let first = lines.partition_point(|l| l.source_utf16.end <= start);
        lines[first..]
            .iter()
            .enumerate()
            .take_while(|(_, line)| line.source_utf16.start < end)
            .flat_map(|(rel, line)| {
                let fragments = self.line_fragments(first + rel);
                visual_ranges(line.cells(&self.index, fragments), start..end)
                    .into_iter()
                    .map(|r| {
                        Bounds::new(
                            point(r.start, line.top),
                            size(r.end - r.start, self.line_height),
                        )
                    })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DecorationKind, PAGE_PREFIX, span_color};
    use super::*;
    use crate::theme::ThemeMode;
    use ui::{AppContext as _, Application, FontWeight, HeadlessPlatform, Platform as _, TextRun};
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    fn insert(text: &str, format: Option<TextAttributes>) -> TextDeltaOp {
        TextDeltaOp::Insert {
            insert: TextInsert::Text(text.into()),
            format,
        }
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn paragraph_index_fits_in_the_size_of_a_text_index() {
        assert_eq!(std::mem::size_of::<ParagraphIndex>(), 48);
        assert_eq!(std::mem::size_of::<TextBiIndex>(), 48);
        eprintln!(
            "laid-out paragraph: {} bytes",
            std::mem::size_of::<LaidOutRichParagraph>()
        );
    }

    #[test]
    fn prepared_layout_matches_owned_layout_geometry_and_accessibility() {
        use super::super::ReferenceResolution;
        use crate::{directory::MentionUserState, i18n::Locale};

        let embed = TextDeltaOp::Insert {
            insert: TextInsert::Embed(vec![Any::True]),
            format: None,
        };
        let reference = Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("doc".into())),
            ]
            .into_iter()
            .collect(),
        ));
        let mention = Any::Object(Box::new(
            [("member".into(), Any::String("member-1".into()))]
                .into_iter()
                .collect(),
        ));
        let platform = HeadlessPlatform::new(400, 120, 1.);
        let app = Application::with_platform(platform)
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            let style = RichParagraphStyle::default();
            for (name, delta) in [
                ("empty", vec![]),
                (
                    "plain",
                    vec![insert("First line with words that wrap.", None)],
                ),
                ("Unicode", vec![insert("中文😀\r\nعربي hello", None)]),
                ("embed", vec![embed.clone()]),
                (
                    "marks, chips and embeds",
                    vec![
                        insert(
                            "bold and underlined ",
                            Some(
                                [("bold".into(), Any::True), ("underline".into(), Any::True)]
                                    .into(),
                            ),
                        ),
                        insert(" ", Some([("reference".into(), reference)].into())),
                        insert(" ", Some([("mention".into(), mention)].into())),
                        insert(
                            " ",
                            Some([("latex".into(), Any::String("x^2".into()))].into()),
                        ),
                        embed,
                        insert(" a second line\nand a hard break", None),
                    ],
                ),
            ] {
                let owned = RichParagraph::from_delta(delta.clone()).unwrap();
                for width in [50., 140., 500.] {
                    let actual = RichParagraph::prepare_from_delta(
                        &delta,
                        Locale::En,
                        |_| ReferenceResolution::Unknown,
                        |_| MentionUserState::Unknown,
                    )
                    .unwrap()
                    .into_layout(&ts, &style, width);
                    let expected = owned.layout(&ts, &style, width);
                    assert!(matches!(actual.index, ParagraphIndex::Owned(_)));
                    assert!(matches!(expected.index, ParagraphIndex::Shared(_)));
                    assert_layouts_bit_identical(name, &owned, &actual, &expected);
                    let accessibility = |layout: &LaidOutRichParagraph| {
                        let mut text = String::new();
                        layout.append_accessibility_text(&mut text);
                        text
                    };
                    assert_eq!(accessibility(&actual), accessibility(&expected), "{name}");
                }
            }
        });
    }

    #[test]
    fn line_probe_keeps_empty_single_and_multiple_fragments_in_source_order() {
        let platform = HeadlessPlatform::new(400, 120, 1.);
        let app = Application::with_platform(platform)
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            let style = RichParagraphStyle::default();
            let reference = Any::Object(Box::new(
                [
                    ("type".into(), Any::String("LinkedPage".into())),
                    ("pageId".into(), Any::String("doc".into())),
                ]
                .into_iter()
                .collect(),
            ));
            let mention = Any::Object(Box::new(
                [("member".into(), Any::String("member-1".into()))]
                    .into_iter()
                    .collect(),
            ));
            let mixed = vec![
                insert("你好 ", Some([("bold".into(), Any::True)].into())),
                insert(" ", Some([("reference".into(), reference)].into())),
                insert(" ", Some([("mention".into(), mention)].into())),
                insert("مرحبا world", Some([("italic".into(), Any::True)].into())),
            ];
            for (delta, expected_ranges) in [
                (vec![], &[][..]),
                (vec![insert("one word", None)], &[0..8][..]),
                (mixed, &[0..7, 7..8, 8..9, 9..25][..]),
            ] {
                let paragraph = RichParagraph::from_delta(delta).unwrap();
                let end = paragraph.index.grapheme_count();
                let layout = ParagraphLayout {
                    shaper: ParagraphShaper::new(paragraph.view(), &style, &ts),
                    limit: px(1000.),
                    line_height: px(style.line_height),
                    baseline: px(style.font_size),
                };
                let ProbeResult::Fits(fragments) = layout.probe(0, end) else {
                    panic!("line must fit");
                };
                let expected = match expected_ranges.len() {
                    0 => matches!(fragments, LineFrags::Empty),
                    1 => matches!(fragments, LineFrags::One(_)),
                    _ => matches!(fragments, LineFrags::Many(_)),
                };
                assert!(expected);
                let actual: Vec<_> = fragments
                    .as_slice()
                    .iter()
                    .map(|f| f.bytes.clone())
                    .collect();
                assert_eq!(actual, expected_ranges);
                let actual = paragraph.layout(&ts, &style, 75.);
                let expected = legacy_layout_counted(&paragraph, &ts, &style, 75.).0;
                assert_layouts_bit_identical("probe fragments", &paragraph, &actual, &expected);
            }
            let paragraph =
                RichParagraph::from_delta(vec![insert("a word\n你好 world", None)]).unwrap();
            let actual = paragraph.layout(&ts, &style, 70.);
            let expected = legacy_layout_counted(&paragraph, &ts, &style, 70.).0;
            assert_layouts_bit_identical("hard and soft breaks", &paragraph, &actual, &expected);
        });
    }

    #[test]
    fn reference_title_stroke_and_caret_end_at_adjacent_punctuation() {
        let platform = HeadlessPlatform::new(320, 64, 1.);
        let app = Application::with_platform(platform)
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            let style = RichParagraphStyle::default();
            let reference = Any::Object(Box::new(
                [
                    ("type".into(), Any::String("LinkedPage".into())),
                    ("pageId".into(), Any::String("doc".into())),
                    (
                        "title".into(),
                        Any::String("Desktop Shell Architecture".into()),
                    ),
                ]
                .into_iter()
                .collect(),
            ));
            for (suffix, gap) in [(".", 0.0), ("。", 0.0), (" and", 2.0)] {
                let paragraph = RichParagraph::from_delta(vec![
                    insert("See ", None),
                    insert(" ", Some([("reference".into(), reference.clone())].into())),
                    insert(suffix, None),
                ])
                .unwrap();
                let layout = paragraph.layout(&ts, &style, 320.);
                let line = &layout.lines()[0];
                let frags = layout.line_fragments(0);
                let title = &frags[1];
                let following = &frags[2];
                let title_x = title.text_x(line.x);
                let following_x = following.text_x(line.x);
                let title_end = title_x + title.shaped.width();
                let decorations = layout.inline_decorations();
                let chip = decorations
                    .iter()
                    .find(|d| matches!(d.kind, DecorationKind::ReferenceChip(_)))
                    .unwrap();
                let stroke = decorations
                    .iter()
                    .find(|d| d.kind == DecorationKind::ReferenceDivider)
                    .unwrap();
                assert_eq!(stroke.bounds.origin.x, title_x);
                assert!((stroke.bounds.right() - title_end).abs() <= px(0.001));
                assert_eq!(chip.bounds.right(), following_x);
                assert!((following_x - title_end - px(gap)).abs() <= px(0.001));
                let caret = layout.caret_rect(CaretPosition {
                    utf16_offset: 5,
                    affinity: WrapAffinity::Downstream,
                });
                assert_eq!(caret.origin.x, following_x);
                assert_eq!(layout.hit_test(caret.origin).utf16_offset, 5);
                assert_eq!(layout.selection_rects(4, 5)[0], chip.bounds);
            }
        });
    }

    /// Runs every layout, wrapping, alignment, mark, oracle, kerning, and bidi assertion
    /// inside a single `HeadlessPlatform` + font-registration session.
    #[test]
    fn rich_paragraph_layout_geometry_marks_alignment_and_bidi_invariants() {
        let oracle: serde_json::Value =
            serde_json::from_str(include_str!("../../../../oracle/style-oracle.json")).unwrap();
        let platform = HeadlessPlatform::new(128, 64, 1.);
        let app = Application::with_platform(platform)
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            let style = RichParagraphStyle::default();

            // 1. Wrapping, caret affinity, hit-testing, selection, letter-spacing & emergency breaks.
            let para = RichParagraph::from_delta(vec![insert(
                "link here https://example.org/averyveryveryveryverylongurl",
                None,
            )])
            .unwrap();
            let layout = para.layout(&ts, &style, 60.);
            assert!(layout.lines().len() > 4);
            assert!(layout.lines().iter().all(|line| line.width <= px(60.)));
            let first = &layout.lines()[0];
            assert_eq!(first.baseline_y, px(17.));
            let upstream = CaretPosition {
                utf16_offset: first.source_utf16.end,
                affinity: WrapAffinity::Upstream,
            };
            let downstream = CaretPosition {
                affinity: WrapAffinity::Downstream,
                ..upstream
            };
            let prev = layout.caret_rect(upstream);
            let next = layout.caret_rect(downstream);
            assert!(prev.origin.y < next.origin.y);
            assert_eq!(
                layout.hit_test(prev.origin + point(px(15.), px(2.))),
                upstream
            );
            assert_eq!(
                layout.hit_test(next.origin + point(px(0.), px(2.))),
                downstream
            );
            let rects = layout.selection_rects(0, para.index.utf16_len());
            assert_eq!(rects.len(), layout.lines().len());
            for (rect, line) in rects.iter().zip(layout.lines()) {
                assert_eq!(rect.size.width, line.width);
            }
            let heading = RichParagraphStyle {
                font_size: 28.,
                line_height: 36.,
                baseline_offset: Some(29.),
                ..style.clone()
            };
            assert!(
                para.layout(
                    &ts,
                    &RichParagraphStyle {
                        letter_spacing: -0.56,
                        ..heading.clone()
                    },
                    1000.
                )
                .size()
                .width
                    < para.layout(&ts, &heading, 1000.).size().width
            );
            assert_eq!(
                para.layout(&ts, &heading, 1000.).lines()[0].baseline_y,
                px(29.)
            );
            let breaks = RichParagraph::from_delta(vec![insert("a\r\n\n😀\n", None)])
                .unwrap()
                .layout(&ts, &style, 1.);
            assert_eq!(
                breaks
                    .lines()
                    .iter()
                    .map(|l| l.source_utf16.clone())
                    .collect::<Vec<_>>(),
                vec![0..1, 3..3, 4..6, 7..7]
            );
            assert!(breaks.size().width <= px(1.));
            for family in ["Inter", "IBM Plex Mono"] {
                assert!(
                    cx.text_system()
                        .all_font_names()
                        .iter()
                        .any(|name| name == family)
                );
            }

            // 2. Themed inline code & link geometry against the browser oracle (Light & Dark).
            let inline_para = RichParagraph::from_delta(vec![
                insert("code", Some([("code".into(), Any::True)].into())),
                insert(
                    "link",
                    Some([("link".into(), Any::String("url".into()))].into()),
                ),
            ])
            .unwrap();
            let css_color = |c: ui::Hsla| {
                let c: ui::Rgba = c.into();
                format!(
                    "rgb({}, {}, {})",
                    (c.r * 255.).round(),
                    (c.g * 255.).round(),
                    (c.b * 255.).round()
                )
            };
            for (mode, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
                let themed = RichParagraphStyle::from_theme(mode);
                let formats = &oracle["themes"][name]["inline_formats"];
                let code = &formats["inline_code"]["computed"];
                assert_eq!(
                    css_color(themed.code_bg),
                    code["background_color"].as_str().unwrap()
                );
                assert_eq!(
                    css_color(themed.code_border),
                    code["border_top_color"].as_str().unwrap()
                );
                for (v, key) in [
                    (themed.code_font_size, "font_size"),
                    (themed.code_border_width, "border_top_width"),
                    (themed.code_radius, "border_radius"),
                    (themed.code_padding_x, "padding_left"),
                    (themed.code_padding_x, "padding_right"),
                    (themed.code_padding_bottom, "padding_bottom"),
                ] {
                    assert_eq!(format!("{v}px"), code[key].as_str().unwrap());
                }
                let layout = inline_para.layout(&ts, &themed, 300.);
                let pill = layout
                    .inline_decorations()
                    .iter()
                    .find(|d| d.kind == DecorationKind::CodePill)
                    .unwrap();
                assert_eq!(
                    layout.lines()[0].baseline_y - pill.bounds.origin.y,
                    px(formats["inline_code"]["baseline_offset_px"]
                        .as_f64()
                        .unwrap() as f32)
                );
                assert_eq!(
                    pill.bounds.size.height,
                    px(formats["inline_code"]["rect"]["height"].as_f64().unwrap() as f32)
                );
                assert_eq!(
                    css_color(themed.link_color),
                    formats["link"]["computed"]["color"].as_str().unwrap()
                );
                assert_eq!(formats["link"]["computed"]["text_decoration_line"], "none");
                assert!(
                    layout
                        .inline_decorations()
                        .iter()
                        .all(|d| d.kind != DecorationKind::Underline)
                );
                assert_eq!(themed.chip_bg.a, 0.);
            }

            // 3. Color/highlight resolution and CSS `bolder` weight stepping.
            let colored = |key: &str, value: &str| {
                insert(
                    "mark",
                    Some([(key.into(), Any::String(value.into()))].into()),
                )
            };
            let marked_para = RichParagraph::from_delta(vec![
                colored("background", "var(--affine-text-highlight-orange)"),
                insert(" ", None),
                colored("color", "var(--affine-text-highlight-foreground-blue)"),
                insert(" ", None),
                colored("background", "not-a-color"),
            ])
            .unwrap();
            assert_eq!(
                marked_para.spans()[0].marks.background.as_deref(),
                Some("var(--affine-text-highlight-orange)")
            );
            let layout = marked_para.layout(&ts, &style, 300.);
            let highlights: Vec<_> = layout
                .inline_decorations()
                .iter()
                .filter(|d| d.kind == DecorationKind::Highlight)
                .collect();
            assert_eq!(highlights.len(), 1);
            assert_eq!(highlights[0].source_utf16, 0..4);
            assert_eq!(
                Some(highlights[0].color),
                style.theme.css_var("--affine-text-highlight-orange")
            );
            assert_eq!(highlights[0].bounds.size.height, layout.line_height());
            assert_eq!(
                span_color(&style, &marked_para.spans()[2]),
                style
                    .theme
                    .css_var("--affine-text-highlight-foreground-blue")
                    .unwrap()
            );
            assert_eq!(
                span_color(&style, &marked_para.spans()[0]),
                style.text_color
            );
            let bold = RichParagraph::from_delta(vec![insert(
                "Bolder",
                Some([("bold".into(), Any::True)].into()),
            )])
            .unwrap();
            let bold_width = |base_weight| {
                let s = RichParagraphStyle {
                    base_weight,
                    ..RichParagraphStyle::default()
                };
                bold.layout(&ts, &s, 300.).size().width
            };
            let mut font = ui::font("Inter");
            let mut plain_width = |weight| {
                font.weight = weight;
                let run = TextRun {
                    len: 6,
                    font: font.clone(),
                    color: style.text_color,
                    ..Default::default()
                };
                ts.shape_line("Bolder".into(), px(style.font_size), &[run], None)
                    .width()
            };
            for (base, expected) in [
                (FontWeight::NORMAL, FontWeight::BOLD),
                (FontWeight::SEMIBOLD, FontWeight::BLACK),
            ] {
                assert_eq!(bold_width(base), plain_width(expected));
            }

            // 4. Inline reference wraps as an atomic object leaving preceding words on their line.
            let reference = Any::Object(Box::new(
                [
                    ("type".into(), Any::String("LinkedPage".into())),
                    ("pageId".into(), Any::String("doc:abc".into())),
                    ("title".into(), Any::String("Edgeless notes".into())),
                ]
                .into_iter()
                .collect(),
            ));
            let prefix = "Reference such as ";
            let at = prefix.len() as u64;
            let ref_para = RichParagraph::from_delta(vec![
                insert(prefix, None),
                insert(" ", Some([("reference".into(), reference)].into())),
                insert(". Next", None),
            ])
            .unwrap();
            let chip = ref_para
                .layout(&ts, &style, 2000.)
                .selection_rects(at, at + 1)[0];
            let ref_width = f32::from(chip.origin.x + chip.size.width * 0.5);
            let ref_layout = ref_para.layout(&ts, &style, ref_width);
            assert_eq!(ref_layout.lines()[0].source_utf16, 0..at);
            assert_eq!(ref_layout.lines()[1].source_utf16.start, at);
            assert!(ref_layout.lines()[1].source_utf16.end > at + 1);

            // 5. Center & right alignment move glyphs, carets, and decorations together.
            let limit = 120.;
            let aligned_para = RichParagraph::from_delta(vec![
                insert("Aligned ", None),
                insert("code", Some([("code".into(), Any::True)].into())),
                insert(" wraps over several lines", None),
            ])
            .unwrap();
            let left = aligned_para.layout(&ts, &style, limit);
            assert!(left.lines().len() > 2);
            for align in [TextAlign::Center, TextAlign::Right] {
                let aligned_style = RichParagraphStyle {
                    align,
                    ..RichParagraphStyle::default()
                };
                let layout = aligned_para.layout(&ts, &aligned_style, limit);
                assert_eq!(layout.lines().len(), left.lines().len());
                for (line, reference) in layout.lines().iter().zip(left.lines()) {
                    assert_eq!(line.source_utf16, reference.source_utf16);
                    assert_eq!(line.width, reference.width);
                    let free = px(limit) - line.width;
                    let expected = match align {
                        TextAlign::Right => free.floor(),
                        _ => (free * 0.5).floor(),
                    };
                    assert_eq!(line.x, expected);
                    assert!(line.x + line.width <= px(limit));
                    let start = CaretPosition {
                        utf16_offset: line.source_utf16.start,
                        affinity: WrapAffinity::Downstream,
                    };
                    assert_eq!(layout.caret_rect(start).origin.x, line.x);
                    let hit = layout.hit_test(point(line.x, line.top + px(1.)));
                    assert_eq!(hit.utf16_offset, line.source_utf16.start);
                }
                let pill = |layout: &LaidOutRichParagraph| {
                    layout
                        .inline_decorations()
                        .iter()
                        .find(|d| d.kind == DecorationKind::CodePill)
                        .unwrap()
                        .bounds
                };
                assert_eq!(
                    pill(&layout).origin.x,
                    pill(&left).origin.x + layout.lines()[0].x
                );
                assert_eq!(layout.size().width.max(px(limit)), px(limit));
                let empty = RichParagraph::from_delta(Vec::new()).unwrap().layout(
                    &ts,
                    &aligned_style,
                    limit,
                );
                let caret = empty.caret_rect(CaretPosition {
                    utf16_offset: 0,
                    affinity: WrapAffinity::Downstream,
                });
                assert_eq!(
                    caret.origin.x,
                    match align {
                        TextAlign::Right => px(limit),
                        _ => px(limit * 0.5),
                    }
                );
            }

            // 6. Paint-only marks preserve AV kerning and carets.
            let kern_layout = |ops| {
                RichParagraph::from_delta(ops)
                    .unwrap()
                    .layout(&ts, &style, 20.)
            };
            let plain = kern_layout(vec![insert("AV", None)]);
            assert_eq!(plain.lines().len(), 1);
            for attr in [
                ("underline", Any::True),
                ("link", Any::String("url".into())),
            ] {
                let marked = kern_layout(vec![
                    insert("A", None),
                    insert("V", Some([(attr.0.into(), attr.1)].into())),
                ]);
                assert_eq!(marked.lines().len(), 1);
                assert_eq!(marked.size(), plain.size());
                for offset in 0..=2 {
                    let pos = CaretPosition {
                        utf16_offset: offset,
                        affinity: WrapAffinity::Downstream,
                    };
                    assert_eq!(marked.caret_rect(pos), plain.caret_rect(pos));
                }
                let d = marked.inline_decorations().first().unwrap();
                assert_eq!(d.source_utf16, 1..2);
                assert_eq!(
                    d.bounds.size.width,
                    marked.selection_rects(1, 2)[0].size.width
                );
            }

            // 7. RTL graphemes have decreasing visual edges in pure and mixed lines.
            for (text, i) in [("אב", 0), ("Hi אב", 3)] {
                let p = RichParagraph::from_delta(vec![insert(text, None)]).unwrap();
                let layout = p.layout(&ts, &style, 128.);
                let caret = |n| CaretPosition {
                    utf16_offset: n,
                    affinity: WrapAffinity::Downstream,
                };
                let edge = |n| layout.caret_rect(caret(n)).origin.x;
                assert!(
                    edge(i) > edge(i + 1) && edge(i + 1) > edge(i + 2),
                    "{text}: {:?}",
                    layout.lines()[0].cells(&layout.index, layout.line_fragments(0))
                );
                for n in 0..p.index().utf16_len() {
                    assert!(layout.selection_rects(n, n + 1)[0].size.width > px(0.));
                }
                for n in 0..=p.index().utf16_len() {
                    assert_eq!(
                        layout.hit_test(layout.caret_rect(caret(n)).origin),
                        caret(n),
                        "{text}"
                    );
                }
                if i > 0 {
                    assert!(edge(0) < edge(1));
                }
            }

            // 8. Inline latex chips (populated, empty, mixed with inline code and references).
            let mixed_ref = Any::Object(Box::new(
                [
                    ("type".into(), Any::String("LinkedPage".into())),
                    ("pageId".into(), Any::String("doc:math".into())),
                    ("title".into(), Any::String("Algebra".into())),
                ]
                .into_iter()
                .collect(),
            ));
            let latex_cases: [(&str, Vec<TextDeltaOp>, usize, usize, &str); 5] = [
                (
                    "simple inline latex",
                    vec![
                        insert("m ", None),
                        insert(
                            " ",
                            Some([("latex".into(), Any::String("x".into()))].into()),
                        ),
                        insert(" ", None),
                    ],
                    1,
                    0,
                    "m x ",
                ),
                (
                    "latex starting with PAGE_PREFIX keeps literal text",
                    vec![insert(
                        " ",
                        Some([("latex".into(), Any::String(format!("{PAGE_PREFIX}x")))].into()),
                    )],
                    1,
                    0,
                    PAGE_PREFIX,
                ),
                (
                    "mixed inline latex and code",
                    vec![
                        insert("m ", None),
                        insert(
                            " ",
                            Some([("latex".into(), Any::String("x^2".into()))].into()),
                        ),
                        insert(" c ", None),
                        insert("k", Some([("code".into(), Any::True)].into())),
                        insert(" e", None),
                    ],
                    2,
                    0,
                    "m x^2 c k e",
                ),
                (
                    "empty inline latex displays Equation",
                    vec![
                        insert(" ", Some([("latex".into(), Any::String("".into()))].into())),
                        insert(" ", None),
                    ],
                    1,
                    0,
                    "Equation ",
                ),
                (
                    "mixed reference chip and inline latex chip",
                    vec![
                        insert("See ", None),
                        insert(" ", Some([("reference".into(), mixed_ref)].into())),
                        insert(" for ", None),
                        insert(
                            " ",
                            Some([("latex".into(), Any::String("a+b".into()))].into()),
                        ),
                    ],
                    1,
                    1,
                    "See ",
                ),
            ];
            for (name, ops, expected_pills, expected_refs, display_prefix) in latex_cases {
                let para = RichParagraph::from_delta(ops).unwrap();
                assert!(
                    para.display_text().starts_with(display_prefix),
                    "{name}: display {:?}",
                    para.display_text()
                );
                let layout = para.layout(&ts, &style, 480.);
                assert_eq!(
                    layout
                        .inline_decorations()
                        .iter()
                        .filter(|d| matches!(
                            d.kind,
                            DecorationKind::CodePill | DecorationKind::LatexChip(_)
                        ))
                        .count(),
                    expected_pills,
                    "{name}: pill/latex chip count"
                );
                assert_eq!(
                    layout
                        .inline_decorations()
                        .iter()
                        .filter(|d| matches!(d.kind, DecorationKind::ReferenceChip(_)))
                        .count(),
                    expected_refs,
                    "{name}: ReferenceChip count"
                );
                assert_eq!(
                    layout
                        .inline_decorations()
                        .iter()
                        .filter(|d| matches!(d.kind, DecorationKind::DocGlyph(_)))
                        .count(),
                    expected_refs,
                    "{name}: DocGlyph count"
                );
                let len = para.index().utf16_len();
                for offset in 0..=len {
                    let pos = CaretPosition {
                        utf16_offset: offset,
                        affinity: WrapAffinity::Downstream,
                    };
                    let rect = layout.caret_rect(pos);
                    let hit = layout.hit_test(rect.origin + point(px(0.), px(2.)));
                    assert!(hit.utf16_offset <= len, "{name}: hit out of range");
                }
                for offset in 0..len {
                    let rects = layout.selection_rects(offset, offset + 1);
                    assert!(!rects.is_empty(), "{name}: selection rect at {offset}");
                    assert!(rects[0].size.width > px(0.), "{name}: non-zero width");
                }
            }
        });
    }

    struct CountingTextSystem {
        inner: std::sync::Arc<dyn ui::PlatformTextSystem>,
        layout_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        layout_bytes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        width: Option<fn(&str) -> f32>,
    }

    impl CountingTextSystem {
        fn record(&self, text: &str, mut line: ui::LineLayout) -> ui::LineLayout {
            self.layout_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.layout_bytes
                .fetch_add(text.len(), std::sync::atomic::Ordering::Relaxed);
            if let Some(width) = self.width {
                let width = px(width(text));
                if line.width > Pixels::ZERO {
                    let scale = f32::from(width) / f32::from(line.width);
                    for glyph in line.runs.iter_mut().flat_map(|run| &mut run.glyphs) {
                        glyph.position.x *= scale;
                    }
                }
                line.width = width;
            }
            line
        }
    }

    impl ui::PlatformTextSystem for CountingTextSystem {
        fn add_fonts(&self, fonts: Vec<std::borrow::Cow<'static, [u8]>>) -> ui::Result<()> {
            self.inner.add_fonts(fonts)
        }
        fn all_font_names(&self) -> Vec<String> {
            self.inner.all_font_names()
        }
        fn font_id(&self, descriptor: &ui::Font) -> ui::Result<ui::FontId> {
            self.inner.font_id(descriptor)
        }
        fn font_metrics(&self, font_id: ui::FontId) -> ui::FontMetrics {
            self.inner.font_metrics(font_id)
        }
        fn typographic_bounds(
            &self,
            font_id: ui::FontId,
            glyph_id: ui::GlyphId,
        ) -> ui::Result<Bounds<f32>> {
            self.inner.typographic_bounds(font_id, glyph_id)
        }
        fn advance(&self, font_id: ui::FontId, glyph_id: ui::GlyphId) -> ui::Result<Size<f32>> {
            self.inner.advance(font_id, glyph_id)
        }
        fn glyph_for_char(&self, font_id: ui::FontId, ch: char) -> Option<ui::GlyphId> {
            self.inner.glyph_for_char(font_id, ch)
        }
        fn glyph_raster_bounds(
            &self,
            params: &ui::RenderGlyphParams,
        ) -> ui::Result<Bounds<ui::DevicePixels>> {
            self.inner.glyph_raster_bounds(params)
        }
        fn rasterize_glyph(
            &self,
            params: &ui::RenderGlyphParams,
            raster_bounds: Bounds<ui::DevicePixels>,
        ) -> ui::Result<(Size<ui::DevicePixels>, Vec<u8>)> {
            self.inner.rasterize_glyph(params, raster_bounds)
        }
        fn layout_line(
            &self,
            text: &str,
            font_size: Pixels,
            runs: &[ui::FontRun],
        ) -> ui::LineLayout {
            self.record(text, self.inner.layout_line(text, font_size, runs))
        }
        fn layout_line_with_direction(
            &self,
            text: &str,
            font_size: Pixels,
            runs: &[ui::FontRun],
            base_direction: ui::BaseDirection,
        ) -> ui::LineLayout {
            self.record(
                text,
                self.inner
                    .layout_line_with_direction(text, font_size, runs, base_direction),
            )
        }
        fn recommended_rendering_mode(
            &self,
            font_id: ui::FontId,
            font_size: Pixels,
        ) -> ui::TextRenderingMode {
            self.inner.recommended_rendering_mode(font_id, font_size)
        }
    }

    fn reference_break_opportunities(paragraph: &RichParagraph) -> Vec<usize> {
        const OBJECT: char = '\u{fffc}';
        let mut text = String::with_capacity(paragraph.source.len());
        let mut references = Vec::new();
        for span in &paragraph.spans {
            if span.chip {
                references.push(text.len());
                text.push(OBJECT);
            } else {
                text.push_str(&paragraph.source[span.source_bytes.clone()]);
            }
        }
        let extra = OBJECT.len_utf8() - 1;
        linebreaks(&text)
            .map(|(byte, _)| byte - extra * references.partition_point(|&at| at < byte))
            .collect()
    }

    /// Reference implementation mirroring the pre-optimization exponential `fit_end` and
    /// two-pass shaping loop for bit-for-bit parity checks.
    fn legacy_layout_counted(
        paragraph: &RichParagraph,
        ts: &WindowTextSystem,
        style: &RichParagraphStyle,
        max_width: f32,
    ) -> (LaidOutRichParagraph, usize) {
        let line_height = px(style.line_height.max(1.));
        let mut font = ui::font(style.font_family.clone());
        font.weight = style.base_weight;
        if style.base_italic {
            font.style = FontStyle::Italic;
        }
        let id = ts.resolve_font(&font);
        let ascent = ts.ascent(id, px(style.font_size));
        let descent = ts.descent(id, px(style.font_size)).abs();
        let layout = ParagraphLayout {
            shaper: ParagraphShaper::new(paragraph.view(), style, ts),
            limit: px(max_width.max(0.)),
            line_height,
            baseline: style
                .baseline_offset
                .map(px)
                .unwrap_or_else(|| ((line_height + ascent - descent) / 2.).round()),
        };
        let fits = |start: usize, end: usize| -> bool {
            layout
                .shaper
                .fragments(start, end)
                .map(|f| f.width())
                .sum::<Pixels>()
                <= layout.limit
        };
        let fit_end = |start: usize, end: usize| -> usize {
            if end - start <= 256 && fits(start, end) {
                return end;
            }
            let mut lo = start + 1;
            let mut step = 2usize;
            while lo < end {
                let mut hi = start.saturating_add(step).min(end);
                if fits(start, hi) {
                    lo = hi;
                    step = step.saturating_mul(2);
                    continue;
                }
                while hi - lo > 1 {
                    let mid = lo + (hi - lo) / 2;
                    if fits(start, mid) {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                break;
            }
            lo
        };
        let breaks = reference_break_opportunities(paragraph);
        assert_eq!(paragraph.view().break_opportunities(), breaks);
        let mut lines = LineAccum::Empty;
        let mut decorations = Vec::new();
        let mut width = Pixels::ZERO;
        let mut top = Pixels::ZERO;
        let mut start = 0;
        let mut append = |a, b| {
            let frags = layout.shaper.fragments(a, b).collect();
            let line_right = layout.push_line_from_fragments(
                a,
                b,
                top,
                frags,
                false,
                1,
                &mut lines,
                &mut decorations,
            );
            width = width.max(line_right);
            top += line_height;
        };
        for end in (0..paragraph.index.grapheme_count())
            .filter(|&i| {
                matches!(
                    &paragraph.source
                        [paragraph.index.grapheme_byte(i)..paragraph.index.grapheme_byte(i + 1)],
                    "\n" | "\r"
                        | "\r\n"
                        | "\u{000b}"
                        | "\u{000c}"
                        | "\u{0085}"
                        | "\u{2028}"
                        | "\u{2029}"
                )
            })
            .chain(std::iter::once(paragraph.index.grapheme_count()))
        {
            if start == end {
                append(start, end);
            }
            while start < end {
                let fitted = fit_end(start, end);
                let mut next = fitted;
                if fitted < end {
                    let fitted_byte = paragraph.index.grapheme_byte(fitted);
                    let i = breaks.partition_point(|&b| b <= fitted_byte);
                    if let Some(&byte) = i.checked_sub(1).and_then(|j| breaks.get(j))
                        && byte > paragraph.index.grapheme_byte(start)
                        && let Some(boundary) = paragraph.index.exact_grapheme_at_byte(byte)
                    {
                        next = boundary;
                    }
                }
                append(start, next);
                start = next;
            }
            start = end + 1;
        }
        let shape_calls = layout.shaper.shape_calls();
        (
            LaidOutRichParagraph {
                lines: lines.finish(),
                decorations: decorations.into_boxed_slice(),
                index: ParagraphIndex::Shared(Arc::clone(&paragraph.index)),
                style: ParagraphPaintStyle::from_style(style),
                size: size(width, top),
                line_height,
                wrap_key: None,
            },
            shape_calls,
        )
    }

    fn assert_layouts_bit_identical(
        label: &str,
        para: &RichParagraph,
        actual: &LaidOutRichParagraph,
        expected: &LaidOutRichParagraph,
    ) {
        assert_eq!(actual.size(), expected.size(), "{label}: size mismatch");
        assert_eq!(
            actual.lines().len(),
            expected.lines().len(),
            "{label}: line count mismatch"
        );
        for (idx, (a, e)) in actual.lines().iter().zip(expected.lines()).enumerate() {
            assert_eq!(
                a.source_utf16, e.source_utf16,
                "{label}: line {idx} source_utf16"
            );
            assert_eq!(
                f32::from(a.x).to_bits(),
                f32::from(e.x).to_bits(),
                "{label}: line {idx} x"
            );
            assert_eq!(
                f32::from(a.width).to_bits(),
                f32::from(e.width).to_bits(),
                "{label}: line {idx} width"
            );
            assert_eq!(
                f32::from(a.baseline_y).to_bits(),
                f32::from(e.baseline_y).to_bits(),
                "{label}: line {idx} baseline_y"
            );
            assert_eq!(
                f32::from(a.top).to_bits(),
                f32::from(e.top).to_bits(),
                "{label}: line {idx} top"
            );
            let a_frags = actual.line_fragments(idx);
            let e_frags = expected.line_fragments(idx);
            assert_eq!(
                a_frags.len(),
                e_frags.len(),
                "{label}: line {idx} fragment count"
            );
            for (fi, (af, ef)) in a_frags.iter().zip(e_frags).enumerate() {
                assert_eq!(
                    af.shaped.runs.len(),
                    ef.shaped.runs.len(),
                    "{label}: run count"
                );
                for (ar, er) in af.shaped.runs.iter().zip(&ef.shaped.runs) {
                    assert_eq!(ar.glyphs.len(), er.glyphs.len(), "{label}: glyph count");
                    for (ag, eg) in ar.glyphs.iter().zip(&er.glyphs) {
                        let bits = |g: &ui::ShapedGlyph| {
                            (g.id, g.index, g.position.map(|p| f32::from(p).to_bits()))
                        };
                        assert_eq!(bits(ag), bits(eg), "{label}: line {idx} frag {fi} glyph");
                    }
                }
                assert_eq!(
                    af.bytes(),
                    ef.bytes(),
                    "{label}: line {idx} frag {fi} bytes"
                );
                assert_eq!(af.is_chip, ef.is_chip, "{label}: line {idx} frag {fi} chip");
                assert_eq!(
                    af.base_rtl, ef.base_rtl,
                    "{label}: line {idx} frag {fi} base_rtl"
                );
                assert_eq!(
                    f32::from(af.text_x(a.x)).to_bits(),
                    f32::from(ef.text_x(e.x)).to_bits(),
                    "{label}: line {idx} frag {fi} x"
                );
                assert_eq!(
                    f32::from(af.cell_left).to_bits(),
                    f32::from(ef.cell_left).to_bits(),
                    "{label}: line {idx} frag {fi} cell_left"
                );
                assert_eq!(
                    f32::from(af.cell_right).to_bits(),
                    f32::from(ef.cell_right).to_bits(),
                    "{label}: line {idx} frag {fi} cell_right"
                );
                assert_eq!(
                    f32::from(af.inset_start).to_bits(),
                    f32::from(ef.inset_start).to_bits(),
                    "{label}: line {idx} frag {fi} inset_start"
                );
                assert_eq!(
                    f32::from(af.shaped.width()).to_bits(),
                    f32::from(ef.shaped.width()).to_bits(),
                    "{label}: line {idx} frag {fi} shaped width"
                );
            }
        }
        assert_eq!(
            actual.inline_decorations().len(),
            expected.inline_decorations().len(),
            "{label}: decoration count"
        );
        for (idx, (a, e)) in actual
            .inline_decorations()
            .iter()
            .zip(expected.inline_decorations())
            .enumerate()
        {
            assert_eq!(a.kind, e.kind, "{label}: decoration {idx} kind");
            assert_eq!(a.bounds, e.bounds, "{label}: decoration {idx} bounds");
            assert_eq!(
                a.source_utf16, e.source_utf16,
                "{label}: decoration {idx} source_utf16"
            );
            assert_eq!(a.color, e.color, "{label}: decoration {idx} color");
        }
        let utf16_len = para.index().utf16_len();
        let step = (utf16_len / 64).max(1);
        let mut offsets: Vec<u64> = (0..=utf16_len).step_by(step as usize).collect();
        if offsets.last().copied() != Some(utf16_len) {
            offsets.push(utf16_len);
        }
        for &offset in &offsets {
            for affinity in [WrapAffinity::Upstream, WrapAffinity::Downstream] {
                let pos = CaretPosition {
                    utf16_offset: offset,
                    affinity,
                };
                assert_eq!(
                    actual.caret_rect(pos),
                    expected.caret_rect(pos),
                    "{label}: caret_rect({offset}, {affinity:?})"
                );
            }
        }
        for line in expected.lines() {
            for frac in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
                let pt = point(
                    line.x + line.width * frac,
                    line.top + actual.line_height() * 0.5,
                );
                assert_eq!(
                    actual.hit_test(pt),
                    expected.hit_test(pt),
                    "{label}: hit_test({pt:?})"
                );
            }
        }
        for &(a, b) in &[
            (0, 0),
            (0, utf16_len),
            (0, (utf16_len / 3).min(utf16_len)),
            (utf16_len / 4, (utf16_len * 3 / 4).min(utf16_len)),
            (utf16_len.saturating_sub(5), utf16_len),
        ] {
            assert_eq!(
                actual.selection_rects(a, b),
                expected.selection_rects(a, b),
                "{label}: selection_rects({a}, {b})"
            );
        }
    }

    #[test]
    fn single_pass_wrap_matches_legacy_geometry_caret_hit_test_and_selection_across_scripts_and_chips()
     {
        let platform = HeadlessPlatform::new(400, 120, 1.);
        let app = Application::with_platform(platform)
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            let base_style = RichParagraphStyle::default();
            let make_ref = |id: &str, title: &str| {
                Any::Object(Box::new(
                    [
                        ("type".into(), Any::String("LinkedPage".into())),
                        ("pageId".into(), Any::String(id.into())),
                        ("title".into(), Any::String(title.into())),
                    ]
                    .into_iter()
                    .collect(),
                ))
            };
            let long_url = format!("https://example.org/path/{}", "segment12345".repeat(26));
            let long_single_line = "word ".repeat(65);
            let cases: Vec<(&str, Vec<TextDeltaOp>, RichParagraphStyle, Vec<f32>)> = vec![
                (
                    "ascii single and multiline",
                    vec![insert(
                        "The quick brown fox jumps over the lazy dog while verifying bit-identical rich paragraph line wrapping across widths.",
                        None,
                    )],
                    base_style.clone(),
                    vec![0.0, 1.0, 12.0, 60.0, 160.0, 320.0, 1000.0],
                ),
                (
                    "cjk multiline",
                    vec![insert(
                        "富文本段落单趟折行需要在中文、日文かな与韩文한글混排场景下保持与原折行算法逐位一致的换行点与选区矩形。",
                        None,
                    )],
                    base_style.clone(),
                    vec![1.0, 18.0, 72.0, 140.0, 260.0, 900.0],
                ),
                (
                    "rtl and mixed bidi",
                    vec![insert(
                        "Hello שלום עולם world مرحبا بالعالم 12345 testing mixed bidi wrapping אבגדהוזחטיכלמנסעפצקרשת end.",
                        None,
                    )],
                    base_style.clone(),
                    vec![1.0, 48.0, 110.0, 180.0, 320.0, 900.0],
                ),
                (
                    "ligatures and negative kerning",
                    vec![insert(
                        "AVATAR WAVE To Yo VA AV office official waffle difficult fluency ffi ffl fi fl AVAVAV",
                        None,
                    )],
                    base_style.clone(),
                    vec![16.0, 45.0, 88.0, 150.0, 400.0],
                ),
                (
                    "negative letter spacing",
                    vec![insert(
                        "Heading text with negative letter spacing wrapping over multiple lines AV WA To Yo",
                        None,
                    )],
                    RichParagraphStyle {
                        font_size: 28.,
                        line_height: 36.,
                        letter_spacing: -0.56,
                        ..base_style.clone()
                    },
                    vec![20.0, 120.0, 240.0, 1200.0],
                ),
                (
                    "positive letter spacing",
                    vec![insert(
                        "Tracked text with positive letter spacing across narrow and wide boxes",
                        None,
                    )],
                    RichParagraphStyle {
                        letter_spacing: 1.75,
                        ..base_style.clone()
                    },
                    vec![24.0, 90.0, 180.0, 800.0],
                ),
                (
                    "inline code and formatting marks",
                    vec![
                        insert("Prefix ", None),
                        insert(
                            "very_long_inline_code_identifier_that_wraps_inside_pill",
                            Some([("code".into(), Any::True)].into()),
                        ),
                        insert(" then ", None),
                        insert(
                            "bold italic link",
                            Some(
                                [
                                    ("bold".into(), Any::True),
                                    ("italic".into(), Any::True),
                                    ("underline".into(), Any::True),
                                    ("strike".into(), Any::True),
                                    ("link".into(), Any::String("https://affine.pro".into())),
                                ]
                                .into(),
                            ),
                        ),
                        insert(" suffix.", None),
                    ],
                    base_style.clone(),
                    vec![20.0, 80.0, 145.0, 260.0, 900.0],
                ),
                (
                    "reference and latex chips",
                    vec![
                        insert("Compare ", None),
                        insert(
                            " ",
                            Some([("reference".into(), make_ref("doc:1", "Design Spec"))].into()),
                        ),
                        insert(". Next ", None),
                        insert(
                            " ",
                            Some([("latex".into(), Any::String("E=mc^2".into()))].into()),
                        ),
                        insert(" and ", None),
                        insert(
                            " ",
                            Some([("latex".into(), Any::String("".into()))].into()),
                        ),
                        insert(" then ", None),
                        insert(
                            " ",
                            Some([("reference".into(), make_ref("doc:2", "Notes"))].into()),
                        ),
                        insert("。Done", None),
                    ],
                    base_style.clone(),
                    vec![10.0, 75.0, 130.0, 210.0, 700.0],
                ),
                (
                    "spaceless long url",
                    vec![insert(&long_url, None)],
                    base_style.clone(),
                    vec![1.0, 40.0, 95.0, 220.0, 3000.0],
                ),
                (
                    "over 256 graphemes wide single line and wrapped",
                    vec![insert(&long_single_line, None)],
                    base_style.clone(),
                    vec![90.0, 240.0, 5000.0],
                ),
                (
                    "hard breaks and empty lines",
                    vec![insert("line one wraps here\r\n\n😀👨‍👩‍👧‍👦🎉\nfinal line\n", None)],
                    base_style.clone(),
                    vec![1.0, 50.0, 300.0],
                ),
                (
                    "gfx per delta rtl",
                    vec![
                        insert("LTR prefix ", None),
                        insert("שלום עולם רחב מאוד שמתקפל לשורות ", None),
                        insert("tail words", None),
                    ],
                    RichParagraphStyle {
                        gfx_per_delta_rtl: true,
                        align: TextAlign::Center,
                        ..base_style.clone()
                    },
                    vec![60.0, 140.0, 480.0],
                ),
                (
                    "arabic ligatures 60 widths",
                    vec![insert(
                        "مرحبا بالعالم هذا نص عربي طويل جدا لا كلام للاختبار مع اللام ألف لا ولا",
                        None,
                    )],
                    base_style.clone(),
                    (9..=68).map(|i| (i * 5) as f32).collect(),
                ),
                (
                    "ascii vertical tab and form feed hard breaks",
                    vec![insert(
                        "alpha beta\x0bgamma delta wraps here\x0cepsilon\rzeta\nend",
                        None,
                    )],
                    base_style.clone(),
                    vec![1.0, 48.0, 96.0, 320.0],
                ),
                (
                    "unicode nel ls ps hard breaks",
                    vec![insert(
                        "中文一段落\u{0085}中文二段落\u{2028}中文三段落\u{2029}尾行",
                        None,
                    )],
                    base_style.clone(),
                    vec![24.0, 72.0, 240.0],
                ),
                (
                    "trailing multi spaces wrap",
                    vec![insert("Alpha     Beta     Gamma     Delta     Epsilon", None)],
                    base_style.clone(),
                    vec![30.0, 42.0, 58.0, 76.0, 105.0, 140.0, 300.0],
                ),
                (
                    "embed object without chips",
                    vec![
                        insert("Before embed ", None),
                        TextDeltaOp::Insert {
                            insert: TextInsert::Embed(vec![Any::True]),
                            format: None,
                        },
                        insert(" after embed words wrap cleanly.", None),
                    ],
                    base_style.clone(),
                    vec![20.0, 65.0, 120.0, 260.0],
                ),
                (
                    "emoji and zwj mixed with latin and cjk",
                    vec![insert(
                        "Hello 😀👨‍👩‍👧‍👦🎉 world 中文混排与Emoji折行测试 🚀🔥✨ end",
                        None,
                    )],
                    base_style.clone(),
                    vec![16.0, 52.0, 110.0, 180.0, 400.0],
                ),
                (
                    "wide cjk followed by narrow ascii i run",
                    vec![insert(
                        "全宽中文段落首行折行测试内容然后紧跟窄字符序列 iiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiii end",
                        None,
                    )],
                    base_style.clone(),
                    vec![48.0, 96.0, 150.0, 220.0, 500.0],
                ),
                (
                    "narrow ascii i run followed by wide cjk",
                    vec![insert(
                        "iiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiii 全宽中文段落续行测试内容包含标点符号，以及更多中文字符与English混排。",
                        None,
                    )],
                    base_style.clone(),
                    vec![48.0, 96.0, 150.0, 220.0, 500.0],
                ),
            ];

            for (name, ops, style, widths) in cases {
                let para = RichParagraph::from_delta(ops).unwrap();
                for max_width in widths {
                    let actual = para.layout(&ts, &style, max_width);
                    let label = format!("{name} @ width={max_width}");
                    for line in actual.lines() {
                        assert!(
                            line.cells.get().is_none(),
                            "{label}: cells must stay lazy before interaction"
                        );
                    }
                    let (expected, _) = legacy_layout_counted(&para, &ts, &style, max_width);
                    assert_layouts_bit_identical(&label, &para, &actual, &expected);
                    for (idx, line) in actual.lines().iter().enumerate() {
                        assert!(
                            line.cells.get().is_some(),
                            "{label}: cells must be populated after interaction"
                        );
                        let actual_cells = line.cells(&actual.index, actual.line_fragments(idx));
                        let expected_cells = expected.lines()[idx]
                            .cells(&expected.index, expected.line_fragments(idx));
                        assert_eq!(actual_cells.len(), expected_cells.len(), "{label}: cell len");
                        for (a, e) in actual_cells.iter().zip(expected_cells) {
                            assert_eq!(a.source, e.source, "{label}: cell source");
                            assert_eq!(a.leading, e.leading, "{label}: cell leading");
                            assert_eq!(a.trailing, e.trailing, "{label}: cell trailing");
                        }
                    }
                }
            }

            // Ultra-narrow-to-wide Arabic ligature sweep (60 widths: 5..=300px) matches the
            // exact pre-optimization character-level `fit_line` baseline bit-for-bit, confirming
            // the non-monotonic guard never engages break-sequence bisection on Arabic/RTL.
            let arabic_para = RichParagraph::from_delta(vec![insert(
                "مرحبا بالعالم هذا نص عربي طويل جدا لا كلام للاختبار مع اللام ألف لا ولا",
                None,
            )])
            .unwrap();
            let baseline_char_layout = |para: &RichParagraph, max_width: f32| {
                let line_height = px(base_style.line_height.max(1.));
                let mut font = ui::font(base_style.font_family.clone());
                font.weight = base_style.base_weight;
                let id = ts.resolve_font(&font);
                let ascent = ts.ascent(id, px(base_style.font_size));
                let descent = ts.descent(id, px(base_style.font_size)).abs();
                let layout = ParagraphLayout {
                    shaper: ParagraphShaper::new(para.view(), &base_style, &ts),
                    limit: px(max_width.max(0.)),
                    line_height,
                    baseline: ((line_height + ascent - descent) / 2.).round(),
                };
                let mut ws = WrapState::default();
                let (mut lines, mut decorations) = (LineAccum::Empty, Vec::new());
                let (mut width, mut top, mut start) = (Pixels::ZERO, Pixels::ZERO, 0usize);
                let end = para.index.grapheme_count();
                while start < end {
                    let min_f = base_style.font_size.min(base_style.code_font_size).clamp(1.0, 12.0);
                    let cap = ((f32::from(layout.limit) / (min_f * 0.20)).ceil() as usize).clamp(24, 256);
                    let probe_end = start.saturating_add(cap).min(end);
                    let raw = LineSearch(&layout, start, None);
                    let (fitted, fitted_frags) = if end <= start + 1 {
                        (end, Some(layout.shaper.fragments(start, end).collect()))
                    } else {
                        match layout.probe(start, probe_end) {
                            ProbeResult::Fits(frags) if probe_end == end => (end, Some(frags)),
                            ProbeResult::Fits(frags) => {
                                let (mut lo, mut lf, mut step) =
                                    (probe_end, Some(frags), (probe_end - start).max(1));
                                while lo < end {
                                    let hi = lo.saturating_add(step).min(end);
                                    if let Some(nf) = raw.try_fit(hi) {
                                        (lo, lf, step) = (hi, Some(nf), step.saturating_mul(2));
                                    } else {
                                        (lo, lf) = raw.bisect(lo..hi, lf, false);
                                        break;
                                    }
                                }
                                (lo, lf)
                            }
                            ProbeResult::Overflow(pw, of) => {
                                let guess = layout.guess_fit_end(start, probe_end, pw, &of);
                                raw.fit_from((start + 1)..probe_end, guess)
                                    .unwrap_or((start + 1, None))
                            }
                        }
                    };
                    let (next, frags) =
                        layout.snap(start, end, (fitted, fitted_frags), &mut ws);
                    let frags =
                        frags.unwrap_or_else(|| layout.shaper.fragments(start, next).collect());
                    let line_right = layout.push_line_from_fragments(
                        start,
                        next,
                        top,
                        frags,
                        false,
                        1,
                        &mut lines,
                        &mut decorations,
                    );
                    width = width.max(line_right);
                    top += line_height;
                    start = next;
                }
                LaidOutRichParagraph {
                    lines: lines.finish(),
                    decorations: decorations.into_boxed_slice(),
                    index: ParagraphIndex::Shared(Arc::clone(&para.index)),
                    style: ParagraphPaintStyle::from_style(&base_style),
                    size: size(width, top),
                    line_height,
                    wrap_key: None,
                }
            };
            for i in 1..=60 {
                let w = (i * 5) as f32;
                let actual = arabic_para.layout(&ts, &base_style, w);
                let expected = baseline_char_layout(&arabic_para, w);
                assert_layouts_bit_identical(
                    &format!("arabic ligatures baseline char fit @ width={w}"),
                    &arabic_para,
                    &actual,
                    &expected,
                );
            }
        });
    }

    #[test]
    fn single_line_and_multiline_wrap_reduce_shaping_and_platform_layout_calls() {
        let platform = HeadlessPlatform::new(400, 120, 1.);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|_| {
            let style = RichParagraphStyle::default();
            let make_ts = || {
                let platform_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let counting = std::sync::Arc::new(CountingTextSystem {
                    inner: platform.text_system(),
                    layout_calls: platform_calls.clone(),
                    layout_bytes: Default::default(),
                    width: None,
                });
                let ts = WindowTextSystem::new(std::sync::Arc::new(ui::TextSystem::new(counting)));
                (ts, platform_calls)
            };

            // 1. Single-line plain paragraph: 2 -> 1 shape_line calls (-50%).
            let single = RichParagraph::from_delta(vec![insert(
                "A normal single-line paragraph inside a page column.",
                None,
            )])
            .unwrap();
            let (ts_new, _) = make_ts();
            let (new_layout, new_shapes) = single.layout_counted(&ts_new, &style, 752.0, None);
            let (ts_old, _) = make_ts();
            let (old_layout, old_shapes) = legacy_layout_counted(&single, &ts_old, &style, 752.0);
            assert_eq!(new_layout.lines().len(), 1);
            assert_eq!(new_shapes, 1);
            assert_eq!(old_shapes, 2);
            assert_layouts_bit_identical("single line", &single, &new_layout, &old_layout);

            // 2. Multi-line paragraphs: verify both shape_line calls and platform layout_line calls drop sharply.
            let multiline_cases: [(&str, String, f32, f32); 3] = [
                (
                    "ascii prose",
                    "The quick brown fox jumps over the lazy dog while laying out rich text blocks. "
                        .repeat(10),
                    280.0,
                    4.5,
                ),
                (
                    "cjk prose",
                    "这是一段用于验证富文本多行折行塑形次数收敛的中文长段落内容，涵盖常见汉字与标点。"
                        .repeat(8),
                    240.0,
                    4.5,
                ),
                (
                    "long spaceless url",
                    format!("https://example.org/{}", "abcdefghij0123456789".repeat(20)),
                    180.0,
                    4.0,
                ),
            ];
            for (name, text, max_width, max_shapes_per_line) in multiline_cases {
                let para = RichParagraph::from_delta(vec![insert(&text, None)]).unwrap();
                let (ts_new, plat_new) = make_ts();
                let (new_layout, new_shapes) = para.layout_counted(&ts_new, &style, max_width, None);
                let new_plat = plat_new.load(std::sync::atomic::Ordering::Relaxed);

                let (ts_old, plat_old) = make_ts();
                let (old_layout, old_shapes) =
                    legacy_layout_counted(&para, &ts_old, &style, max_width);
                let old_plat = plat_old.load(std::sync::atomic::Ordering::Relaxed);

                assert_layouts_bit_identical(name, &para, &new_layout, &old_layout);
                let lines = new_layout.lines().len();
                assert!(lines >= 4, "{name}: expected multiline, got {lines} lines");
                let avg_new = new_shapes as f32 / lines as f32;
                let avg_old = old_shapes as f32 / lines as f32;
                assert!(
                    avg_new <= max_shapes_per_line,
                    "{name}: new avg shapes/line {avg_new:.2} exceeded {max_shapes_per_line} (old {avg_old:.2})"
                );
                assert!(
                    new_shapes * 2 < old_shapes,
                    "{name}: expected >50% shape reduction: new={new_shapes}, old={old_shapes}"
                );
                assert!(
                    new_plat * 2 < old_plat,
                    "{name}: expected >50% platform layout_line reduction: new={new_plat}, old={old_plat}"
                );
            }
        });
    }

    #[test]
    fn paragraph_edits_preserve_layout_bits_and_reduce_cold_shaping() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let platform = HeadlessPlatform::new(640, 160, 1.);
        let calls = Arc::new(AtomicUsize::new(0));
        let platform = HeadlessPlatform::new_with_text_system(
            640,
            160,
            1.,
            Arc::new(CountingTextSystem {
                inner: platform.text_system(),
                layout_calls: calls.clone(),
                layout_bytes: Default::default(),
                width: None,
            }),
        );
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let style = RichParagraphStyle::default();
        let cases = [
            (
                "M1-type",
                "Pure Rust mobile shell with logical RTL geometry, 4-tier breadcrumb collapse, and deterministic frame replay.",
                109,
                342.0,
            ),
            (
                "D1-small",
                "Side-by-side Page and Edgeless panes share the same live CRDT PageDocSession and WorkspaceDirectory without duplicating state.",
                126,
                560.0,
            ),
        ];
        for (name, initial, len, width) in cases {
            assert_eq!(initial.len(), len);
            for at_end in [false, true] {
                let [fresh, editing] = app.update(|cx| {
                    std::array::from_fn(|_| {
                        cx.open_window(ui::WindowOptions::default(), |_, cx| {
                            cx.new(|_| ui::EmptyView)
                        })
                        .unwrap()
                    })
                });
                let mut text = initial.to_owned();
                let mut offset = if at_end { text.len() } else { 0 };
                let mut cold_fresh = Vec::new();
                let mut cold_editing = Vec::new();
                let mut prev = None;
                for key in 0..=36 {
                    if key > 0 {
                        text.insert(offset, if key % 2 == 1 { 'x' } else { 'y' });
                    }
                    let paragraph = RichParagraph::from_delta(vec![insert(&text, None)]).unwrap();
                    let (reference, actual) = app.update(|cx| {
                        let mut count =
                            |handle: ui::WindowHandle<ui::EmptyView>,
                             history,
                             cold: &mut Vec<_>| {
                                let before = calls.load(Ordering::Relaxed);
                                let output = handle
                                    .update(cx, |_, window, _| {
                                        let (output, _) = paragraph.layout_counted(
                                            window.text_system(),
                                            &style,
                                            width,
                                            history,
                                        );
                                        window.refresh();
                                        output
                                    })
                                    .unwrap();
                                if key > 0 {
                                    cold.push(calls.load(Ordering::Relaxed) - before);
                                }
                                output
                            };
                        let reference = count(fresh, None, &mut cold_fresh);
                        let history = Some((
                            1,
                            text.as_str(),
                            prev.as_ref().map(|layout| (layout, offset..offset)),
                        ));
                        (reference, count(editing, history, &mut cold_editing))
                    });
                    assert!(reference.lines().len() > 1, "{name}");
                    assert_layouts_bit_identical(
                        &format!("{name}, end={at_end}, key {key}"),
                        &paragraph,
                        &actual,
                        &reference,
                    );
                    prev = Some(actual);
                    if key > 0 {
                        offset += 1;
                    }
                    for window in platform.windows() {
                        window.request_frame();
                    }
                }
                let fresh_total: usize = cold_fresh.iter().sum();
                let editing_total: usize = cold_editing.iter().sum();
                let same_cold_shapes = cold_editing == cold_fresh;
                cold_editing.sort_unstable();
                let median = cold_editing[cold_editing.len() / 2];
                eprintln!(
                    "{name}, end={at_end}: {fresh_total} to {editing_total} cold shapes, median {median}"
                );
                assert!(
                    median <= 2
                        && if at_end {
                            same_cold_shapes
                        } else {
                            editing_total * 5 <= fresh_total * 4
                        },
                    "{name}, end={at_end}: {fresh_total} to {editing_total} cold shapes, median {median}"
                );
            }
        }
    }

    #[test]
    fn paragraph_edit_history_matches_cold_wrap_across_scripts_and_widths() {
        let platform = HeadlessPlatform::new(400, 120, 1.);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let check_edits = |ts: &WindowTextSystem, style: &RichParagraphStyle, widths: &[f32]| {
            for initial in [
                "aaaa bbbb c dddddddd ee ffffffff gg hh",
                "AV office  waffle  affine fitted flag WAVE",
                "X Supercalifragilisticexpialidocious office",
                "école café   café \u{00a0} Ångström coöperate",
                "编辑器换行 中文和 office混排\u{3000}保留 光标位置",
            ] {
                let paragraph = RichParagraph::from_delta(vec![insert(initial, None)]).unwrap();
                let positions = initial
                    .char_indices()
                    .map(|(i, _)| i)
                    .chain([initial.len()])
                    .collect::<Vec<_>>();
                for &width in widths {
                    let (old, _) =
                        paragraph.layout_counted(ts, style, width, Some((1, initial, None)));
                    for (index, &start) in positions.iter().enumerate() {
                        for (range, inserted) in [
                            (start..start, "x "),
                            (start..start, "ffi"),
                            (start..positions[(index + 3).min(positions.len() - 1)], ""),
                        ] {
                            let mut text = initial.to_owned();
                            text.replace_range(range.clone(), inserted);
                            let edited =
                                RichParagraph::from_delta(vec![insert(&text, None)]).unwrap();
                            let (actual, _) = edited.layout_counted(
                                ts,
                                style,
                                width,
                                Some((1, &text, Some((&old, range.clone())))),
                            );
                            let expected = edited.layout(ts, style, width);
                            assert_layouts_bit_identical(
                                &format!("{initial:?} {width}px {range:?} -> {inserted:?}"),
                                &edited,
                                &actual,
                                &expected,
                            );
                        }
                    }
                }
            }
        };
        let text_system = |width| {
            WindowTextSystem::new(Arc::new(ui::TextSystem::new(Arc::new(
                CountingTextSystem {
                    inner: platform.text_system(),
                    layout_calls: Default::default(),
                    layout_bytes: Default::default(),
                    width,
                },
            ))))
        };
        app.update(|_| {
            let default = RichParagraphStyle::default();
            let ts = text_system(None);
            for (family, size, spacing) in [
                (default.font_family.clone(), 14., 0.),
                (default.font_family.clone(), 19., 0.),
                (default.code_font_family.clone(), 13., 0.),
                ("Source Serif 4".into(), 18., 0.),
                (default.font_family.clone(), 14., -0.2),
                (default.font_family.clone(), 14., 0.3),
            ] {
                let style = RichParagraphStyle {
                    font_family: family,
                    font_size: size,
                    letter_spacing: spacing,
                    ..default.clone()
                };
                check_edits(&ts, &style, &[46., 68., 111.]);
            }
            let mono = text_system(Some(|text| text.chars().count() as f32));
            check_edits(&mono, &default, &[4., 8., 10., 13.]);
            let ligatures = text_system(Some(|text| {
                // A completed ligature adds less width than a separate glyph.
                text.chars().count() as f32 - 0.5 * text.matches("ffi").count() as f32
            }));
            check_edits(&ligatures, &default, &[4., 8., 10., 13.]);
        });
    }

    #[test]
    fn wrap_cascade_returns_to_the_old_suffix_with_fewer_probes() {
        let platform = HeadlessPlatform::new(400, 120, 1.);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|_| {
            let ts = WindowTextSystem::new(Arc::new(ui::TextSystem::new(Arc::new(
                CountingTextSystem {
                    inner: platform.text_system(),
                    layout_calls: Default::default(),
                    layout_bytes: Default::default(),
                    width: Some(|text| text.len() as f32),
                },
            ))));
            let style = RichParagraphStyle::default();
            let text = "aaaa bbbb c dddddddd ee ffffffff gg hh";
            let prior = RichParagraph::from_delta(vec![insert(text, None)]).unwrap();
            let (prior, _) = prior.layout_counted(&ts, &style, 10., Some((1, text, None)));
            assert_eq!(prior.lines()[0].source_utf16, 0..10);
            assert_eq!(prior.lines()[1].source_utf16, 10..12);

            let new_text = format!("x {text}");
            let edited = RichParagraph::from_delta(vec![insert(&new_text, None)]).unwrap();
            let (cold, cold_probes) = edited.layout_counted(&ts, &style, 10., None);
            let (actual, edit_probes) =
                edited.layout_counted(&ts, &style, 10., Some((1, &new_text, Some((&prior, 0..0)))));
            assert_eq!(actual.lines()[0].source_utf16, 0..7);
            assert_eq!(actual.lines()[1].source_utf16, 7..14);
            assert_layouts_bit_identical("absorbed cascade", &edited, &actual, &cold);
            assert!(
                edit_probes + 3 <= cold_probes,
                "expected at least three fewer shapes: {cold_probes} -> {edit_probes}"
            );
        });
    }

    #[test]
    fn bounded_wrap_history_matches_cold_layout_after_large_edits() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let platform = HeadlessPlatform::new(400, 120, 1.);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let bytes = Arc::new(AtomicUsize::new(0));
        let text_system = || {
            WindowTextSystem::new(Arc::new(ui::TextSystem::new(Arc::new(
                CountingTextSystem {
                    inner: platform.text_system(),
                    layout_calls: Default::default(),
                    layout_bytes: Arc::clone(&bytes),
                    width: Some(|text| text.len() as f32),
                },
            ))))
        };
        let style = RichParagraphStyle::default();
        app.update(|_| {
            for words in [200, 400] {
                let ts = text_system();
                let old_text = "aaaa ".repeat(words);
                let old = RichParagraph::from_delta(vec![insert(&old_text, None)]).unwrap();
                let (old, _) = old.layout_counted(&ts, &style, 10., Some((1, &old_text, None)));
                let text = "bbbb ".repeat(words) + &old_text;
                let edited = RichParagraph::from_delta(vec![insert(&text, None)]).unwrap();
                bytes.store(0, Ordering::Relaxed);
                let (actual, history_probes) =
                    edited.layout_counted(&ts, &style, 10., Some((1, &text, Some((&old, 0..0)))));
                let history_bytes = bytes.swap(0, Ordering::Relaxed);
                let (cold, cold_probes) = edited.layout_counted(&text_system(), &style, 10., None);
                assert_layouts_bit_identical("long paste", &edited, &actual, &cold);
                eprintln!(
                    "paste {words} words: {history_bytes} shaped bytes; {history_probes} history probes, {cold_probes} cold probes"
                );
                assert!(history_bytes <= 8 * text.len(), "paste {words}: {history_bytes} shaped bytes");
                assert!(history_probes < cold_probes, "paste {words}: suffix did not rejoin");
            }

            let ts = text_system();
            let old_text = "aaaa ".repeat(120);
            let old = RichParagraph::from_delta(vec![insert(&old_text, None)]).unwrap();
            let (old, _) = old.layout_counted(&ts, &style, 300., Some((1, &old_text, None)));
            let text = &old_text[100..];
            let edited = RichParagraph::from_delta(vec![insert(text, None)]).unwrap();
            let (actual, _) = edited.layout_counted(
                &ts, &style, 300., Some((1, text, Some((&old, 0..100)))),
            );
            let cold = edited.layout(&text_system(), &style, 300.);
            assert_eq!(actual.lines()[0].source_utf16, 0..300);
            assert_layouts_bit_identical("fit reaches the probe budget", &edited, &actual, &cold);
        });
    }

    #[test]
    fn block_flow_paragraph_edits_match_fresh_layout_and_glyphs() {
        use std::collections::{BTreeMap, BTreeSet, HashMap};

        use blocksuite_playground_doc::{
            read::BlockContent,
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        use crate::block_flow::{BlockFlow, FlowInput, FlowTextLayout, FormFactor};

        let platform = HeadlessPlatform::new(360, 240, 1.);
        let app = Application::with_platform(platform)
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let mut doc = PageDocSession::new("wrap", 1).unwrap();
        doc.add_block(
            "page",
            BlockSpec::Page {
                title: "Wrap".into(),
            },
            None,
            None,
            0,
        )
        .unwrap();
        doc.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            1,
        )
        .unwrap();
        doc.add_block(
            "text",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "A short line".into(),
            },
            Some("note"),
            None,
            2,
        )
        .unwrap();

        app.update(|cx| {
            let handle = cx.open_window(ui::WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView)).unwrap();
            handle.update(cx, |_, window, _| {
                let titles = BTreeMap::new();
                let images = HashMap::new();
                let mut flow = BlockFlow::new();
                let dirty = BTreeSet::from(["text".into()]);
                let long = " with several small words that wrap across the page and leave words on later rows.";
                let mut text = "A short line".to_owned();
                let mut previous = None;
                for (key, (range, insert, multiline)) in [
                    (0..0, "", false),
                    (12..12, long, true),
                    (0..0, "First ", true),
                    (58..65, "other small", true),
                    (usize::MAX..usize::MAX, " More words.", true),
                    (0..usize::MAX, "One line.", false),
                ].into_iter().enumerate() {
                    if key > 0 {
                        let range = range.start.min(text.len())..range.end.min(text.len());
                        doc.splice_editable_text("text", &[(range.clone(), insert)], key as u64 + 2).unwrap();
                        text.replace_range(range, insert);
                    }
                    let snapshot = doc.read_page_snapshot().unwrap();
                    let input = FlowInput {
                        typography: None,
                        snapshot: &snapshot,
                        width: 200.0,
                        theme: crate::theme::PlaygroundTheme::Light,
                        page_titles: &titles,
                        images: &images,
                        pdf_previews: None,
                        doc_directory: None,
                        equation_draft: None,
                        env_rev: 0,
                        direction: ui::Direction::Ltr,
                        locale: ui_i18n::Locale::En,
                        form_factor: FormFactor::Desktop,
                        default_code_line_numbers: None,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                    };
                    let actual = if let Some(mut old) = previous.take() {
                        if flow.relayout_in_place(&mut old, &input, window, &dirty, true, None).is_ok() { old }
                        else { flow.layout_changed(&input, window, Some(&dirty)) }
                    } else {
                        flow.layout(&input, window)
                    };
                    let expected = BlockFlow::new().layout(&input, window);
                    let extract = |layout: &crate::block_flow::FlowLayout| {
                        let FlowTextLayout::Rich(layout) =
                            &layout.block("text").unwrap().body.text.as_ref().unwrap().layout
                        else { panic!("expected a rich paragraph") };
                        layout.clone()
                    };
                    let shaped = extract(&actual);
                    assert_eq!(shaped.lines().len() > 1, multiline, "edit {key}");
                    if key == 1 { assert!(shaped.wrap_key.is_some()); }
                    let BlockContent::Paragraph { text: snapshot_text, .. } = &snapshot.block("text").unwrap().content
                    else { panic!("expected a paragraph block") };
                    assert_eq!(snapshot_text.plain, text);
                    let para = RichParagraph::from_delta(snapshot_text.delta.clone()).unwrap();
                    assert_layouts_bit_identical(&format!("block edit {key}"), &para, &shaped, &extract(&expected));
                    previous = Some(actual);
                }
            }).unwrap();
        });
    }

    #[test]
    fn accessibility_text_keeps_hard_breaks_and_joins_soft_wraps() {
        let platform = HeadlessPlatform::new(400, 120, 1.);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|_| {
            let text_system = platform.text_system();
            let ts = WindowTextSystem::new(std::sync::Arc::new(ui::TextSystem::new(text_system)));
            let style = RichParagraphStyle::default();
            for (text, max_width, expected) in [
                ("ab\ncd", 400.0, "ab\ncd"),
                ("ab\n\ncd", 400.0, "ab\n\ncd"),
                ("hello world again", 50.0, "hello world again"),
            ] {
                let para = RichParagraph::from_delta(vec![insert(text, None)]).unwrap();
                let laid = para.layout(&ts, &style, max_width);
                let mut out = String::new();
                laid.append_accessibility_text(&mut out);
                assert_eq!(out, expected, "{text:?}");
            }
        });
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn compact_layout_types_match_exact_64bit_sizes() {
        assert_eq!(std::mem::size_of::<TextBiIndex>(), 48);
        assert_eq!(std::mem::size_of::<ParagraphIndex>(), 48);
        assert_eq!(std::mem::size_of::<Fragment>(), 184);
        assert_eq!(std::mem::size_of::<LaidOutRichLine>(), 72);
        assert_eq!(std::mem::size_of::<(LaidOutRichLine, Fragment)>(), 256);
        assert_eq!(std::mem::size_of::<ParagraphLines>(), 16);
        assert_eq!(std::mem::size_of::<LaidOutRichParagraph>(), 136);
    }

    #[test]
    fn hard_breaks_split_lines_across_all_eight_sequences_and_scripts() {
        let platform = HeadlessPlatform::new(400, 120, 1.);
        let app = Application::with_platform(platform)
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let all_breaks = [
            "\n", "\r", "\r\n", "\u{000b}", "\u{000c}", "\u{0085}", "\u{2028}", "\u{2029}",
        ];
        app.update(|cx| {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            let style = RichParagraphStyle::default();
            for prefix in ["abcdefgh", "01234567中文", "中文测试"] {
                for br in all_breaks {
                    let text = format!("{prefix}{br}tail");
                    let para = RichParagraph::from_delta(vec![insert(&text, None)]).unwrap();
                    let laid = para.layout(&ts, &style, 800.0);
                    assert_eq!(laid.lines().len(), 2, "text={text:?}");
                    let prefix_utf16 = prefix.encode_utf16().count() as u64;
                    let br_utf16 = br.encode_utf16().count() as u64;
                    assert_eq!(laid.lines()[0].source_utf16, 0..prefix_utf16);
                    assert_eq!(
                        laid.lines()[1].source_utf16,
                        (prefix_utf16 + br_utf16)..(prefix_utf16 + br_utf16 + 4)
                    );
                }
            }
        });
    }

    #[test]
    fn compact_single_and_many_layouts_match_independent_geometry_invariants() {
        let platform = HeadlessPlatform::new(400, 160, 1.);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let reference = Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("doc-1".into())),
                ("title".into(), Any::String("Spec".into())),
            ]
            .into_iter()
            .collect(),
        ));

        app.update(|cx| {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            let style = RichParagraphStyle::default();

            let check_fragment_oracle =
                |layout: &LaidOutRichParagraph,
                 line_idx: usize,
                 expected_ranges: &[Range<usize>]| {
                    let line = &layout.lines()[line_idx];
                    let frags = layout.line_fragments(line_idx);
                    assert_eq!(frags.len(), expected_ranges.len());
                    for (frag, expected_range) in frags.iter().zip(expected_ranges) {
                        assert_eq!(frag.bytes(), *expected_range);
                        let raw = (frag.cell_left + frag.inset_start).min(frag.cell_right);
                        let expected_x = if line.x > Pixels::ZERO {
                            raw + line.x
                        } else {
                            raw
                        };
                        assert_eq!(frag.text_x(line.x), expected_x);
                    }
                };

            // 1. Plain single line uses the inline Single box and preserves shared text.
            let plain_text = "Short plain line";
            let plain = RichParagraph::from_delta(vec![insert(plain_text, None)])
                .unwrap()
                .layout(&ts, &style, 400.0);
            assert!(matches!(plain.lines, ParagraphLines::Single(_)));
            assert!(plain.wrap_key.is_none());
            assert_eq!(
                plain.shared_full_text(plain_text).as_deref(),
                Some(plain_text)
            );
            check_fragment_oracle(&plain, 0, &[0..plain_text.len()]);
            assert_eq!(
                plain.lines()[0]
                    .cells(&plain.index, plain.line_fragments(0))
                    .len(),
                plain_text.len()
            );

            // 2. Rich multi-span with inline code uses Many and matches exact byte ranges.
            let rich = RichParagraph::from_delta(vec![
                insert("Run ", None),
                insert("cargo", Some([("code".into(), Any::True)].into())),
                insert(" now", None),
            ])
            .unwrap()
            .layout(&ts, &style, 400.0);
            assert!(matches!(rich.lines, ParagraphLines::Many(_)));
            check_fragment_oracle(&rich, 0, &[0..4, 4..9, 9..13]);
            let code_pill = rich
                .inline_decorations()
                .iter()
                .find(|d| d.kind == DecorationKind::CodePill)
                .unwrap();
            let code_frag = &rich.line_fragments(0)[1];
            assert!(code_frag.text_x(rich.lines()[0].x) >= code_pill.bounds.origin.x);
            assert_eq!(
                rich.lines()[0]
                    .cells(&rich.index, rich.line_fragments(0))
                    .len(),
                13
            );

            // 3. Inline math chip keeps 1-byte source range and exact geometry.
            let math = RichParagraph::from_delta(vec![
                insert("E=", None),
                insert(
                    " ",
                    Some([("latex".into(), Any::String("mc^2".into()))].into()),
                ),
            ])
            .unwrap()
            .layout(&ts, &style, 400.0);
            assert!(matches!(math.lines, ParagraphLines::Many(_)));
            check_fragment_oracle(&math, 0, &[0..2, 2..3]);
            assert_eq!(
                math.lines()[0]
                    .cells(&math.index, math.line_fragments(0))
                    .len(),
                3
            );

            // 4. Wrapped 4+ line paragraph, non-first-line selection, width change, and shrink back to Single.
            let wrapped_text = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu";
            let wrapped_para = RichParagraph::from_delta(vec![insert(wrapped_text, None)]).unwrap();
            let (wrapped, _) =
                wrapped_para.layout_counted(&ts, &style, 110.0, Some((7, wrapped_text, None)));
            assert!(wrapped.lines().len() >= 4);
            assert!(matches!(wrapped.lines, ParagraphLines::Many(_)));
            assert!(wrapped.wrap_key.is_some());
            // Select strictly across lines 2 and 3 to verify global line indexing (first + rel).
            let l2 = &wrapped.lines()[2];
            let l3 = &wrapped.lines()[3];
            let sel_start = l2.source_utf16.start + 1;
            let sel_end = l3
                .source_utf16
                .end
                .saturating_sub(1)
                .max(l3.source_utf16.start + 1);
            let sel_rects = wrapped.selection_rects(sel_start, sel_end);
            assert_eq!(sel_rects.len(), 2);
            assert_eq!(sel_rects[0].origin.y, l2.top);
            assert_eq!(sel_rects[1].origin.y, l3.top);
            let c_start = wrapped.caret_rect(CaretPosition {
                utf16_offset: sel_start,
                affinity: WrapAffinity::Downstream,
            });
            let c_end = wrapped.caret_rect(CaretPosition {
                utf16_offset: sel_end,
                affinity: WrapAffinity::Upstream,
            });
            assert_eq!(sel_rects[0].origin.x, c_start.origin.x);
            assert_eq!(sel_rects[1].right(), c_end.origin.x);
            assert_eq!(wrapped.hit_test(c_start.origin).utf16_offset, sel_start);

            // Widening relayout collapses to Single. Editing to one line clears wrap_key.
            let widened = wrapped_para.layout(&ts, &style, 900.0);
            assert_eq!(widened.lines().len(), 1);
            assert!(matches!(widened.lines, ParagraphLines::Single(_)));
            let shrunk_text = "Short";
            let shrunk_para = RichParagraph::from_delta(vec![insert(shrunk_text, None)]).unwrap();
            let (shrunk, _) = shrunk_para.layout_counted(
                &ts,
                &style,
                110.0,
                Some((7, shrunk_text, Some((&wrapped, 0..wrapped_text.len())))),
            );
            assert_eq!(shrunk.lines().len(), 1);
            assert!(matches!(shrunk.lines, ParagraphLines::Single(_)));
            assert!(shrunk.wrap_key.is_none());

            // 5. Clipped inline code clamps text_x to cell_right.
            let clipped_code = RichParagraph::from_delta(vec![insert(
                "very_long_code_token",
                Some([("code".into(), Any::True)].into()),
            )])
            .unwrap()
            .layout(&ts, &style, 2.0);
            let clipped_line = &clipped_code.lines()[0];
            let clipped_frag = &clipped_code.line_fragments(0)[0];
            assert_eq!(clipped_frag.cell_right, px(2.0));
            assert_eq!(clipped_frag.text_x(clipped_line.x), px(2.0));

            // 6. Centered RTL shifts text_x, carets, and selection by line.x.
            let center_style = RichParagraphStyle {
                align: TextAlign::Center,
                ..style.clone()
            };
            let rtl_text = "مرحبا بالعالم";
            let rtl = RichParagraph::from_delta(vec![insert(rtl_text, None)])
                .unwrap()
                .layout(&ts, &center_style, 320.0);
            assert!(matches!(rtl.lines, ParagraphLines::Single(_)));
            assert!(rtl.lines()[0].x > Pixels::ZERO);
            check_fragment_oracle(&rtl, 0, &[0..rtl_text.len()]);
            assert_eq!(
                rtl.line_fragments(0)[0].text_x(rtl.lines()[0].x),
                rtl.lines()[0].x
            );
            let rtl_sel = rtl.selection_rects(0, rtl.index.utf16_len());
            assert_eq!(rtl_sel.len(), 1);
            assert_eq!(rtl_sel[0].origin.x, rtl.lines()[0].x);

            // 7. Reference chip and ZWJ emoji preserve exact byte ranges and cell counts.
            let chip_emoji = RichParagraph::from_delta(vec![
                insert("Hi ", None),
                insert(" ", Some([("reference".into(), reference)].into())),
                insert(" 👩‍🔬😀", None),
            ])
            .unwrap()
            .layout(&ts, &style, 400.0);
            let expected_tail_end = "Hi   👩‍🔬😀".len();
            check_fragment_oracle(&chip_emoji, 0, &[0..3, 3..4, 4..expected_tail_end]);
            let cells =
                chip_emoji.lines()[0].cells(&chip_emoji.index, chip_emoji.line_fragments(0));
            assert_eq!(cells.len(), 7);
            let emoji_end = chip_emoji.index.utf16_len();
            let emoji_caret = chip_emoji.caret_rect(CaretPosition {
                utf16_offset: emoji_end,
                affinity: WrapAffinity::Downstream,
            });
            assert_eq!(
                chip_emoji.hit_test(emoji_caret.origin).utf16_offset,
                emoji_end
            );
        });
    }

    #[test]
    fn laid_out_rich_paragraph_compact_sizes_and_single_line_layout() {
        assert!(
            std::mem::size_of::<ParagraphPaintStyle>() <= 32,
            "ParagraphPaintStyle grew to {} B",
            std::mem::size_of::<ParagraphPaintStyle>()
        );
        assert!(
            std::mem::size_of::<LaidOutRichLine>() <= 88,
            "LaidOutRichLine grew to {} B",
            std::mem::size_of::<LaidOutRichLine>()
        );
        // The layout keeps the index in the same allocation.
        assert!(
            std::mem::size_of::<LaidOutRichParagraph>() <= 136,
            "LaidOutRichParagraph grew to {} B",
            std::mem::size_of::<LaidOutRichParagraph>()
        );
        let platform = HeadlessPlatform::new(400, 120, 1.);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|_| {
            let ts = WindowTextSystem::new(std::sync::Arc::new(ui::TextSystem::new(
                platform.text_system(),
            )));
            let style = RichParagraphStyle::default();
            let single = RichParagraph::from_delta(vec![insert("Short single line", None)])
                .unwrap()
                .layout(&ts, &style, 400.0);
            assert_eq!(single.lines().len(), 1);
            assert!(matches!(single.lines, ParagraphLines::Single(_)));
            assert!(single.decorations.is_empty());
            assert_eq!(single.line_fragments(0).len(), 1);
            let wrapped = RichParagraph::from_delta(vec![insert(
                "One two three four five six seven eight nine ten",
                None,
            )])
            .unwrap()
            .layout(&ts, &style, 80.0);
            assert!(wrapped.lines().len() > 2);
            assert!(matches!(wrapped.lines, ParagraphLines::Many(_)));
            assert!(
                wrapped
                    .iter_lines_with_fragments()
                    .all(|(_, frags)| !frags.is_empty())
            );
        });
    }
}
