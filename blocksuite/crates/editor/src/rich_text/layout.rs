use std::ops::Range;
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
use super::{
    CaretPosition, InlineDecoration, ParagraphPaintStyle, PreparedRichParagraph, RichParagraph,
    RichParagraphStyle, RichSpan, TextBiIndex, WrapAffinity,
};

#[derive(Debug)]
pub(super) struct Fragment {
    pub(super) shaped: ShapedLine,
    pub(super) x: Pixels,
    pub(super) math: Option<(Arc<ui::RenderImage>, Size<Pixels>, Pixels)>,
    cell_left: Pixels,
    cell_right: Pixels,
    inset_start: Pixels,
    bytes: Range<usize>,
    is_chip: bool,
    base_rtl: Option<bool>,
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
    cells: OnceLock<Vec<GraphemeCell>>,
    pub(super) fragments: Box<[Fragment]>,
}

impl LaidOutRichLine {
    pub(super) fn cells(&self, index: &TextBiIndex) -> &[GraphemeCell] {
        self.cells.get_or_init(|| {
            let mut cells = Vec::new();
            for fragment in &self.fragments {
                append_fragment_cells(
                    index,
                    &fragment.shaped,
                    &fragment.bytes,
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
            cells
        })
    }

    fn x_for_offset(&self, index: &TextBiIndex, offset: u64) -> Pixels {
        let cells = self.cells(index);
        cells
            .get(cells.partition_point(|c| c.source.end <= offset))
            .map(|c| c.leading)
            .or_else(|| cells.last().map(|c| c.trailing))
            .unwrap_or(self.x)
    }

    fn nearest_offset(&self, index: &TextBiIndex, x: Pixels) -> u64 {
        let cells = self.cells(index);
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
pub struct LaidOutRichParagraph {
    pub(super) lines: Box<[LaidOutRichLine]>,
    pub(super) decorations: Box<[InlineDecoration]>,
    index: Arc<TextBiIndex>,
    pub(super) style: ParagraphPaintStyle,
    size: Size<Pixels>,
    line_height: Pixels,
    pub(crate) wrap_key: Option<(u64, u32, TextAlign)>,
}

#[derive(Default)]
struct WrapState {
    breaks: Option<Vec<usize>>,
    buf: Vec<usize>,
    prev_fitted: Option<usize>,
    stable_window: bool,
}

const MAX_PROBE_WINDOW: usize = 256;
type Frags<'a> = Vec<StyledFragment<'a>>;
type FitResult<'a> = (usize, Option<Frags<'a>>);

enum ProbeResult<'a> {
    Fits(Vec<StyledFragment<'a>>),
    Overflow(Pixels, StyledFragment<'a>),
}

struct LineSearch<'a, 'b>(&'b ParagraphLayout<'a>, usize, Option<&'b [usize]>);

impl<'a> LineSearch<'a, '_> {
    fn at(&self, i: usize) -> usize {
        self.2.map_or(i, |b| b[i])
    }

    fn try_fit(&self, i: usize) -> Option<Frags<'a>> {
        match self.0.probe(self.1, self.at(i)) {
            ProbeResult::Fits(f) => Some(f),
            ProbeResult::Overflow(..) => None,
        }
    }

    fn bisect(&self, r: Range<usize>, mut lf: Option<Frags<'a>>, exp: bool) -> FitResult<'a> {
        let (mut lo, mut hi) = (r.start, r.end);
        let mut step = usize::from(exp);
        while hi - lo > 1 {
            let m = if step == 0 {
                lo + (hi - lo) / 2
            } else {
                lo.saturating_add(step).min(hi - 1)
            };
            match self.try_fit(m) {
                Some(f) => (lo, lf, step) = (m, Some(f), step.saturating_mul(2)),
                None => (hi, step) = (m, 0),
            }
        }
        (self.at(lo), lf)
    }

    fn retreat(&self, r: Range<usize>) -> Result<FitResult<'a>, usize> {
        let (lo_min, mut hi, mut step) = (r.start, r.end, 1usize);
        let first = self.at(lo_min);
        let force_one = first == self.1 + 1;
        while hi - lo_min > usize::from(force_one) {
            let p = hi.saturating_sub(step).max(lo_min);
            if let Some(f) = self.try_fit(p) {
                return Ok(self.bisect(p..hi, Some(f), false));
            }
            (hi, step) = (p, step.saturating_mul(2));
        }
        force_one.then_some((first, None)).ok_or(first)
    }

    fn fit_from(&self, r: Range<usize>, idx: usize) -> Result<FitResult<'a>, usize> {
        let end = self.at(idx);
        match self.0.probe(self.1, end) {
            ProbeResult::Fits(f) => Ok(self.bisect(idx..r.end, Some(f), true)),
            ProbeResult::Overflow(gp, gf) if idx == r.start && end == self.1 + 1 => {
                let ok = gp == Pixels::ZERO
                    && gf.bytes.end == self.0.shaper.paragraph.index.grapheme_byte(self.1 + 1);
                Ok((self.1 + 1, ok.then(|| vec![gf])))
            }
            ProbeResult::Overflow(..) => self.retreat(r.start..idx),
        }
    }
}

struct ParagraphLayout<'a> {
    shaper: ParagraphShaper<'a>,
    limit: Pixels,
    line_height: Pixels,
    baseline: Pixels,
}

impl<'a> ParagraphLayout<'a> {
    fn probe(&self, start: usize, end: usize) -> ProbeResult<'a> {
        let mut acc = Pixels::ZERO;
        let mut frags = Vec::new();
        for frag in self.shaper.fragments(start, end) {
            let next_acc = acc + frag.width();
            if !(next_acc <= self.limit) {
                return ProbeResult::Overflow(acc, frag);
            }
            acc = next_acc;
            frags.push(frag);
        }
        ProbeResult::Fits(frags)
    }

    fn is_ltr_slice(&self, start: usize, hi: usize) -> bool {
        let p = self.shaper.paragraph;
        p.index.is_ascii() || {
            let sl = &p.source[p.index.grapheme_byte(start)..p.index.grapheme_byte(hi)];
            sl.is_ascii() || !sl.chars().any(is_complex_bidi)
        }
    }

    fn probe_window(&self, start: usize, end: usize, prev: Option<usize>) -> usize {
        let (s, p) = (self.shaper.style, self.shaper.paragraph);
        if s.letter_spacing < 0.0 {
            return MAX_PROBE_WINDOW;
        }
        let lim = f32::from(self.limit);
        let mf = s.font_size.min(s.code_font_size).clamp(1.0, 12.0);
        let cap = ((lim / (mf * 0.20)).ceil() as usize).clamp(24, MAX_PROBE_WINDOW);
        let ce = start.saturating_add(cap).min(end);
        if s.gfx_per_delta_rtl || end - start <= 8 || !self.is_ltr_slice(start, ce) {
            return cap;
        }
        if let Some(prev) = prev {
            return (prev + (prev >> 2) + 4).clamp(8, cap);
        }
        let code = p.spans.iter().any(|sp| sp.marks.code);
        let eff = s
            .font_size
            .min(if code { s.code_font_size } else { s.font_size })
            .max(1.0);
        if p.index.is_ascii() {
            return ((lim / (eff * 0.32)).ceil() as usize + 2).clamp(8, cap);
        }
        let sl = &p.source[p.index.grapheme_byte(start)..p.index.grapheme_byte(ce)];
        let n = sl
            .chars()
            .scan(0.0_f32, |acc, ch| {
                *acc += eff * if is_wide_cjk(ch) { 0.85 } else { 0.32 };
                (*acc <= lim).then_some(())
            })
            .count();
        (n + 3).clamp(8, cap)
    }

    fn guess_fit_end(
        &self,
        start: usize,
        probe_end: usize,
        prior_width: Pixels,
        frag: &StyledFragment<'_>,
    ) -> usize {
        let index = &self.shaper.paragraph.index;
        let (min_g, max_g) = (start + 1, probe_end - 1);
        let boundary = |byte| index.grapheme_at_or_before_byte_in(start..probe_end, byte);
        if frag.spans.first().is_some_and(|s| s.chip) {
            return boundary(frag.bytes.start).clamp(min_g, max_g);
        }
        let pure_ltr = self.shaper.style.letter_spacing == 0.0
            && frag.base_rtl != Some(true)
            && frag.shaped.runs.iter().all(|r| !r.is_rtl());
        if pure_ltr {
            let rem =
                (self.limit - prior_width - frag.inset_start - frag.inset_end).max(Pixels::ZERO);
            let byte_in_frag = frag
                .shaped
                .runs
                .iter()
                .flat_map(|r| &r.glyphs)
                .filter(|g| g.position.x <= rem)
                .map(|g| g.index)
                .max()
                .unwrap_or(0);
            return boundary(frag.bytes.start + byte_in_frag).clamp(min_g, max_g);
        }

        let frag_start = boundary(frag.bytes.start);
        let frag_end = index.grapheme_before_end_byte_in(start..probe_end, frag.bytes.end);
        let frag_w = f32::from(frag.width());
        let rem_w = f32::from((self.limit - prior_width).max(Pixels::ZERO));
        let guess = if frag_w > 0.0 && frag_end > frag_start {
            frag_start + (((frag_end - frag_start) as f32) * (rem_w / frag_w)).floor() as usize
        } else {
            let em = self.shaper.style.font_size.max(1.0) * 0.45;
            start + (f32::from(self.limit) / em).floor() as usize
        };
        guess.clamp(min_g, max_g)
    }

    fn snap(
        &self,
        s: usize,
        end: usize,
        (fit, f): FitResult<'a>,
        ws: &mut WrapState,
    ) -> FitResult<'a> {
        if fit < end {
            let p = self.shaper.paragraph;
            let all = ws.breaks.get_or_insert_with(|| p.break_opportunities());
            let i = all.partition_point(|&b| b <= p.index.grapheme_byte(fit));
            if let Some(&byte) = i.checked_sub(1).and_then(|j| all.get(j))
                && byte > p.index.grapheme_byte(s)
                && let Some(b) = p.index.exact_grapheme_at_byte(byte)
            {
                return (b, (b == fit).then_some(f).flatten());
            }
        }
        (fit, f)
    }

    fn monotonic_breaks<'b>(
        &self,
        s: usize,
        hi: usize,
        frag: &StyledFragment<'_>,
        ws: &'b mut WrapState,
    ) -> Option<&'b [usize]> {
        let (st, p) = (self.shaper.style, self.shaper.paragraph);
        if st.letter_spacing < 0.0
            || st.gfx_per_delta_rtl
            || !frag.is_monotonic_ltr_run()
            || !self.is_ltr_slice(s, hi)
        {
            return None;
        }
        let all = ws.breaks.get_or_insert_with(|| p.break_opportunities());
        let lo = all.partition_point(|&b| b <= p.index.grapheme_byte(s));
        let raw = &all[lo..all.partition_point(|&b| b < p.index.grapheme_byte(hi))];
        let raw = (!raw.is_empty()).then_some(raw)?;
        if p.index.is_ascii() {
            return Some(raw);
        }
        ws.buf.clear();
        for &b in raw {
            ws.buf.push(p.index.exact_grapheme_at_byte(b)?);
        }
        Some(ws.buf.as_slice())
    }

    /// Finds the wrapped line end in `[start + 1, end]` and returns its shaped fragments when
    /// already computed to avoid reshaping the line.
    fn fit_wrapped_line(&self, start: usize, end: usize, ws: &mut WrapState) -> FitResult<'a> {
        if end <= start + 1 {
            return (end, Some(self.shaper.fragments(start, end).collect()));
        }
        let pe = start
            .saturating_add(self.probe_window(start, end, ws.prev_fitted))
            .min(end);
        let raw = LineSearch(self, start, None);
        let (span, res) = match self.probe(start, pe) {
            ProbeResult::Fits(frags) if pe == end => return (end, Some(frags)),
            ProbeResult::Fits(frags) => {
                let (mut lo, mut lf, mut step) = (pe, Some(frags), (pe - start).max(1));
                loop {
                    if lo >= end {
                        return (lo, lf);
                    }
                    let hi = lo.saturating_add(step).min(end);
                    let of = match self.probe(start, hi) {
                        ProbeResult::Fits(nf) => {
                            (lo, lf, step) = (hi, Some(nf), step.saturating_mul(2));
                            continue;
                        }
                        ProbeResult::Overflow(_, of) => of,
                    };
                    break if let Some(c) = self.monotonic_breaks(start, hi, &of, ws) {
                        let bs = LineSearch(self, start, Some(c));
                        let r = match c.partition_point(|&g| g <= lo).checked_sub(1) {
                            Some(i) => {
                                bs.bisect(i..c.len(), (c[i] == lo).then_some(lf).flatten(), false)
                            }
                            None => bs
                                .fit_from(0..c.len(), 0)
                                .unwrap_or_else(|b0| raw.bisect(lo..b0, lf, false)),
                        };
                        (r.0.max(lo) - start, r)
                    } else {
                        let r = raw.bisect(lo..hi, lf, false);
                        (r.0 - start, self.snap(start, end, r, ws))
                    };
                }
            }
            ProbeResult::Overflow(pw, of) => {
                let g = self.guess_fit_end(start, pe, pw, &of);
                if let Some(c) = self.monotonic_breaks(start, pe, &of, ws) {
                    let bs = LineSearch(self, start, Some(c));
                    let r = match c.partition_point(|&b| b <= g).checked_sub(1) {
                        None => match raw
                            .fit_from((start + 1)..(c[0] + 1), g)
                            .unwrap_or((start + 1, None))
                        {
                            (fit, f) if fit == c[0] => bs.bisect(0..c.len(), f, true),
                            r => r,
                        },
                        Some(idx) => bs.fit_from(0..c.len(), idx).unwrap_or_else(|b0| {
                            raw.retreat((start + 1)..b0).unwrap_or((start + 1, None))
                        }),
                    };
                    ((r.0 - start).max(g - start), r)
                } else {
                    let r = raw
                        .fit_from((start + 1)..pe, g)
                        .unwrap_or((start + 1, None));
                    (r.0 - start, self.snap(start, end, r, ws))
                }
            }
        };
        if !ws.stable_window && self.shaper.paragraph.display.is_none() {
            ws.prev_fitted = Some(span);
        }
        res
    }

    fn line_from_fragments(
        &self,
        start: usize,
        end: usize,
        top: Pixels,
        styled_fragments: Vec<StyledFragment<'a>>,
        decorations: &mut Vec<InlineDecoration>,
    ) -> LaidOutRichLine {
        let (index, style) = (&self.shaper.paragraph.index, self.shaper.style);
        let baseline_y = top + self.baseline;
        let first_decoration = decorations.len();
        let mut x = Pixels::ZERO;
        let mut fragments = Vec::with_capacity(styled_fragments.len());
        for fragment in styled_fragments {
            let right = (x + fragment.width()).min(self.limit);
            let text_x = (x + fragment.inset_start).min(right);
            if fragment.spans.iter().any(RichSpan::has_visual_decoration) {
                let fragment_cells = fragment.cells(index, x, right);
                fragment.push_decorations(
                    index,
                    style,
                    &fragment_cells,
                    text_x..right,
                    (top, baseline_y, self.line_height),
                    decorations,
                );
            }
            fragments.push(Fragment {
                x: text_x,
                shaped: fragment.shaped,
                math: fragment.math,
                cell_left: x,
                cell_right: right,
                inset_start: fragment.inset_start,
                bytes: fragment.bytes,
                is_chip: fragment.spans.first().is_some_and(|s| s.chip),
                base_rtl: fragment.base_rtl,
            });
            x = right;
        }
        // The line was laid out from the left edge; move it to its aligned position. An
        // empty line keeps its caret there too.
        let free = (self.limit - x).max(Pixels::ZERO);
        let offset = match style.align {
            TextAlign::Left => Pixels::ZERO,
            TextAlign::Center => (free * 0.5).floor(),
            TextAlign::Right => free.floor(),
        };
        if offset > Pixels::ZERO {
            for fragment in &mut fragments {
                fragment.x += offset;
            }
            for decoration in &mut decorations[first_decoration..] {
                decoration.bounds.origin.x += offset;
            }
        }
        LaidOutRichLine {
            source_utf16: index.grapheme_utf16(start)..index.grapheme_utf16(end),
            x: offset,
            width: x,
            baseline_y,
            top,
            cells: OnceLock::new(),
            fragments: fragments.into_boxed_slice(),
        }
    }
}

type WrapEdit<'a> = (&'a LaidOutRichParagraph, Range<usize>);
type WrapHistory<'a> = (u64, &'a str, Option<WrapEdit<'a>>);

impl PreparedRichParagraph {
    pub(crate) fn layout_after_edit(
        &self,
        ts: &WindowTextSystem,
        style: &RichParagraphStyle,
        width: f32,
        history: WrapHistory<'_>,
    ) -> LaidOutRichParagraph {
        self.0.layout_counted(ts, style, width, Some(history)).0
    }
}

impl RichParagraph {
    /// Byte offsets into `source` where a line may end. A reference breaks like an inline
    /// object (UAX #14 class CB) rather than like the space that stands for it in the
    /// document, so the words before it stay on their line when only the reference wraps.
    fn break_opportunities(&self) -> Vec<usize> {
        if self.display.is_none() {
            return linebreaks(&self.source).map(|(byte, _)| byte).collect();
        }
        const OBJECT: char = '\u{fffc}';
        let mut text = String::with_capacity(self.source.len());
        let mut references = Vec::new();
        for span in &self.spans {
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
        let eligible = |plain| {
            self.index.is_ascii()
                && self.source == plain
                && self.source.bytes().all(|b| (b' '..=b'~').contains(&b))
                && style.letter_spacing == 0.0
                && !style.gfx_per_delta_rtl
                && matches!(self.spans.as_slice(), [span] if !span.chip && span.marks == Default::default())
        };
        let key = |environment| (environment, max_width.to_bits(), style.align);
        let mut prior =
            history.as_ref().and_then(|(env, plain, edit)| {
                let (old, edit) = edit.as_ref()?;
                let len = old.lines.last()?.source_utf16.end as usize;
                (old.wrap_key == Some(key(*env)) && edit.start < len && eligible(*plain))
                    .then_some((old.lines.iter().peekable(), edit, len))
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
            shaper: ParagraphShaper::new(self, style, ts),
            limit: px(max_width.max(0.)),
            line_height,
            baseline,
        };
        let prior_valid = prior.is_some();
        let mut ws = WrapState {
            stable_window: prior_valid,
            ..WrapState::default()
        };
        let (mut lines, mut decorations) = (
            Vec::with_capacity(prior.as_ref().map_or(1, |(old, _, _)| old.len().max(1))),
            Vec::new(),
        );
        let (mut width, mut top, mut start) = (Pixels::ZERO, Pixels::ZERO, 0usize);
        let mut layout_hard_segment = |end: usize| {
            let mut push = |a, b, frags| {
                let line = layout.line_from_fragments(a, b, top, frags, &mut decorations);
                width = width.max(line.x + line.width);
                lines.push(line);
                top += line_height;
            };
            if start == end {
                push(start, end, Vec::new());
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
                    if next != end && !f.iter().all(StyledFragment::is_monotonic_ltr_run) {
                        return None;
                    }
                    let hi = breaks.partition_point(|&b| b <= limit);
                    let result = search.bisect(i + 1..hi, Some(f), true);
                    // A fit at the budget edge does not prove overflow.
                    (result.0 == end || result.0 < breaks[hi - 1]).then_some(result)
                });
                let (next, fitted) =
                    fitted_hint.unwrap_or_else(|| layout.fit_wrapped_line(start, end, &mut ws));
                let frags =
                    fitted.unwrap_or_else(|| layout.shaper.fragments(start, next).collect());
                push(start, next, frags);
                start = next;
            }
            start = end + 1;
        };
        let ascii_br = |b| matches!(b, b'\n' | b'\r' | 0x0b | 0x0c);
        let bytes = self.source.as_bytes();
        let maybe_hard_break = |b| ascii_br(b) || b == 0xc2 || b == 0xe2;
        if self.index.is_ascii() {
            for (i, _) in bytes.iter().enumerate().filter(|&(_, &b)| ascii_br(b)) {
                layout_hard_segment(i);
            }
        } else if bytes.iter().copied().any(maybe_hard_break) {
            for i in 0..self.index.grapheme_count() {
                let r = self.index.grapheme_byte(i)..self.index.grapheme_byte(i + 1);
                match &self.source[r] {
                    "\n" | "\r" | "\r\n" | "\u{000b}" | "\u{000c}" | "\u{0085}" | "\u{2028}"
                    | "\u{2029}" => layout_hard_segment(i),
                    _ => {}
                }
            }
        }
        layout_hard_segment(self.index.grapheme_count());
        let wrap_key = history
            .filter(|(_, plain, _)| lines.len() > 1 && (prior_valid || eligible(*plain)))
            .map(|(env, _, _)| key(env));
        let laid = LaidOutRichParagraph {
            lines: lines.into_boxed_slice(),
            decorations: decorations.into_boxed_slice(),
            index: Arc::clone(&self.index),
            style: ParagraphPaintStyle::from_style(style),
            size: size(width, top),
            line_height,
            wrap_key,
        };
        (laid, layout.shaper.shape_calls())
    }
}

impl LaidOutRichParagraph {
    pub fn size(&self) -> Size<Pixels> {
        self.size
    }
    pub fn lines(&self) -> &[LaidOutRichLine] {
        &self.lines
    }
    pub fn inline_decorations(&self) -> &[InlineDecoration] {
        &self.decorations
    }
    pub fn line_height(&self) -> Pixels {
        self.line_height
    }

    /// Append the shaped text, including the displayed labels of inline references.
    pub(crate) fn append_accessibility_text(&self, text: &mut String) {
        let mut prev_end = None;
        for line in &self.lines {
            if prev_end.is_some_and(|end| line.source_utf16.start > end) {
                text.push('\n');
            }
            for fragment in &line.fragments {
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
        let offset = position.utf16_offset;
        let i = match position.affinity {
            WrapAffinity::Upstream => self.lines.partition_point(|l| l.source_utf16.end < offset),
            WrapAffinity::Downstream => self
                .lines
                .partition_point(|l| l.source_utf16.start <= offset)
                .saturating_sub(1),
        };
        let i = i.min(self.lines.len().saturating_sub(1));
        (i, self.lines[i].x_for_offset(&self.index, offset))
    }

    pub fn caret_rect(&self, position: CaretPosition) -> Bounds<Pixels> {
        let (line, x) = self.caret_line_and_x(position);
        Bounds::new(
            point(x, self.lines[line].top),
            size(px(1.), self.line_height),
        )
    }

    pub fn hit_test(&self, local_point: Point<Pixels>) -> CaretPosition {
        let i = self
            .lines
            .partition_point(|l| l.top + self.line_height <= local_point.y)
            .min(self.lines.len().saturating_sub(1));
        let line = &self.lines[i];
        let offset = line.nearest_offset(&self.index, local_point.x);
        let at_wrap_end = offset == line.source_utf16.end
            && self
                .lines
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
        let first = self.lines.partition_point(|l| l.source_utf16.end <= start);
        self.lines[first..]
            .iter()
            .take_while(|line| line.source_utf16.start < end)
            .flat_map(|line| {
                visual_ranges(line.cells(&self.index), start..end)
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
                let line = &layout.lines[0];
                let title = &line.fragments[1];
                let following = &line.fragments[2];
                let title_end = title.x + title.shaped.width();
                let decorations = layout.inline_decorations();
                let chip = decorations
                    .iter()
                    .find(|d| matches!(d.kind, DecorationKind::ReferenceChip(_)))
                    .unwrap();
                let stroke = decorations
                    .iter()
                    .find(|d| d.kind == DecorationKind::ReferenceDivider)
                    .unwrap();
                assert_eq!(stroke.bounds.origin.x, title.x);
                assert!((stroke.bounds.right() - title_end).abs() <= px(0.001));
                assert_eq!(chip.bounds.right(), following.x);
                assert!((following.x - title_end - px(gap)).abs() <= px(0.001));
                let caret = layout.caret_rect(CaretPosition {
                    utf16_offset: 5,
                    affinity: WrapAffinity::Downstream,
                });
                assert_eq!(caret.origin.x, following.x);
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
            serde_json::from_str(include_str!("../../../oracle/style-oracle.json")).unwrap();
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
                    layout.lines()[0].cells(&layout.index)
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
            shaper: ParagraphShaper::new(paragraph, style, ts),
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
        assert_eq!(paragraph.break_opportunities(), breaks);
        let mut lines = Vec::new();
        let mut decorations = Vec::new();
        let mut width = Pixels::ZERO;
        let mut top = Pixels::ZERO;
        let mut start = 0;
        let mut append = |a, b| {
            let frags = layout.shaper.fragments(a, b).collect();
            let line = layout.line_from_fragments(a, b, top, frags, &mut decorations);
            width = width.max(line.x + line.width);
            lines.push(line);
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
                lines: lines.into_boxed_slice(),
                decorations: decorations.into_boxed_slice(),
                index: Arc::clone(&paragraph.index),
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
            assert_eq!(
                a.fragments.len(),
                e.fragments.len(),
                "{label}: line {idx} fragment count"
            );
            for (fi, (af, ef)) in a.fragments.iter().zip(&e.fragments).enumerate() {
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
                assert_eq!(af.bytes, ef.bytes, "{label}: line {idx} frag {fi} bytes");
                assert_eq!(af.is_chip, ef.is_chip, "{label}: line {idx} frag {fi} chip");
                assert_eq!(
                    af.base_rtl, ef.base_rtl,
                    "{label}: line {idx} frag {fi} base_rtl"
                );
                assert_eq!(
                    f32::from(af.x).to_bits(),
                    f32::from(ef.x).to_bits(),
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
                    for line in actual.lines() {
                        assert!(
                            line.cells.get().is_some(),
                            "{label}: cells must be populated after interaction"
                        );
                        let actual_cells = line.cells(&actual.index);
                        let expected_cells = expected.lines()[actual
                            .lines()
                            .iter()
                            .position(|l| std::ptr::eq(l, line))
                            .unwrap()]
                        .cells(&expected.index);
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
                    shaper: ParagraphShaper::new(para, &base_style, &ts),
                    limit: px(max_width.max(0.)),
                    line_height,
                    baseline: ((line_height + ascent - descent) / 2.).round(),
                };
                let mut ws = WrapState::default();
                let (mut lines, mut decorations) = (Vec::new(), Vec::new());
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
                    let line = layout.line_from_fragments(start, next, top, frags, &mut decorations);
                    width = width.max(line.x + line.width);
                    lines.push(line);
                    top += line_height;
                    start = next;
                }
                LaidOutRichParagraph {
                    lines: lines.into_boxed_slice(),
                    decorations: decorations.into_boxed_slice(),
                    index: Arc::clone(&para.index),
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
            assert_eq!(prior.lines[0].source_utf16, 0..10);
            assert_eq!(prior.lines[1].source_utf16, 10..12);

            let new_text = format!("x {text}");
            let edited = RichParagraph::from_delta(vec![insert(&new_text, None)]).unwrap();
            let (cold, cold_probes) = edited.layout_counted(&ts, &style, 10., None);
            let (actual, edit_probes) =
                edited.layout_counted(&ts, &style, 10., Some((1, &new_text, Some((&prior, 0..0)))));
            assert_eq!(actual.lines[0].source_utf16, 0..7);
            assert_eq!(actual.lines[1].source_utf16, 7..14);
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
            assert_eq!(actual.lines[0].source_utf16, 0..300);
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
        assert!(
            std::mem::size_of::<LaidOutRichParagraph>() <= 120,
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
            assert_eq!(single.lines.len(), 1);
            assert!(single.decorations.is_empty());
            assert_eq!(single.lines[0].fragments.len(), 1);
            let wrapped = RichParagraph::from_delta(vec![insert(
                "One two three four five six seven eight nine ten",
                None,
            )])
            .unwrap()
            .layout(&ts, &style, 80.0);
            assert!(wrapped.lines.len() > 2);
            assert!(wrapped.lines.iter().all(|l| !l.fragments.is_empty()));
        });
    }
}
