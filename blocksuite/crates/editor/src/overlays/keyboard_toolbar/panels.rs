//! Painting for the docked tool panels of `KeyboardToolbar`: the `+` insert panel,
//! `Turn into`, and the `Highlight` swatches. All three use the `0.27.5` four-column
//! grid of `keyboardToolPanelStyles` and paint only the rows inside the viewport.

use ui::{ClickEvent, Context, FontWeight, div, prelude::*, px};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    overlays::{OverlayEvent, OverlayHost, Overlays, paint_page::emit},
    theme::Palette,
};

use super::{
    DocTargetTile, HighlightColor, KeyboardToolbarAction, KeyboardToolbarPanel,
    TURN_INTO_PANEL_ITEMS,
    config::{ToolPanelTile, panel_layout as layout},
    more_tool_groups,
    render::toolbar_icon,
};

/// The scrolled list that groups are painted into.
struct PanelList<'b> {
    list: ui::Div,
    inner_w: f32,
    list_h: f32,
    tile_w: f32,
    scroll: f32,
    cursor_y: f32,
    overlays: &'b Overlays,
}

impl PanelList<'_> {
    /// Whether a band from `top` to `top + h` (in list coordinates) is fully visible.
    fn fully_visible(&self, top: f32, h: f32) -> bool {
        top >= 0.0 && top + h <= self.list_h
    }

    fn intersects(&self, top: f32, h: f32) -> bool {
        top + h > 0.0 && top < self.list_h
    }
}

impl Overlays {
    pub(super) fn render_tool_panel<V: OverlayHost>(
        &self,
        panel: KeyboardToolbarPanel,
        rect: FlowRect,
        targets: &[DocTargetTile],
        palette: &Palette,
        locale: Locale,
        cx: &mut Context<V>,
    ) -> ui::Stateful<ui::Div> {
        let safe_bottom = self.keyboard_toolbar.safe_bottom;
        let (inner_w, list_h) = layout::list_size(rect.w, rect.h, safe_bottom);
        let mut list = PanelList {
            list: div()
                .relative()
                .flex_none()
                .w(px(inner_w))
                .h(px(list_h))
                .overflow_hidden(),
            inner_w,
            list_h,
            tile_w: layout::tile_width(inner_w),
            scroll: self.keyboard_toolbar.panel_scroll.max(0.0),
            cursor_y: 0.0,
            overlays: self,
        };
        let can_pick_images = self.keyboard_toolbar.capabilities.can_pick_images;
        match panel {
            KeyboardToolbarPanel::More => {
                for (group, tiles) in more_tool_groups(
                    targets,
                    can_pick_images,
                    self.keyboard_toolbar.capabilities.can_pick_attachments,
                    self.database_readonly,
                    locale,
                ) {
                    let title = group.name.t(locale);
                    paint_group(&mut list, group.id, title, tiles, palette, cx);
                }
            }
            KeyboardToolbarPanel::TurnInto => {
                let tiles = TURN_INTO_PANEL_ITEMS
                    .iter()
                    .filter(|i| i.is_visible_for(can_pick_images))
                    .map(|item| ToolPanelTile::of(item, locale));
                let title = Key::EditorKeyboardToolbarTurnInto.t(locale);
                paint_group(&mut list, "turn_into", title, tiles, palette, cx);
            }
            KeyboardToolbarPanel::Highlight => {
                let groups: [(_, _, fn(HighlightColor) -> KeyboardToolbarAction); 2] = [
                    (
                        "color",
                        Key::EditorKeyboardToolbarHighlightColor,
                        KeyboardToolbarAction::SetTextColor,
                    ),
                    (
                        "background",
                        Key::EditorKeyboardToolbarHighlightBackground,
                        KeyboardToolbarAction::SetBgColor,
                    ),
                ];
                for (group_id, title, action) in groups {
                    let icon = if group_id == "color" {
                        "TextColorIcon"
                    } else {
                        "TextBackgroundDuotoneIcon"
                    };
                    let tiles = HighlightColor::ALL.into_iter().map(|color| ToolPanelTile {
                        id: color.id(),
                        name: color.label().t(locale).into(),
                        icon,
                        action: action(color),
                    });
                    paint_group(&mut list, group_id, title.t(locale), tiles, palette, cx);
                }
            }
        }
        let PanelList {
            list: mut body,
            cursor_y: content_h,
            scroll,
            ..
        } = list;
        if content_h > list_h {
            let thumb_h = (list_h * list_h / content_h).max(24.0).round();
            let max_scroll = (content_h - list_h).max(1.0);
            let thumb_top = ((list_h - thumb_h) * (scroll / max_scroll).clamp(0.0, 1.0)).round();
            body = body.child(
                div()
                    .absolute()
                    .left(px(inner_w - 3.0))
                    .top(px(thumb_top))
                    .w(px(3.0))
                    .h(px(thumb_h))
                    .rounded(px(1.5))
                    .bg(palette.text_secondary.opacity(0.35)),
            );
        }

        div()
            .id("keyboard-tool-panel")
            .flex_none()
            .w(px(rect.w))
            .h(px(rect.h))
            .pt(px(layout::PAD_TOP))
            .pr(px(layout::PAD_RIGHT))
            .pb(px(layout::PAD_BOTTOM + safe_bottom))
            .pl(px(layout::PAD_LEFT))
            .bg(palette.background)
            .border_1()
            .border_color(palette.border)
            .overflow_hidden()
            .occlude()
            .on_scroll(emit(cx, |ev: &ui::ScrollEvent| {
                OverlayEvent::KeyboardToolbarPanelScroll(f32::from(
                    ev.delta.pixel_delta(px(20.0)).y,
                ))
            }))
            .snapshot(
                ui::snap_id!("overlay.keyboard_toolbar.panel"),
                Some(ui::snap_id!("root.canvas")),
            )
            .child(body)
    }
}

/// Paint one group header and its grid at the list cursor, then move the cursor past it.
fn paint_group<'a, V: OverlayHost>(
    list: &mut PanelList<'_>,
    group_id: &'static str,
    title: &'static str,
    tiles: impl Iterator<Item = ToolPanelTile<'a>>,
    palette: &Palette,
    cx: &mut Context<V>,
) {
    if list.cursor_y > 0.0 {
        list.cursor_y += layout::GROUP_GAP;
    }
    let header_top = list.cursor_y - list.scroll;
    let mut body = std::mem::replace(&mut list.list, div());
    if list.intersects(header_top, layout::HEADER_HEIGHT) {
        body = body.child(
            div()
                .absolute()
                .left(px(0.0))
                .top(px(header_top))
                .w(px(list.inner_w))
                .h(px(layout::HEADER_HEIGHT))
                .flex()
                .items_center()
                .text_size(px(layout::HEADER_FONT))
                .line_height(px(layout::HEADER_HEIGHT))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_secondary)
                .when(
                    list.fully_visible(header_top, layout::HEADER_HEIGHT),
                    |header| {
                        header
                            .snapshot(
                                ui::snap_id!("overlay.keyboard_toolbar.group.{group_id}"),
                                Some(ui::snap_id!("overlay.keyboard_toolbar.panel")),
                            )
                            .snapshot_text(title)
                    },
                )
                .child(title),
        );
    }
    let rows_top = header_top + layout::HEADER_HEIGHT + layout::HEADER_GAP;
    let mut count = 0;
    for (index, tile) in tiles.enumerate() {
        count = index + 1;
        let (x, y) = layout::item_offset(index, list.tile_w);
        let top = rows_top + y;
        if !list.intersects(top, layout::ITEM_HEIGHT) {
            continue;
        }
        let rect = FlowRect::new(x, top, list.tile_w, layout::ITEM_HEIGHT);
        let snapshot = list.fully_visible(top, layout::ITEM_HEIGHT);
        let disabled = list
            .overlays
            .is_keyboard_toolbar_action_disabled(tile.action);
        body = body.child(panel_tile(
            group_id, index, tile, rect, disabled, snapshot, palette, cx,
        ));
    }
    list.list = body;
    list.cursor_y += layout::group_height(count);
}

/// One grid item: a `64px` button with a `32px` glyph over a `13px` label.
#[allow(clippy::too_many_arguments)]
fn panel_tile<V: OverlayHost>(
    group_id: &'static str,
    index: usize,
    tile: ToolPanelTile<'_>,
    rect: FlowRect,
    disabled: bool,
    record_snapshot: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let action = tile.action;
    let (ink, accent) = tile_colors(action, palette);
    let swatch = matches!(
        action,
        KeyboardToolbarAction::SetTextColor(_) | KeyboardToolbarAction::SetBgColor(_)
    );
    let glyph = toolbar_icon(tile.icon, layout::ICON_SIZE, ink, accent);
    let hover = palette.hover;
    let mut tile_el = div()
        .id((group_id, index))
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w))
        .h(px(rect.h))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(layout::LABEL_GAP))
        .when(record_snapshot, |el| {
            el.snapshot(
                ui::snap_id!("overlay.keyboard_toolbar.panel.{group_id}.{}", tile.id),
                Some(ui::snap_id!("overlay.keyboard_toolbar.panel")),
            )
            .snapshot_text(tile.name.clone())
        });
    if disabled {
        tile_el = tile_el.opacity(0.35);
    } else {
        tile_el = tile_el
            .cursor_pointer()
            .on_click(emit(cx, move |_: &ClickEvent| {
                OverlayEvent::KeyboardToolbar(action)
            }));
    }
    tile_el
        .child(
            div()
                .w(px(rect.w))
                .h(px(layout::BUTTON_HEIGHT))
                .rounded(px(layout::BUTTON_RADIUS))
                .bg(palette.background_secondary)
                .when(swatch, |el| el.border_1().border_color(palette.border))
                .when(!disabled, |el| el.hover(move |style| style.bg(hover)))
                .flex()
                .items_center()
                .justify_center()
                .child(glyph),
        )
        .child(
            div()
                .w(px(rect.w))
                .h(px(layout::LABEL_HEIGHT))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(layout::LABEL_FONT))
                .line_height(px(layout::LABEL_HEIGHT))
                .text_color(palette.text_secondary)
                .flex()
                .justify_center()
                .child(div().min_w(px(0.0)).truncate().child(tile.name)),
        )
}

fn tile_colors(action: KeyboardToolbarAction, palette: &Palette) -> (ui::Hsla, Option<ui::Hsla>) {
    let css = |var: Option<&str>| var.and_then(|value| palette.theme.css_color(value));
    match action {
        KeyboardToolbarAction::SetBgColor(color) => (
            palette.text_primary,
            css(color.bg_css_var().or(HighlightColor::Orange.bg_css_var())),
        ),
        KeyboardToolbarAction::SetTextColor(color) => (
            palette
                .theme
                .css_color("var(--affine-v2-icon-primary)")
                .unwrap_or(palette.icon),
            css(color.fg_css_var().or(HighlightColor::Orange.fg_css_var())),
        ),
        _ => (palette.icon, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::PlaygroundTheme;

    #[test]
    fn highlight_swatches_keep_the_letter_neutral_and_accent_different_layers() {
        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let palette = Palette::new(theme);
            for (selected, shown) in [
                (HighlightColor::Default, HighlightColor::Orange),
                (HighlightColor::Blue, HighlightColor::Blue),
            ] {
                let (letter, underline) =
                    tile_colors(KeyboardToolbarAction::SetTextColor(selected), &palette);
                let (background_letter, fill) =
                    tile_colors(KeyboardToolbarAction::SetBgColor(selected), &palette);
                assert_eq!(
                    Some(letter),
                    theme.css_color("var(--affine-v2-icon-primary)")
                );
                assert_eq!(background_letter, palette.text_primary);
                assert_eq!(underline, theme.css_color(shown.fg_css_var().unwrap()));
                assert_eq!(fill, theme.css_color(shown.bg_css_var().unwrap()));
                assert_ne!(underline, fill);
            }
        }
    }
}
