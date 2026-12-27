//! Color rows, icons, and snapshot metadata helpers for the table axis `Background color` submenu.

use blocksuite_editor::i18n::{Key, Locale};
use ui::{AnyElement, Hsla, div, prelude::*, px};

use crate::{PlaygroundView, overlays::MENU_ICON_SIZE, theme::Palette};

pub(super) const SWATCHES: [(Key, &str, &str, &str); 9] = [
    (
        Key::EditorTableAxisMenuColorDefault,
        "default",
        "tbl-bg-Default",
        "var(--affine-v2-table-headerBackground-default)",
    ),
    (
        Key::EditorTableAxisMenuColorBlue,
        "blue",
        "tbl-bg-Blue",
        "var(--affine-v2-table-headerBackground-blue)",
    ),
    (
        Key::EditorTableAxisMenuColorGreen,
        "green",
        "tbl-bg-Green",
        "var(--affine-v2-table-headerBackground-green)",
    ),
    (
        Key::EditorTableAxisMenuColorGrey,
        "grey",
        "tbl-bg-Grey",
        "var(--affine-v2-table-headerBackground-grey)",
    ),
    (
        Key::EditorTableAxisMenuColorOrange,
        "orange",
        "tbl-bg-Orange",
        "var(--affine-v2-table-headerBackground-orange)",
    ),
    (
        Key::EditorTableAxisMenuColorPurple,
        "purple",
        "tbl-bg-Purple",
        "var(--affine-v2-table-headerBackground-purple)",
    ),
    (
        Key::EditorTableAxisMenuColorRed,
        "red",
        "tbl-bg-Red",
        "var(--affine-v2-table-headerBackground-red)",
    ),
    (
        Key::EditorTableAxisMenuColorTeal,
        "teal",
        "tbl-bg-Teal",
        "var(--affine-v2-table-headerBackground-teal)",
    ),
    (
        Key::EditorTableAxisMenuColorYellow,
        "yellow",
        "tbl-bg-Yellow",
        "var(--affine-v2-table-headerBackground-yellow)",
    ),
];

pub(super) fn axis_menu_item_meta(
    snap_id: &ui::SnapshotId,
    selected: bool,
    submenu: bool,
) -> Option<AnyElement> {
    ui_kit::snapshot_meta(snap_id, || ui_kit::SnapshotMeta {
        fit: None,
        states: vec![
            ("selected", ui_kit::SnapshotState::Flag(selected)),
            ("disabled", ui_kit::SnapshotState::Flag(false)),
            ("submenu", ui_kit::SnapshotState::Flag(submenu)),
        ],
    })
}

pub(super) fn axis_non_menu_item_meta(snap_id: &ui::SnapshotId) -> Option<AnyElement> {
    ui_kit::snapshot_meta(snap_id, || ui_kit::SnapshotMeta {
        fit: None,
        states: vec![("menu_item", ui_kit::SnapshotState::Flag(false))],
    })
}

pub(super) fn menu_named_icon(name: &'static str, turn: f32, ink: Hsla) -> AnyElement {
    ui::canvas(
        |_, _, _| (),
        move |bounds, _, win, cx| {
            crate::theme::IconPaint::named(name)
                .rotated(turn)
                .paint(bounds, ink, win, cx);
        },
    )
    .flex_none()
    .w(px(MENU_ICON_SIZE))
    .h(px(MENU_ICON_SIZE))
    .into_any_element()
}

fn text_bg_duotone_icon(fill: Hsla, text_ink: Hsla) -> AnyElement {
    let Some(layers) = crate::theme::icons::icon_layers("TextBackgroundDuotoneIcon") else {
        return div()
            .flex_none()
            .w(px(MENU_ICON_SIZE))
            .h(px(MENU_ICON_SIZE))
            .rounded(px(4.0))
            .bg(fill)
            .into_any_element();
    };
    div()
        .relative()
        .flex_none()
        .w(px(MENU_ICON_SIZE))
        .h(px(MENU_ICON_SIZE))
        .children(
            layers
                .iter()
                .enumerate()
                .map(move |(index, &(key, data, rgb))| {
                    let color = match index {
                        0 => fill,
                        1 => rgb.map_or(text_ink, |value| ui::rgb(value).into()),
                        _ => text_ink,
                    };
                    ui::canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            let _ = window.paint_svg(
                                bounds,
                                key.into(),
                                Some(data.as_bytes()),
                                ui::TransformationMatrix::unit(),
                                color,
                                cx,
                            );
                        },
                    )
                    .absolute()
                    .inset_0()
                }),
        )
        .into_any_element()
}

pub(super) fn table_axis_bg_rows(
    is_row: bool,
    docked: bool,
    inline_bg: bool,
    current_bg: Option<&str>,
    palette: &Palette,
    locale: Locale,
    cx: &ui::Context<PlaygroundView>,
) -> Vec<AnyElement> {
    let parent_snap = if inline_bg {
        ui::snap_id!("overlay.table_toolbar.axis_menu")
    } else {
        ui::snap_id!("overlay.table_toolbar.axis_menu.bg_submenu")
    };
    SWATCHES
        .into_iter()
        .filter_map(|(name, slug, id, key)| {
            let value = (slug != "default").then_some(key);
            let fill = match value {
                Some(key) => palette.theme.css_color(key)?,
                None => palette
                    .theme
                    .css_var("--affine-v2-layer-background-primary")?,
            };
            let is_selected = current_bg == value;
            let label = name.t(locale);
            let row_snap = ui::snap_id!("overlay.table_toolbar.axis_menu.bg_{slug}");
            let sel_snap = ui::snap_id!("overlay.table_toolbar.axis_menu.bg_{slug}.selected");
            let row = ui_kit::menu::menu_row_box(id, ui_kit::menu::MenuRowKind::Normal, palette)
                .w_full()
                .px(px(8.0))
                .on_mouse_down(ui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, win, cx| {
                    if docked {
                        this.capture_table_axis_touch_click(win, cx);
                    }
                    let _ = this.table_set_axis_background(is_row, value, win, cx);
                }))
                .snapshot(row_snap.clone(), Some(parent_snap.clone()))
                .snapshot_text(label)
                .children(axis_menu_item_meta(&row_snap, is_selected, false))
                .child(text_bg_duotone_icon(fill, palette.text_primary))
                .child(div().flex_1().child(label))
                .when(is_selected, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .w(px(MENU_ICON_SIZE))
                            .h(px(MENU_ICON_SIZE))
                            .snapshot(sel_snap.clone(), Some(row_snap.clone()))
                            .children(axis_non_menu_item_meta(&sel_snap))
                            .child(menu_named_icon("DoneIcon", 0.0, palette.brand)),
                    )
                });
            Some(row.into_any_element())
        })
        .collect()
}
