//! Plain building blocks of the collaboration sheets. A control routes its tap through
//! `MobileShellView::perform_collab_a11y_action` with its accessibility ID, so touch and
//! assistive activation share one path and one listener type.

use ui::{
    Context, Direction, Hsla, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::state::CollabMessage;

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ButtonKind {
    Primary,
    Secondary,
    Danger,
}

/// A tappable element with its snapshot, accessibility bounds probe, and tap route. The tap
/// goes to the collaboration action of `id`. The element ID shares the text of `id`, and the
/// snapshot ID costs nothing outside harness builds.
pub(super) fn tappable(
    el: ui::Div,
    id: impl Into<SharedString>,
    accepts_input: bool,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let id: SharedString = id.into();
    let el = el
        .id(id.clone())
        .snapshot(
            ui::snap_id!("{id}"),
            Some(ui::snap_id!("mobile.sheet.panel")),
        )
        .relative()
        .child(a11y_bounds_probe(id.as_ref(), a11y_bounds.clone()));
    if !accepts_input {
        return el;
    }
    el.on_click(cx.listener(move |this, _, _, cx| {
        this.perform_collab_a11y_action(&id, cx);
        cx.notify();
    }))
}

/// A 44 pt full-width button.
#[allow(clippy::too_many_arguments)]
pub(super) fn button(
    id: impl Into<SharedString>,
    label: &str,
    kind: ButtonKind,
    disabled: bool,
    accepts_input: bool,
    palette: MobilePalette,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let (bg, fg, border) = match (kind, disabled) {
        (_, true) => (palette.bg_pill, palette.text_muted, palette.border),
        (ButtonKind::Primary, false) => {
            (palette.button_primary, ui::white(), palette.button_primary)
        }
        (ButtonKind::Secondary, false) => {
            (palette.bg_surface, palette.text_primary, palette.border)
        }
        (ButtonKind::Danger, false) => (palette.danger_soft, palette.danger, palette.danger_soft),
    };
    let el = div()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .px(px(14.0))
        .rounded(px(12.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::MEDIUM)
                .text_color(fg)
                .child(label.to_string()),
        );
    tappable(el, id, accepts_input && !disabled, a11y_bounds, cx)
}

/// Equal-width cells for a row of buttons.
pub(super) fn cell(child: ui::Stateful<ui::Div>) -> ui::Div {
    div().flex_1().min_w(px(0.0)).child(child)
}

/// A rounded card that groups rows.
pub(super) fn card(palette: MobilePalette) -> ui::Div {
    div()
        .w_full()
        .rounded(px(16.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden()
}

/// A secondary heading above a card.
pub(super) fn heading(text: &str, palette: MobilePalette, dir: Direction) -> ui::Div {
    div()
        .w_full()
        .px(px(4.0))
        .text_size(px(12.0))
        .font_weight(ui::FontWeight::MEDIUM)
        .text_color(palette.text_secondary)
        .align_start_for(dir)
        .child(text.to_string())
}

/// A short colored label.
pub(super) fn badge(text: &str, fg: Hsla, bg: Hsla) -> ui::Div {
    div()
        .flex_shrink(0.0)
        .whitespace_nowrap()
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(10.0))
        .bg(bg)
        .text_size(px(11.0))
        .font_weight(ui::FontWeight::MEDIUM)
        .text_color(fg)
        .child(text.to_string())
}

/// A round avatar with initials.
pub(super) fn avatar(initials: &str, palette: MobilePalette) -> ui::Div {
    div()
        .w(px(32.0))
        .h(px(32.0))
        .flex_shrink(0.0)
        .rounded(px(16.0))
        .bg(palette.accent_soft)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .font_weight(ui::FontWeight::SEMIBOLD)
        .text_color(palette.accent)
        .child(initials.to_string())
}

/// The answer below a panel's controls.
pub(super) fn message_line(
    id: &str,
    message: &CollabMessage,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
) -> ui::Div {
    let (fg, bg) = if message.error {
        (palette.danger, palette.danger_soft)
    } else {
        (palette.accent, palette.accent_soft)
    };
    div()
        .relative()
        .w_full()
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(12.0))
        .bg(bg)
        .text_size(px(13.0))
        .text_color(fg)
        .align_start_for(dir)
        .child(a11y_bounds_probe(id.to_string(), a11y_bounds.clone()))
        .child(message.text.clone())
}

/// A plain text paragraph.
pub(super) fn note(text: &str, palette: MobilePalette, dir: Direction) -> ui::Div {
    div()
        .w_full()
        .text_size(px(13.0))
        .text_color(palette.text_secondary)
        .align_start_for(dir)
        .child(text.to_string())
}

/// One segment of a segmented control.
pub(super) struct Segment<'a> {
    pub id: String,
    pub label: &'a str,
    pub selected: bool,
}

/// A segmented control of equal segments.
pub(super) fn segmented(
    segments: Vec<Segment<'_>>,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut track = row_dir(dir)
        .w_full()
        .h(px(36.0))
        .p(px(2.0))
        .rounded(px(10.0))
        .bg(palette.bg_pill);
    for segment in segments {
        let mut pill = div()
            .flex_1()
            .h(px(32.0))
            .rounded(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.0))
            .text_color(if segment.selected {
                palette.text_primary
            } else {
                palette.text_subtle
            })
            .child(segment.label.to_string());
        if segment.selected {
            pill = pill.bg(palette.bg_surface);
        }
        track = track.child(tappable(
            pill,
            segment.id,
            accepts_input && !segment.selected,
            a11y_bounds,
            cx,
        ));
    }
    track
}

/// The element of a sheet body that holds the rows of one panel.
pub(super) fn column() -> ui::Div {
    div().w_full().flex().flex_col().gap(px(10.0))
}
