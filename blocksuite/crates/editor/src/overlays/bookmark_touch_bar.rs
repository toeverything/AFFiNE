//! Bottom-docked touch (and narrow-window) context bar for selected `affine:bookmark` blocks
//! (`overlay.bookmark_toolbar`): a horizontally scrollable strip of `>= 44 pt` buttons with a
//! pinned `Delete`.

use ui::{
    AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, ScrollEvent, SharedString, div,
    prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::Key,
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    BookmarkCardStyle, BookmarkToolbarAction, ChromeIcon, OverlayEvent, OverlayHost, OverlayScene,
    Overlays, POPOVER_BORDER, POPOVER_EDGE_MARGIN, POPOVER_GAP, Placement, TOOLBAR_BUTTON,
    TOOLBAR_PADDING, TOOLBAR_RADIUS, chrome_icon, emit, emit_val, icon, place, place_popover,
};

impl Overlays {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_bookmark_touch_bar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        block_id: &str,
        can_embed: bool,
        current_style: BookmarkCardStyle,
        touch: bool,
        block_world: FlowRect,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        let vp = scene.popover_viewport();
        let pad = TOOLBAR_PADDING;
        let chrome = 2.0 * (pad + POPOVER_BORDER);
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(200.0);
        let hover_bg = palette.hover;
        let danger = palette
            .theme
            .css_var("--affine-error-color")
            .unwrap_or(palette.icon);
        let btn_h = if touch { 44.0_f32 } else { TOOLBAR_BUTTON };
        let icon_w = if touch { 44.0_f32 } else { TOOLBAR_BUTTON };
        let gap = 4.0_f32;
        let sep_slot = 9.0_f32;
        let make_touch_text = |suffix: &'static str,
                               label: &'static str,
                               leading_icon: Option<ChromeIcon>,
                               w: f32,
                               accent: bool,
                               active: bool,
                               action: Option<BookmarkToolbarAction>,
                               cx: &mut Context<V>|
         -> (f32, Box<dyn FnOnce(bool) -> AnyElement>) {
            let text_col = if accent || active {
                palette.brand
            } else {
                palette.text_primary
            };
            let active_bg = palette.brand.opacity(0.14);
            let click_handler = action.map(|act| {
                let ev = OverlayEvent::BookmarkToolbarAction {
                    block_id: block_id.to_string(),
                    action: act,
                };
                emit_val(cx, ev)
            });
            (
                w,
                Box::new(move |fully_visible| {
                    let mut el = div()
                        .id(SharedString::from(format!("bm-tb-{suffix}")))
                        .w(px(w))
                        .h(px(btn_h))
                        .px(px(8.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(leading_icon.is_some(), |el| el.gap(px(4.0)))
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(text_col)
                        .when(active, |el| el.bg(active_bg))
                        .when_some(leading_icon, |el, ic| {
                            el.child(chrome_icon(ic, 14.0, text_col))
                        })
                        .child(label);
                    if let Some(handler) = click_handler {
                        el = el
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(handler);
                    }
                    if fully_visible {
                        el = el
                            .snapshot(
                                ui::snap_id!("overlay.bookmark_toolbar.{suffix}"),
                                Some(ui::snap_id!("overlay.bookmark_toolbar")),
                            )
                            .snapshot_focused(active)
                            .snapshot_text(label);
                    }
                    el.into_any_element()
                }),
            )
        };
        let make_touch_icon = |suffix: &'static str,
                               icon_name: &'static str,
                               active: bool,
                               is_danger: bool,
                               action: BookmarkToolbarAction,
                               cx: &mut Context<V>|
         -> (f32, Box<dyn FnOnce(bool) -> AnyElement>) {
            let ev = OverlayEvent::BookmarkToolbarAction {
                block_id: block_id.to_string(),
                action,
            };
            let click_handler = emit_val(cx, ev);
            let color = if is_danger {
                danger
            } else if active {
                palette.brand
            } else {
                palette.icon
            };
            let active_bg = palette.brand.opacity(0.14);
            (
                icon_w,
                Box::new(move |fully_visible| {
                    let mut el = div()
                        .id(SharedString::from(format!("bm-tb-{suffix}")))
                        .w(px(icon_w))
                        .h(px(btn_h))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .when(active, |el| el.bg(active_bg))
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(click_handler)
                        .child(icon(icon_name, 16.0, color));
                    if fully_visible {
                        el = el
                            .snapshot(
                                ui::snap_id!("overlay.bookmark_toolbar.{suffix}"),
                                Some(ui::snap_id!("overlay.bookmark_toolbar")),
                            )
                            .snapshot_focused(active);
                    }
                    el.into_any_element()
                }),
            )
        };

        let mut items: Vec<(f32, Box<dyn FnOnce(bool) -> AnyElement>)> = vec![
            make_touch_text(
                "open",
                Key::EditorCommonOpen.t(scene.locale),
                Some(ChromeIcon::OpenInNew),
                66.0,
                true,
                false,
                Some(BookmarkToolbarAction::Open),
                cx,
            ),
            make_touch_text(
                "edit",
                Key::EditorCommonEdit.t(scene.locale),
                None,
                46.0,
                false,
                false,
                Some(BookmarkToolbarAction::Edit),
                cx,
            ),
            make_touch_text(
                "inline",
                Key::EditorBookmarkToolbarInline.t(scene.locale),
                None,
                52.0,
                false,
                false,
                Some(BookmarkToolbarAction::ConvertToInline),
                cx,
            ),
            make_touch_text(
                "card",
                Key::EditorBookmarkToolbarCard.t(scene.locale),
                None,
                48.0,
                false,
                true,
                None,
                cx,
            ),
        ];
        if can_embed {
            items.push(make_touch_text(
                "embed",
                Key::EditorBookmarkToolbarEmbed.t(scene.locale),
                None,
                58.0,
                false,
                false,
                Some(BookmarkToolbarAction::ConvertToEmbed),
                cx,
            ));
        }
        items.push(make_touch_text(
            "style",
            current_style.label().t(scene.locale),
            None,
            68.0,
            false,
            false,
            Some(BookmarkToolbarAction::SetStyle(
                current_style.next_in_page(),
            )),
            cx,
        ));
        items.push(make_touch_icon(
            "caption",
            "CaptionIcon",
            false,
            false,
            BookmarkToolbarAction::Caption,
            cx,
        ));
        items.push(make_touch_icon(
            "copy",
            "CopyIcon",
            false,
            false,
            BookmarkToolbarAction::Copy,
            cx,
        ));
        items.push(make_touch_icon(
            "duplicate",
            "DuplicateIcon",
            false,
            false,
            BookmarkToolbarAction::Duplicate,
            cx,
        ));

        let content_w: f32 =
            items.iter().map(|(w, _)| *w).sum::<f32>() + (items.len() - 1) as f32 * gap;
        let pinned_right_w = sep_slot + icon_w + 2.0 * gap;
        let width = (content_w + pinned_right_w + chrome).min(max_w).round();
        let height = (btn_h + chrome).round();
        let avail_w = (width - chrome - pinned_right_w).max(icon_w);
        let max_scroll = (content_w - avail_w).max(0.0).ceil();
        let scroll_key = format!("bm:{block_id}");
        let scroll_x = self.sync_touch_bar_scroll(&scroll_key, max_scroll);

        let rect = if touch {
            super::helpers::place_touch_docked_toolbar(vp, width, height)
        } else {
            place_popover(
                scene.world_to_screen(&block_world),
                (width, height),
                vp,
                Placement::Above,
                POPOVER_GAP,
                POPOVER_EDGE_MARGIN,
            )
            .rect
        };
        self.bookmark_toolbar_rect = Some(rect);

        let strip = Self::build_touch_scroll_strip(avail_w, btn_h, gap, scroll_x, palette, items);
        let del_btn = make_touch_icon(
            "delete",
            "DeleteIcon",
            false,
            true,
            BookmarkToolbarAction::Delete,
            cx,
        )
        .1(true);

        let root = place(rect)
            .id("bookmark-toolbar")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(|_: &MouseDownEvent, _, _| {})
            .on_scroll(emit(cx, move |event: &ScrollEvent| {
                let (dx, dy) = crate::scroll::wheel_delta(event, rect.h);
                OverlayEvent::TouchContextBarScroll(crate::scroll::dominant_axis_delta(dx, dy))
            }))
            .p(px(pad))
            .rounded(px(TOOLBAR_RADIUS))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .flex()
            .items_center()
            .gap(px(gap))
            .snapshot(
                ui::snap_id!("overlay.bookmark_toolbar"),
                Some(ui::snap_id!("root.canvas")),
            )
            .child(strip)
            .child(
                div()
                    .flex_none()
                    .w(px(sep_slot))
                    .h(px(btn_h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().w(px(1.0)).h(px(16.0)).bg(palette.divider)),
            )
            .child(del_btn);
        vec![root.into_any_element()]
    }
}
