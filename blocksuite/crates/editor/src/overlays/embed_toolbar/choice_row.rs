use ui::{AnyElement, Context, MouseButton, SharedString, SnapshotId, prelude::*, px};
use ui_kit::menu::{MENU_ICON_SIZE, MenuRowKind, menu_row_box};

use crate::theme::Palette;

use super::{OverlayEvent, OverlayHost, emit_val, icon, menu_row_label_box};

#[allow(clippy::too_many_arguments)]
pub(in crate::overlays) fn choice_row<V: OverlayHost>(
    id: String,
    snap: SnapshotId,
    parent: SnapshotId,
    label: &'static str,
    selected: bool,
    event: OverlayEvent,
    palette: &Palette,
    cx: &Context<V>,
) -> AnyElement {
    menu_row_box(SharedString::from(id), MenuRowKind::Normal, palette)
        .px(px(8.0))
        .gap(px(4.0))
        .whitespace_nowrap()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(emit_val(cx, event))
        .snapshot(snap, Some(parent))
        .snapshot_focused(selected)
        .snapshot_text(label)
        .child(menu_row_label_box(label))
        .when(selected, |row| {
            row.child(icon(
                ui_tokens::icons::DONE.name,
                MENU_ICON_SIZE,
                palette.icon,
            ))
        })
        .into_any_element()
}
