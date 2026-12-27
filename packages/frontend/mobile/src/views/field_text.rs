//! Layout, paint, and hit tests for the shell text fields.

use std::ops::Range;

use ui::{
    BaseDirection, Bounds, CaretAffinity, Context, Direction, Font, Hsla, InteractiveElement,
    ParentElement, Pixels, ShapedLine, Styled, TextAlign, TextRun, UnderlineStyle, Window, canvas,
    div, fill, point, px, size,
};
use ui_tokens::FONT_SANS;
use unicode_segmentation::UnicodeSegmentation;

use crate::state::{FieldScroll, MobileAppState, TextFieldMut};

use super::{MobileFlexExt, MobilePalette, MobileShellView, row_dir, utf16_to_byte};

const CARET_WIDTH: f32 = 2.0;
pub(super) const CARET_HEIGHT: f32 = 18.0;

/// The text state of one field line.
#[derive(Clone)]
pub(super) struct LineText<'a> {
    pub text: &'a str,
    pub selection: Range<usize>,
    pub reversed: bool,
    pub preedit: Option<Range<usize>>,
    pub focused: bool,
    pub text_size: f32,
    pub masked: bool,
}

impl<'a> LineText<'a> {
    /// The line of the focused field that takes platform text input.
    pub(super) fn of_input(field: &'a TextFieldMut<'_>) -> Self {
        Self {
            text: field.text.as_str(),
            selection: field.selection.clone(),
            reversed: *field.reversed,
            preedit: field.preedit.clone(),
            focused: true,
            text_size: field.text_size,
            masked: false,
        }
    }

    pub(super) fn from_field_state(
        field: &'a crate::state::TextFieldState,
        text_size: f32,
        focused: bool,
        masked: bool,
    ) -> Self {
        Self {
            text: field.text.as_str(),
            selection: field.selection.clone(),
            reversed: field.reversed,
            preedit: field.preedit.clone(),
            focused,
            text_size,
            masked,
        }
    }
}

/// What one field line shows.
pub(super) struct FieldText<'a> {
    /// Snapshot ID of the field; the caret records `<id>.caret`.
    pub id: &'static str,
    pub line: LineText<'a>,
    pub placeholder: &'static str,
    /// Scroll of the line at the last frame.
    pub scroll: FieldScroll,
    /// Where the shell keeps the scroll of this line.
    pub scroll_slot: fn(&mut MobileAppState) -> &mut FieldScroll,
}

/// One editable unit inside a shaped cluster, in visual coordinates.
struct SubCluster {
    bytes: Range<usize>,
    x: Range<Pixels>,
    rtl: bool,
}

impl SubCluster {
    fn leading_x(&self) -> Pixels {
        if self.rtl { self.x.end } else { self.x.start }
    }

    fn trailing_x(&self) -> Pixels {
        if self.rtl { self.x.start } else { self.x.end }
    }

    fn byte_at(&self, x: Pixels) -> usize {
        let left = x <= self.x.start || x < (self.x.start + self.x.end) / 2.0;
        if left == self.rtl {
            self.bytes.end
        } else {
            self.bytes.start
        }
    }
}

/// Project shaped glyph clusters onto whole-line grapheme boundaries.
/// Split ligatures that cover multiple graphemes. Join clusters inside one grapheme.
fn visual_subclusters(shaped: &ShapedLine, text: &str) -> Vec<SubCluster> {
    let mut starts = Vec::new();
    let mut clusters: Vec<SubCluster> = Vec::new();
    for run in &shaped.runs {
        for glyph in &run.glyphs {
            let start = glyph.index;
            let x = glyph.position.x;
            let rtl = run.is_rtl();
            if let Some(last) = clusters.last_mut()
                && last.bytes.start == start
                && last.rtl == rtl
            {
                last.x.start = last.x.start.min(x);
            } else {
                starts.push(start);
                clusters.push(SubCluster {
                    bytes: start..start,
                    x: x..x,
                    rtl,
                });
            }
        }
    }
    starts.sort_unstable();
    starts.dedup();
    clusters.sort_by(|a, b| {
        a.x.start
            .partial_cmp(&b.x.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let boundaries: Vec<_> = text
        .grapheme_indices(true)
        .map(|(byte, _)| byte)
        .chain(std::iter::once(shaped.text.len()))
        .collect();
    let mut units: Vec<Option<SubCluster>> = (1..boundaries.len()).map(|_| None).collect();
    for (i, cluster) in clusters.iter().enumerate() {
        let start = cluster.bytes.start;
        let next = starts.partition_point(|&byte| byte <= start);
        let end = starts.get(next).copied().unwrap_or(text.len());
        if start >= end {
            continue;
        }
        let first = boundaries
            .partition_point(|&byte| byte <= start)
            .saturating_sub(1);
        let past_last = boundaries.partition_point(|&byte| byte < end);
        let covered = &mut units[first..past_last];
        let count = covered.len();
        let left = cluster.x.start;
        let right = clusters
            .get(i + 1)
            .map_or(shaped.width, |next| next.x.start)
            .max(left);
        let step = (right - left) / count as f32;

        for (logical, slot) in covered.iter_mut().enumerate() {
            let visual = if cluster.rtl {
                count - 1 - logical
            } else {
                logical
            };
            let x_start = left + step * visual as f32;
            let x_end = if visual + 1 == count {
                right
            } else {
                left + step * (visual + 1) as f32
            };
            let byte = first + logical;
            let bytes = boundaries[byte]..boundaries[byte + 1];
            if let Some(unit) = slot {
                unit.x.start = unit.x.start.min(x_start);
                unit.x.end = unit.x.end.max(x_end);
                if start <= bytes.start {
                    unit.rtl = cluster.rtl;
                }
            } else {
                *slot = Some(SubCluster {
                    bytes,
                    x: x_start..x_end,
                    rtl: cluster.rtl,
                });
            }
        }
    }
    let mut subclusters: Vec<_> = units.into_iter().flatten().collect();
    subclusters.sort_by(|a, b| {
        a.x.start
            .partial_cmp(&b.x.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    subclusters
}

/// The glyphs and decorations of the entire line, before alignment and scroll.
pub(super) struct FieldLine {
    shaped: ShapedLine,
    subclusters: Vec<SubCluster>,
    selected: Range<usize>,
    marked: Option<Range<usize>>,
    caret: Option<Pixels>,
}

impl FieldLine {
    pub(super) fn layout(line: &LineText<'_>, color: Hsla, window: &Window) -> Self {
        let display: std::borrow::Cow<'_, str> = if line.masked {
            let bullets: String = line
                .text
                .chars()
                .flat_map(|ch| std::iter::repeat_n('•', ch.len_utf16()))
                .collect();
            std::borrow::Cow::Owned(bullets)
        } else if line.text.contains(['\r', '\n']) {
            std::borrow::Cow::Owned(line.text.replace(['\r', '\n'], " "))
        } else {
            std::borrow::Cow::Borrowed(line.text)
        };
        let bytes = |range: &Range<usize>| {
            let start = utf16_to_byte(&display, range.start);
            start..utf16_to_byte(&display, range.end).max(start)
        };
        let selected = bytes(&line.selection);
        let marked = line.preedit.as_ref().map(bytes);
        let shaped = if display.is_empty() {
            ShapedLine::default()
        } else {
            let style = TextRun {
                len: display.len(),
                font: Font {
                    family: FONT_SANS.into(),
                    ..Font::default()
                },
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let text_shared: ui::SharedString = match &display {
                std::borrow::Cow::Borrowed(s) => (*s).into(),
                std::borrow::Cow::Owned(s) => s.clone().into(),
            };
            window.text_system().shape_line_with_direction(
                text_shared,
                px(line.text_size),
                &[style],
                None,
                BaseDirection::AutoFirstStrong,
            )
        };
        let subclusters = visual_subclusters(
            &shaped,
            if line.masked {
                display.as_ref()
            } else {
                line.text
            },
        );
        let mut field = Self {
            shaped,
            subclusters,
            selected,
            marked,
            caret: None,
        };
        if line.focused && field.marked.is_none() {
            let index = if line.reversed {
                field.selected.start
            } else {
                field.selected.end
            };
            field.caret = Some(field.caret_x(index, CaretAffinity::Downstream));
        } else {
            field.selected = 0..0;
        }
        field
    }

    fn caret_x(&self, byte: usize, affinity: CaretAffinity) -> Pixels {
        if affinity == CaretAffinity::Upstream
            && let Some(unit) = self
                .subclusters
                .iter()
                .find(|unit| unit.bytes.start < byte && byte <= unit.bytes.end)
        {
            return unit.trailing_x();
        }
        if let Some(unit) = self
            .subclusters
            .iter()
            .find(|unit| unit.bytes.contains(&byte))
        {
            return unit.leading_x();
        }
        self.subclusters
            .iter()
            .find(|unit| unit.bytes.end == self.shaped.text.len())
            .map_or(px(0.0), SubCluster::trailing_x)
    }

    /// Keep disjoint spans in visual order. Join adjacent units in the same direction.
    fn selection_spans(&self, bytes: &Range<usize>) -> Vec<Range<Pixels>> {
        let mut spans: Vec<Range<Pixels>> = Vec::new();
        let mut direction = None;
        if bytes.is_empty() {
            return spans;
        }
        for unit in &self.subclusters {
            if unit.bytes.start < bytes.end && unit.bytes.end > bytes.start {
                if let Some(last) = spans.last_mut()
                    && direction == Some(unit.rtl)
                {
                    last.end = unit.x.end;
                } else {
                    spans.push(unit.x.clone());
                }
                direction = Some(unit.rtl);
            } else {
                direction = None;
            }
        }
        spans
    }

    fn width(&self) -> f32 {
        f32::from(self.shaped.width) + CARET_WIDTH
    }

    /// Keep the caret or the composition end in view.
    fn offset(&self, scroll: FieldScroll) -> f32 {
        let (start, end) = if let Some(x) = self.caret {
            (f32::from(x), f32::from(x) + CARET_WIDTH)
        } else if let Some(marked) = &self.marked {
            let x = self.caret_x(marked.end, CaretAffinity::Upstream);
            let x = f32::from(x) + CARET_WIDTH / 2.0;
            (x, x)
        } else {
            (0.0, 0.0)
        };
        scroll.revealing(start, end, self.width())
    }

    /// Place the glyph origin at the locale's start edge, with room for the centered caret.
    /// Scroll the line when it is wider than the field.
    fn glyph_inset(&self, scroll: FieldScroll, dir: Direction) -> f32 {
        let align = if dir.is_rtl() {
            (scroll.visible_width - self.width()).max(0.0)
        } else {
            0.0
        };
        align - self.offset(scroll) + CARET_WIDTH / 2.0
    }

    /// The window-space extent of a range, or the caret rectangle for an insertion point.
    pub(super) fn screen_span(
        &self,
        range: Range<usize>,
        scroll: FieldScroll,
        dir: Direction,
    ) -> Range<f32> {
        let text = self.shaped.text.as_ref();
        let start = utf16_to_byte(text, range.start);
        let end = utf16_to_byte(text, range.end);
        let origin = scroll.origin_x + self.glyph_inset(scroll, dir);
        let spans = self.selection_spans(&(start..end));
        if let (Some(first), Some(last)) = (spans.first(), spans.last()) {
            return origin + f32::from(first.start)..origin + f32::from(last.end);
        }
        let left =
            origin + f32::from(self.caret_x(start, CaretAffinity::Downstream)) - CARET_WIDTH / 2.0;
        left..left + CARET_WIDTH
    }

    /// The UTF-16 offset closest to window x `x` when the field is at `scroll`.
    pub(super) fn utf16_for_screen_x(&self, x: f32, scroll: FieldScroll, dir: Direction) -> usize {
        let local_x = px(x - scroll.origin_x - self.glyph_inset(scroll, dir));
        let byte = self
            .subclusters
            .iter()
            .find(|unit| local_x <= unit.x.end)
            .or_else(|| self.subclusters.last())
            .map_or(0, |unit| unit.byte_at(local_x));
        self.shaped.text[..byte].encode_utf16().count()
    }

    fn paint(
        &self,
        bounds: Bounds<Pixels>,
        inset: Pixels,
        line_height: Pixels,
        palette: MobilePalette,
        window: &mut Window,
        cx: &mut ui::App,
    ) {
        let origin = point(bounds.left() + inset, bounds.center().y - line_height / 2.0);
        let selection_height =
            (self.shaped.ascent + self.shaped.descent).max(self.shaped.font_size);
        let selection_top = bounds.center().y - selection_height / 2.0;
        for span in self.selection_spans(&self.selected) {
            let selection = Bounds::new(
                point(origin.x + span.start, selection_top),
                size(span.end - span.start, selection_height),
            );
            window.paint_quad(fill(selection, palette.accent_soft));
        }
        let _ = self
            .shaped
            .paint(origin, line_height, TextAlign::Left, None, window, cx);
        if let Some(marked) = &self.marked {
            let style = UnderlineStyle {
                color: Some(palette.accent),
                thickness: px(1.0),
                wavy: false,
            };
            let y =
                (origin.y + self.shaped.ascent + px(1.0)).min(bounds.bottom() - style.thickness);
            for span in self.selection_spans(marked) {
                window.paint_underline(
                    point(origin.x + span.start, y),
                    span.end - span.start,
                    &style,
                );
            }
        }
    }
}

pub(super) fn field_text(
    field: FieldText<'_>,
    palette: MobilePalette,
    dir: Direction,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let caret_id = format!("{}.caret", field.id);
    let caret = || {
        div()
            .id(caret_id.clone())
            .snapshot(
                ui::snap_id!("{caret_id}"),
                Some(ui::snap_id!("{}", field.id)),
            )
            .w(px(CARET_WIDTH))
            .h(px(CARET_HEIGHT))
            .flex_shrink(0.0)
            .rounded(px(1.0))
            .bg(palette.accent)
    };
    let text_size = field.line.text_size;
    let laid_out = FieldLine::layout(&field.line, palette.text_primary, window);
    let offset = laid_out.offset(field.scroll);
    // Save the viewport for input and scroll. If its width changes, draw again.
    let shell = cx.entity().downgrade();
    let slot = field.scroll_slot;
    let probe = canvas(
        move |bounds, window, cx| {
            let measured = FieldScroll {
                offset,
                origin_x: f32::from(bounds.origin.x),
                visible_width: f32::from(bounds.size.width),
            };
            let resized = shell
                .update(cx, |this, _| {
                    let scroll = slot(&mut this.state);
                    let resized = scroll.visible_width != measured.visible_width;
                    *scroll = measured;
                    resized
                })
                .unwrap_or(false);
            if resized {
                window.request_animation_frame();
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();

    if field.line.text.is_empty() {
        let mut line = row_dir(dir)
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .relative()
            .child(probe);
        if field.line.focused {
            line = line.child(caret());
        }
        return line.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_size(px(text_size))
                .text_color(palette.text_muted)
                .align_start_for(dir)
                .child(field.placeholder),
        );
    }

    let inset = px(laid_out.glyph_inset(field.scroll, dir));
    let line_height = window
        .text_style()
        .line_height
        .to_pixels(px(text_size).into(), window.rem_size())
        .round();
    let height = line_height.max(px(CARET_HEIGHT));
    let caret_x = laid_out.caret;
    let content = canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            laid_out.paint(bounds, inset, line_height, palette, window, cx);
        },
    )
    .absolute()
    .inset_0();
    let mut line = div()
        .dir_ltr()
        .flex_1()
        .min_w(px(0.0))
        .h(height)
        .overflow_hidden()
        .relative()
        .child(probe)
        .child(content);
    if let Some(x) = caret_x {
        line = line.child(
            caret()
                .absolute()
                .left(inset + x - px(CARET_WIDTH / 2.0))
                .top((height - px(CARET_HEIGHT)) / 2.0),
        );
    }
    line
}
