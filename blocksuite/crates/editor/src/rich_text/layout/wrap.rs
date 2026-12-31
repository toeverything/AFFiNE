use std::ops::Range;
use std::sync::OnceLock;

use ui::{Pixels, TextAlign};

use super::{
    Fragment, InlineDecoration, LaidOutRichLine, LineAccum, ParagraphShaper, ParagraphView,
    RichParagraphStyle, RichSpan, StyledFragment, is_complex_bidi, is_wide_cjk,
};

#[derive(Default)]
pub(super) struct WrapState {
    pub(super) breaks: Option<Vec<usize>>,
    pub(super) buf: Vec<usize>,
    pub(super) prev_fitted: Option<usize>,
    pub(super) stable_window: bool,
}

pub(super) const MAX_PROBE_WINDOW: usize = 256;
pub(super) enum LineFrags<'a> {
    Empty,
    One(StyledFragment<'a>),
    Many(Vec<StyledFragment<'a>>),
}

impl<'a> LineFrags<'a> {
    pub(super) fn as_slice(&self) -> &[StyledFragment<'a>] {
        match self {
            Self::Empty => &[],
            Self::One(fragment) => std::slice::from_ref(fragment),
            Self::Many(fragments) => fragments,
        }
    }

    fn push(&mut self, fragment: StyledFragment<'a>) {
        match self {
            Self::Empty => *self = Self::One(fragment),
            Self::Many(fragments) => fragments.push(fragment),
            Self::One(_) => {
                if let Self::One(first) = std::mem::replace(self, Self::Empty) {
                    let mut fragments = Vec::with_capacity(4);
                    fragments.push(first);
                    fragments.push(fragment);
                    *self = Self::Many(fragments);
                }
            }
        }
    }
}

impl<'a> FromIterator<StyledFragment<'a>> for LineFrags<'a> {
    fn from_iter<I: IntoIterator<Item = StyledFragment<'a>>>(iter: I) -> Self {
        let mut fragments = Self::Empty;
        for fragment in iter {
            fragments.push(fragment);
        }
        fragments
    }
}
type FitResult<'a> = (usize, Option<LineFrags<'a>>);

pub(super) enum ProbeResult<'a> {
    Fits(LineFrags<'a>),
    Overflow(Pixels, StyledFragment<'a>),
}

pub(super) struct LineSearch<'a, 'b>(
    pub(super) &'b ParagraphLayout<'a>,
    pub(super) usize,
    pub(super) Option<&'b [usize]>,
);

impl<'a> LineSearch<'a, '_> {
    fn at(&self, i: usize) -> usize {
        self.2.map_or(i, |b| b[i])
    }

    pub(super) fn try_fit(&self, i: usize) -> Option<LineFrags<'a>> {
        match self.0.probe(self.1, self.at(i)) {
            ProbeResult::Fits(f) => Some(f),
            ProbeResult::Overflow(..) => None,
        }
    }

    pub(super) fn bisect(
        &self,
        r: Range<usize>,
        mut lf: Option<LineFrags<'a>>,
        exp: bool,
    ) -> FitResult<'a> {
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

    pub(super) fn fit_from(&self, r: Range<usize>, idx: usize) -> Result<FitResult<'a>, usize> {
        let end = self.at(idx);
        match self.0.probe(self.1, end) {
            ProbeResult::Fits(f) => Ok(self.bisect(idx..r.end, Some(f), true)),
            ProbeResult::Overflow(gp, gf) if idx == r.start && end == self.1 + 1 => {
                let ok = gp == Pixels::ZERO
                    && gf.bytes.end == self.0.shaper.paragraph.index.grapheme_byte(self.1 + 1);
                Ok((self.1 + 1, ok.then_some(LineFrags::One(gf))))
            }
            ProbeResult::Overflow(..) => self.retreat(r.start..idx),
        }
    }
}

pub(super) struct ParagraphLayout<'a> {
    pub(super) shaper: ParagraphShaper<'a>,
    pub(super) limit: Pixels,
    pub(super) line_height: Pixels,
    pub(super) baseline: Pixels,
}

fn is_ltr_slice_for(p: ParagraphView<'_>, start: usize, hi: usize) -> bool {
    p.index.is_ascii() || {
        let sl = &p.source[p.index.grapheme_byte(start)..p.index.grapheme_byte(hi)];
        sl.is_ascii() || !sl.chars().any(is_complex_bidi)
    }
}

fn probe_window_for(
    s: &RichParagraphStyle,
    p: ParagraphView<'_>,
    limit: Pixels,
    start: usize,
    end: usize,
    prev: Option<usize>,
) -> usize {
    if s.letter_spacing < 0.0 {
        return MAX_PROBE_WINDOW;
    }
    let lim = f32::from(limit);
    let mf = s.font_size.min(s.code_font_size).clamp(1.0, 12.0);
    let cap = ((lim / (mf * 0.20)).ceil() as usize).clamp(24, MAX_PROBE_WINDOW);
    let rem = end.saturating_sub(start);
    if s.gfx_per_delta_rtl || rem <= 8 {
        return cap;
    }
    // Every wide CJK char uses 3 UTF-8 bytes (0.85/3 < 0.32), so 0.33/byte bounds every char.
    if prev.is_none() && rem <= cap && lim > 0.0 && lim.is_finite() {
        let sl_bytes = p.index.grapheme_byte(end) - p.index.grapheme_byte(start);
        let eff_max = s.font_size.max(1.0);
        if (sl_bytes as f32) * (eff_max * 0.33) <= lim {
            return cap;
        }
    }
    let ce = start.saturating_add(cap).min(end);
    if !is_ltr_slice_for(p, start, ce) {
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
        return ((lim / (eff * 0.32)).ceil() as usize)
            .saturating_add(2)
            .clamp(8, cap);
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

impl<'a> ParagraphLayout<'a> {
    pub(super) fn line_fragments(&self, start: usize, end: usize) -> LineFrags<'a> {
        self.shaper.plain_fragment(start, end).map_or_else(
            || self.shaper.fragments(start, end).collect(),
            LineFrags::One,
        )
    }

    pub(super) fn probe(&self, start: usize, end: usize) -> ProbeResult<'a> {
        if let Some(fragment) = self.shaper.plain_fragment(start, end) {
            return if fragment.width() <= self.limit {
                ProbeResult::Fits(LineFrags::One(fragment))
            } else {
                ProbeResult::Overflow(Pixels::ZERO, fragment)
            };
        }

        let mut acc = Pixels::ZERO;
        let mut frags = LineFrags::Empty;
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
        is_ltr_slice_for(self.shaper.paragraph, start, hi)
    }

    fn probe_window(&self, start: usize, end: usize, prev: Option<usize>) -> usize {
        probe_window_for(
            self.shaper.style,
            self.shaper.paragraph,
            self.limit,
            start,
            end,
            prev,
        )
    }

    pub(super) fn guess_fit_end(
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

    pub(super) fn snap(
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
    pub(super) fn fit_wrapped_line(
        &self,
        start: usize,
        end: usize,
        ws: &mut WrapState,
    ) -> FitResult<'a> {
        if end <= start + 1 {
            return (end, Some(self.line_fragments(start, end)));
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

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_line_from_fragments(
        &self,
        start: usize,
        end: usize,
        top: Pixels,
        styled_fragments: LineFrags<'a>,
        is_only_line: bool,
        capacity_hint: usize,
        lines: &mut LineAccum,
        decorations: &mut Vec<InlineDecoration>,
    ) -> Pixels {
        let (index, style) = (&self.shaper.paragraph.index, self.shaper.style);
        let baseline_y = top + self.baseline;
        let first_decoration = decorations.len();
        let mut x = Pixels::ZERO;
        let mut build_fragment = |fragment: StyledFragment<'a>| {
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
            let built = Fragment::new(
                fragment.shaped,
                fragment.math,
                x,
                right,
                fragment.inset_start,
                fragment.bytes,
                fragment.spans.first().is_some_and(|s| s.chip),
                fragment.base_rtl,
            );
            x = right;
            built
        };
        let align_offset = |line_width: Pixels| match style.align {
            TextAlign::Left => Pixels::ZERO,
            TextAlign::Center => ((self.limit - line_width).max(Pixels::ZERO) * 0.5).floor(),
            TextAlign::Right => (self.limit - line_width).max(Pixels::ZERO).floor(),
        };
        if is_only_line && let LineFrags::One(fragment) = styled_fragments {
            let built = build_fragment(fragment);
            let offset = align_offset(x);
            if offset > Pixels::ZERO {
                for decoration in &mut decorations[first_decoration..] {
                    decoration.bounds.origin.x += offset;
                }
            }
            let line = LaidOutRichLine {
                source_utf16: index.grapheme_utf16(start)..index.grapheme_utf16(end),
                x: offset,
                width: x,
                baseline_y,
                top,
                cells: OnceLock::new(),
                many_fragments: Box::default(),
            };
            lines.push_single_boxed(Box::new((line, built)));
            return offset + x;
        }
        let many_fragments: Box<[Fragment]> = match styled_fragments {
            LineFrags::Empty => Box::default(),
            LineFrags::One(fragment) => Box::new([build_fragment(fragment)]),
            LineFrags::Many(styled_vec) => {
                let mut fragments = Vec::with_capacity(styled_vec.len());
                for fragment in styled_vec {
                    fragments.push(build_fragment(fragment));
                }
                fragments.into_boxed_slice()
            }
        };
        // Shift the left-aligned line to its aligned position. An empty line keeps its
        // caret at that position too.
        let offset = align_offset(x);
        if offset > Pixels::ZERO {
            for decoration in &mut decorations[first_decoration..] {
                decoration.bounds.origin.x += offset;
            }
        }
        lines.push_many(
            LaidOutRichLine {
                source_utf16: index.grapheme_utf16(start)..index.grapheme_utf16(end),
                x: offset,
                width: x,
                baseline_y,
                top,
                cells: OnceLock::new(),
                many_fragments,
            },
            capacity_hint,
        );
        offset + x
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Locale;
    use crate::rich_text::{RichParagraph, TextBiIndex};
    use ui::px;
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    fn compare_fragments(
        actual: &[StyledFragment<'_>],
        expected: &[StyledFragment<'_>],
        name: &str,
    ) {
        assert_eq!(actual.len(), expected.len(), "{name}");
        for (a, b) in actual.iter().zip(expected) {
            assert_eq!(a.shaped.text, b.shaped.text, "{name}");
            assert_eq!(a.shaped.runs.len(), b.shaped.runs.len(), "{name}");
            for (a, b) in a.shaped.runs.iter().zip(&b.shaped.runs) {
                assert_eq!(a.font_id, b.font_id, "{name}");
                assert_eq!(a.bidi_level, b.bidi_level, "{name}");
                assert_eq!(a.glyphs.len(), b.glyphs.len(), "{name}");
                for (a, b) in a.glyphs.iter().zip(&b.glyphs) {
                    assert_eq!(
                        (a.id, a.index, a.position, a.is_emoji),
                        (b.id, b.index, b.position, b.is_emoji),
                        "{name}"
                    );
                }
            }
        }
    }

    #[test]
    fn plain_span_and_fallback_preserve_fragment_width_and_utf16_caret_positions() {
        let platform = ui::HeadlessPlatform::new(400, 120, 1.0);
        let app = ui::Application::with_platform(platform)
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let insert = |text: &str, mark: Option<(&str, Any)>| TextDeltaOp::Insert {
            insert: TextInsert::Text(text.into()),
            format: mark.map(|(name, value)| TextAttributes::from([(name.into(), value)])),
        };
        let cases = [
            ("plain", vec![insert("A👩‍🔬界 B", None)], false, true),
            (
                "ascii",
                vec![insert("An editable line of text", None)],
                false,
                true,
            ),
            ("cjk", vec![insert("这是一行中文。", None)], false, true),
            (
                "combining",
                vec![insert("e\u{301} and a\u{300}", None)],
                false,
                true,
            ),
            ("one grapheme", vec![insert("界", None)], false, true),
            ("empty", vec![], false, false),
            ("rtl", vec![insert("שלום (😀)!", None)], false, true),
            (
                "forced direction",
                vec![insert("שלום (😀)!", None)],
                true,
                false,
            ),
            (
                "bold",
                vec![insert("abc", Some(("bold", Any::True)))],
                false,
                false,
            ),
            (
                "code",
                vec![insert("abc", Some(("code", Any::True)))],
                false,
                false,
            ),
            (
                "latex chip",
                vec![insert(" ", Some(("latex", Any::String("x".into()))))],
                false,
                false,
            ),
            (
                "multiple spans",
                vec![insert("a", None), insert("b", Some(("italic", Any::True)))],
                false,
                false,
            ),
        ];

        app.update(|cx| {
            let ts = ui::WindowTextSystem::new(cx.text_system().clone());
            for (name, delta, gfx_per_delta_rtl, eligible) in cases {
                let paragraph = RichParagraph::from_delta(delta).unwrap();
                let view = paragraph.view();
                let end = view.index.grapheme_count();
                let style = RichParagraphStyle {
                    gfx_per_delta_rtl,
                    base_italic: true,
                    base_weight: ui::FontWeight::MEDIUM,
                    letter_spacing: 0.5,
                    ..Default::default()
                };
                let shaper = ParagraphShaper::new(view, &style, &ts);
                assert_eq!(shaper.plain_fragment(0, end).is_some(), eligible, "{name}");
                let layout = ParagraphLayout {
                    shaper,
                    limit: px(22.0),
                    line_height: px(style.line_height),
                    baseline: px(style.font_size),
                };
                let mut state = WrapState::default();
                let mut start = 0;
                let mut line_count = 0;
                loop {
                    line_count += 1;
                    let (next, fragments) = layout.fit_wrapped_line(start, end, &mut state);
                    let before = layout.shaper.shape_calls();
                    let expected: LineFrags<'_> = layout.shaper.fragments(start, next).collect();
                    let generic_calls = layout.shaper.shape_calls() - before;
                    let before = layout.shaper.shape_calls();
                    let direct = layout.line_fragments(start, next);
                    assert_eq!(
                        layout.shaper.shape_calls() - before,
                        generic_calls,
                        "{name}"
                    );
                    compare_fragments(direct.as_slice(), expected.as_slice(), name);
                    let fragments =
                        fragments.unwrap_or_else(|| layout.shaper.fragments(start, next).collect());
                    let actual = fragments.as_slice();
                    compare_fragments(actual, expected.as_slice(), name);
                    for (a, b) in actual.iter().zip(expected.as_slice()) {
                        assert_eq!(a.bytes, b.bytes, "{name}");
                        assert_eq!(a.width(), b.width(), "{name}");
                        assert_eq!(a.base_rtl, b.base_rtl, "{name}");
                        if eligible {
                            let text = &view.source[a.bytes.clone()];
                            for (byte, _) in text.char_indices().chain([(text.len(), '\0')]) {
                                assert_eq!(
                                    a.shaped.x_for_index(byte),
                                    b.shaped.x_for_index(byte),
                                    "{name}"
                                );
                                let source_byte = a.bytes.start + byte;
                                assert_eq!(
                                    view.index.utf8_to_utf16(source_byte),
                                    view.source[..source_byte].encode_utf16().count() as u64,
                                    "{name}",
                                );
                            }
                        }
                    }
                    let mut direct_decorations = Vec::new();
                    let mut generic_decorations = Vec::new();
                    let mut direct_accum = LineAccum::Empty;
                    let mut generic_accum = LineAccum::Empty;
                    layout.push_line_from_fragments(
                        start,
                        next,
                        px(0.0),
                        fragments,
                        true,
                        1,
                        &mut direct_accum,
                        &mut direct_decorations,
                    );
                    layout.push_line_from_fragments(
                        start,
                        next,
                        px(0.0),
                        expected,
                        true,
                        1,
                        &mut generic_accum,
                        &mut generic_decorations,
                    );
                    let direct_lines = direct_accum.finish();
                    let generic_lines = generic_accum.finish();
                    let direct = &direct_lines.as_slice()[0];
                    let generic = &generic_lines.as_slice()[0];
                    assert_eq!(direct.source_utf16, generic.source_utf16, "{name}");
                    assert_eq!(direct.width, generic.width, "{name}");
                    assert_eq!(
                        direct.cells(view.index, direct_lines.line_fragments(0)),
                        generic.cells(view.index, generic_lines.line_fragments(0)),
                        "{name}"
                    );
                    assert_eq!(
                        direct_decorations.len(),
                        generic_decorations.len(),
                        "{name}"
                    );
                    for (a, b) in direct_decorations.iter().zip(generic_decorations.iter()) {
                        assert_eq!(a.bounds, b.bounds, "{name}");
                        assert_eq!(a.source_utf16, b.source_utf16, "{name}");
                        assert_eq!(a.color, b.color, "{name}");
                        assert_eq!(
                            std::mem::discriminant(&a.kind),
                            std::mem::discriminant(&b.kind),
                            "{name}"
                        );
                    }
                    if next == end {
                        break;
                    }
                    assert!(next > start, "{name}");
                    start = next;
                }
                if name == "ascii" {
                    assert!(line_count > 1);
                }
            }
        });
    }

    fn reference_probe_window(
        s: &RichParagraphStyle,
        p: ParagraphView<'_>,
        limit: Pixels,
        start: usize,
        end: usize,
        prev: Option<usize>,
    ) -> usize {
        if s.letter_spacing < 0.0 {
            return MAX_PROBE_WINDOW;
        }
        let lim = f32::from(limit);
        let mf = s.font_size.min(s.code_font_size).clamp(1.0, 12.0);
        let cap = ((lim / (mf * 0.20)).ceil() as usize).clamp(24, MAX_PROBE_WINDOW);
        let ce = start.saturating_add(cap).min(end);
        if s.gfx_per_delta_rtl || end - start <= 8 || !is_ltr_slice_for(p, start, ce) {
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
            return ((lim / (eff * 0.32)).ceil() as usize)
                .saturating_add(2)
                .clamp(8, cap);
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

    #[test]
    fn probe_window_fast_path_matches_reference_across_boundaries() {
        let long_ascii = "An editable paragraph with extra words. ".repeat(12);
        let long_cjk = "这是一段用于测试折行探测窗口边界的中文内容。".repeat(16);
        let combining = "e\u{0301}a\u{0300}\u{0308}".repeat(24);
        let samples = [
            "",
            "short",
            "An editable paragraph.",
            long_ascii.as_str(),
            "这是一段可编辑的中文测试段落内容。",
            long_cjk.as_str(),
            "Mixed 中文 and English 12345 测试段落。",
            "\u{FF01}\u{FF0C}\u{3002}\u{FFE0}\u{FFE6}\u{3001}\u{FF1A}\u{FF1B}\u{FF1F}\u{FF08}\u{FF09}",
            "שלום עולם בדיקה ארוכה של טקסט דו כיווני",
            "مرحبا بالعالم اختبار طويل للنص العربي",
            "LTR prefix שלום suffix العربية end",
            "👨‍👩‍👧‍👦🇺🇸👍🏽👩‍🔬🏳️‍🌈👨‍👩‍👧‍👦🇺🇸👍🏽👩‍🔬🏳️‍🌈",
            combining.as_str(),
        ];

        let mut neg_spacing = RichParagraphStyle::default();
        neg_spacing.letter_spacing = -0.5;
        let mut rtl_style = RichParagraphStyle::default();
        rtl_style.gfx_per_delta_rtl = true;
        let mut tiny_font = RichParagraphStyle::default();
        tiny_font.font_size = 0.0;
        tiny_font.code_font_size = 0.0;
        let mut huge_font = RichParagraphStyle::default();
        huge_font.font_size = 1e38;
        let styles = [
            RichParagraphStyle::default(),
            neg_spacing,
            rtl_style,
            tiny_font,
            huge_font,
        ];
        let limits = [
            px(-10.0),
            px(0.0),
            px(40.0),
            px(120.0),
            px(320.0),
            px(752.0),
            px(2000.0),
            px(f32::INFINITY),
            px(f32::NAN),
        ];
        let prevs = [None, Some(10), Some(64)];

        for &text in &samples {
            for has_code in [false, true] {
                let delta = if text.is_empty() {
                    Vec::new()
                } else {
                    let format =
                        has_code.then(|| TextAttributes::from([("code".into(), Any::True)]));
                    vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text(text.into()),
                        format,
                    }]
                };
                let para = RichParagraph::from_delta(delta).expect("valid delta");
                let index = TextBiIndex::new(para.source_text());
                let view = ParagraphView {
                    source: para.source_text(),
                    display: None,
                    spans: para.spans(),
                    index: &index,
                    locale: Locale::En,
                };
                let total = index.grapheme_count();
                let mut starts = vec![0];
                if total > 4 {
                    starts.push(total / 3);
                    starts.push(total - 2);
                }
                for start in starts {
                    for style in &styles {
                        for &limit in &limits {
                            for prev in prevs {
                                let actual_pe = start
                                    .saturating_add(probe_window_for(
                                        style, view, limit, start, total, prev,
                                    ))
                                    .min(total);
                                let expected_pe = start
                                    .saturating_add(reference_probe_window(
                                        style, view, limit, start, total, prev,
                                    ))
                                    .min(total);
                                assert_eq!(
                                    actual_pe,
                                    expected_pe,
                                    "mismatch for len={} code={has_code} start={start} limit={limit:?} prev={prev:?}",
                                    text.len()
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
