use ui::{
    AnyElement, ClickEvent, Context, MouseButton, SharedString, SnapshotId, div, prelude::*, px,
};

use crate::theme::{Palette, TYPOGRAPHY};

use super::{
    OverlayEvent, OverlayHost, TOOLBAR_CHROME_BTN_RADIUS, TOOLBAR_MENU_ICON, TOOLBAR_MENU_ROW_H,
    emit, icon, menu_row_label_box,
};

#[allow(clippy::too_many_arguments)]
pub(in crate::overlays) fn choice_row<V: OverlayHost>(
    id: String,
    snap: SnapshotId,
    parent: &'static str,
    label: &'static str,
    selected: bool,
    event: OverlayEvent,
    palette: &Palette,
    cx: &Context<V>,
) -> AnyElement {
    let hover = palette.hover;
    div()
        .id(SharedString::from(id))
        .flex_none()
        .h(px(TOOLBAR_MENU_ROW_H))
        .px(px(8.0))
        .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
        .flex()
        .items_center()
        .gap(px(4.0))
        .text_size(px(TYPOGRAPHY.font_sm_px))
        .whitespace_nowrap()
        .text_color(palette.text_primary)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(emit(cx, move |_: &ClickEvent| event.clone()))
        .snapshot(snap, Some(parent))
        .snapshot_focused(selected)
        .snapshot_text(label)
        .child(menu_row_label_box(label))
        .when(selected, |row| {
            row.child(icon(
                ui_tokens::icons::DONE.name,
                TOOLBAR_MENU_ICON,
                palette.icon,
            ))
        })
        .into_any_element()
}
