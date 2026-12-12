//! Shared single-line text input inner painter for overlay prompts (`LinkBar` and `BookmarkPrompt`).
//!
//! Shapes the single-line text with `FONT_SANS`, computes horizontal scroll clamping from the
//! active caret edge, paints selection highlights, IME preedit underline/selection, placeholder,
//! and caret.

use ui::{FontWeight, Hsla, ShapedLine, SharedString, TextRun, Window, div, prelude::*, px};

use crate::theme::{FONT_SANS, Palette, TYPOGRAPHY};

use super::{LinkBar, utf16_to_byte};

/// Visual metrics and state for painting a single-line overlay text field's inner viewport.
pub(crate) struct SingleLineInputSpec<T> {
    pub text_room: f32,
    pub inner_height: f32,
    pub caret_height: f32,
    pub caret_top: f32,
    pub placeholder: T,
    pub focused: bool,
}

/// Compute horizontal scroll offset so the active caret stays inside `text_room`.
pub(super) fn single_line_scroll_x(text_width: f32, caret_x: f32, text_room: f32) -> f32 {
    if text_width + 1.0 <= text_room {
        0.0
    } else {
        (caret_x + 1.0 - text_room)
            .clamp(0.0, text_width + 1.0 - text_room)
            .round()
    }
}

pub(crate) struct SingleLineInput {
    pub(crate) inner: ui::Div,
    pub(crate) line: ShapedLine,
    pub(crate) scroll_x: f32,
}

impl IntoElement for SingleLineInput {
    type Element = ui::Div;

    fn into_element(self) -> Self::Element {
        self.inner
    }
}

/// Paint the scrollable inner viewport of a single-line [`LinkBar`] input at default `font_xs`.
pub(super) fn paint_single_line_input_inner(
    bar: &LinkBar,
    shown: &SharedString,
    spec: SingleLineInputSpec<impl Into<SharedString>>,
    palette: &Palette,
    window: &mut Window,
) -> ui::Div {
    paint_single_line_input_inner_sized(bar, shown, spec, TYPOGRAPHY.font_xs_px, palette, window)
        .inner
}

/// Paint the scrollable inner viewport of a single-line [`LinkBar`] input at an explicit `font_size`.
pub(crate) fn paint_single_line_input_inner_sized(
    bar: &LinkBar,
    shown: &SharedString,
    spec: SingleLineInputSpec<impl Into<SharedString>>,
    font_size: f32,
    palette: &Palette,
    window: &mut Window,
) -> SingleLineInput {
    let (selection, reversed) = bar.shown_selection();
    let marked = bar.marked_range();
    let mut font = ui::font(FONT_SANS);
    font.weight = FontWeight::NORMAL;
    font.fallbacks = Some(crate::default_font_fallbacks());
    let line = window.text_system().shape_line(
        shown.clone(),
        px(font_size),
        &[TextRun {
            len: shown.len(),
            font,
            color: palette.text_primary,
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    let x_at = |offset: usize| f32::from(line.x_for_index(utf16_to_byte(shown, offset)));
    let text_width = f32::from(line.width());
    let caret_x = x_at(if reversed {
        selection.start
    } else {
        selection.end
    });
    let scroll = single_line_scroll_x(text_width, caret_x, spec.text_room);

    let mut inner = div()
        .relative()
        .flex_none()
        .w(px(spec.text_room))
        .h(px(spec.inner_height))
        .overflow_hidden();
    let strip = |from: usize, to: usize, top: f32, height: f32, color: Hsla| {
        div()
            .absolute()
            .left(px((x_at(from) - scroll).round()))
            .top(px(top))
            .w(px((x_at(to) - x_at(from)).round().max(1.0)))
            .h(px(height))
            .bg(color)
    };
    if spec.focused && marked.is_none() && !selection.is_empty() {
        inner = inner.child(strip(
            selection.start,
            selection.end,
            spec.caret_top,
            spec.caret_height,
            palette.brand.opacity(0.22),
        ));
    }
    let caption = |left: f32, color: Hsla, content: SharedString| {
        div()
            .absolute()
            .left(px(left))
            .top(px(0.0))
            .h(px(spec.inner_height))
            .flex()
            .items_center()
            .whitespace_nowrap()
            .text_color(color)
            .child(content)
    };
    inner = inner.child(if shown.is_empty() {
        caption(1.0, palette.placeholder, spec.placeholder.into())
    } else {
        caption(-scroll, palette.text_primary, shown.clone())
    });
    if spec.focused
        && let Some(m) = &marked
    {
        let (s, e) = (selection.start, selection.end);
        let ul = spec.caret_top + spec.caret_height;
        inner = inner.child(strip(m.start, m.end, ul - 1.0, 1.0, palette.text_secondary));
        if s < e {
            inner = inner
                .child(strip(
                    s,
                    e,
                    spec.caret_top,
                    spec.caret_height,
                    palette.brand.opacity(0.18),
                ))
                .child(strip(s, e, ul - 2.0, 2.0, palette.brand));
        }
    }
    if spec.focused {
        inner = inner.child(
            div()
                .absolute()
                .left(px((caret_x - scroll).round()))
                .top(px(spec.caret_top))
                .w(px(1.0))
                .h(px(spec.caret_height))
                .bg(palette.text_primary),
        );
    }
    SingleLineInput {
        inner,
        line,
        scroll_x: scroll,
    }
}

#[cfg(test)]
mod tests {
    use super::single_line_scroll_x;

    #[test]
    fn single_line_scroll_x_clamps_short_and_overflowing_text() {
        let cases = [
            // Fits inside room -> zero scroll
            (80.0, 40.0, 100.0, 0.0),
            (99.0, 99.0, 100.0, 0.0),
            // Overflows room, caret near start -> clamped to 0
            (240.0, 20.0, 100.0, 0.0),
            // Overflows room, caret past right edge -> scrolls to keep caret visible
            (240.0, 150.0, 100.0, 51.0),
            // Caret at end -> max scroll = text_width + 1 - text_room
            (240.0, 240.0, 100.0, 141.0),
            // Caret past text_width -> clamped to max scroll
            (240.0, 300.0, 100.0, 141.0),
        ];
        for (text_w, caret_x, room, expected) in cases {
            assert_eq!(
                single_line_scroll_x(text_w, caret_x, room),
                expected,
                "text_w={text_w} caret_x={caret_x} room={room}"
            );
        }
    }
}
