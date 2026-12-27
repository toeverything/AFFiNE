use ui::{AnyElement, Context, FontWeight, MouseButton, div, prelude::*, px};

use crate::{
    block_flow::FlowRect,
    i18n::Key,
    theme::{Palette, TYPOGRAPHY},
};

use super::{layout::SurfaceRefLayout, link_popup, toolbar_separator, *};

impl Overlays {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_surface_ref_bar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        block_id_owned: &str,
        target: Option<(&'static str, String)>,
        geom: &SurfaceRefLayout,
        vp: FlowRect,
        touch: bool,
        desktop_open_menu: bool,
        open_menu_open: bool,
        more_open: bool,
        has_caption: bool,
        split_probe: Option<AnyElement>,
        action: &impl Fn(EmbedToolbarAction) -> OverlayEvent,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let btn = geom.btn;
        let group_gap = geom.group_gap;
        let sep_w = geom.sep_w;
        let open_w = geom.open_w;
        let height = geom.height;
        let action_inner_w = geom.action_inner_w;
        let show_title = geom.show_title;
        let title_max_w = geom.title_max_w;
        let touch_title_w = geom.touch_title_w;
        let inner_w = geom.inner_w;
        let rect = geom.rect;
        let strip_vis_w = geom.strip_vis_w;
        let actions_rect = geom.actions_rect;

        let strip_content_w = if touch { inner_w } else { action_inner_w };
        let scroll_max = (strip_content_w - strip_vis_w).max(0.0);
        let scroll_x = self
            .toolbar_bounds
            .scroll
            .borrow()
            .get("embed")
            .and_then(|cell| cell.get())
            .unwrap_or(if scene.direction.is_rtl() {
                scroll_max
            } else {
                0.0
            })
            .clamp(0.0, scroll_max);
        let btn_y = rect.y + (height - btn) * 0.5;
        let mut cursor_x = if touch {
            actions_rect.x + TOOLBAR_CHROME_BORDER + TOOLBAR_CHROME_PX - scroll_x
        } else {
            actions_rect.x - scroll_x
        };
        let mut title_pill: Option<AnyElement> = None;
        let mut action_groups_els: Vec<Vec<AnyElement>> = Vec::new();
        if let Some((title_icon, title)) = target {
            if show_title {
                let mut title_el = div()
                    .id("embed-tb-title")
                    .min_w(px(TITLE_MIN_PILL_W))
                    .h(px(INNER_BTN_H))
                    .px(px(TITLE_PAD_X))
                    .rounded(px(4.0))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(TITLE_GAP))
                    .bg(inner_surface_bg(palette))
                    .shadow(palette.theme.shadows("--affine-button-shadow").into())
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .block_mouse_except_scroll()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .snapshot(
                        ui::snap_id!("overlay.embed_toolbar.title"),
                        Some(ui::snap_id!("overlay.embed_toolbar")),
                    )
                    .snapshot_text(&title)
                    .child(div().flex_none().flex().items_center().child(icon(
                        title_icon,
                        TITLE_ICON,
                        palette.icon,
                    )));
                if touch {
                    title_el = title_el.flex_none().w(px(touch_title_w));
                } else {
                    title_el.style().max_size.width = Some(px(title_max_w).into());
                    title_el = title_el.flex_shrink(1.0);
                }
                if !title.is_empty()
                    && ((touch && touch_title_w > TITLE_MIN_PILL_W)
                        || (!touch && title_max_w > TITLE_MIN_PILL_W + TITLE_GAP))
                {
                    let mut label = div().min_w(px(0.0)).truncate().child(title);
                    if touch {
                        label = label.flex_1();
                    }
                    title_el = title_el.child(label);
                }
                title_pill = Some(title_el.into_any_element());
            }
            let open_el = if touch {
                link_popup::render_open_doc_single_button(
                    "embed-tb-open",
                    ui::snap_id!("overlay.embed_toolbar.open"),
                    ui::snap_id!("overlay.embed_toolbar"),
                    OpenTarget::Edgeless,
                    scene.locale,
                    false,
                    true,
                    btn,
                    action(EmbedToolbarAction::Open),
                    palette,
                    cx,
                )
            } else if desktop_open_menu {
                let open_ink = if open_menu_open {
                    palette.brand
                } else {
                    palette.icon
                };
                inner_toolbar_button(
                    "embed-tb-open-menu",
                    ui::snap_id!("overlay.embed_toolbar.open_menu_trigger"),
                    Key::EditorOpenDocMenuOpenInEdgeless.t(scene.locale),
                    FlowRect::new(cursor_x, btn_y, open_w, INNER_BTN_H),
                    open_menu_open,
                    open_menu_open,
                    vec![
                        self.toolbar_bounds.measure("embed-tb-open", open_menu_open),
                        chrome_icon(ChromeIcon::OpenInNew, INNER_ICON_SIZE, open_ink),
                        chrome_icon(ChromeIcon::ChevronDown, INNER_ICON_SIZE, open_ink),
                    ],
                    action(EmbedToolbarAction::ToggleOpenMenu),
                    palette,
                    cx,
                )
            } else {
                inner_toolbar_button(
                    "embed-tb-open",
                    ui::snap_id!("overlay.embed_toolbar.open"),
                    Key::EditorOpenDocMenuOpenInEdgeless.t(scene.locale),
                    FlowRect::new(cursor_x, btn_y, open_w, INNER_BTN_H),
                    false,
                    false,
                    vec![chrome_icon(
                        ChromeIcon::OpenInNew,
                        INNER_ICON_SIZE,
                        palette.icon,
                    )],
                    action(EmbedToolbarAction::Open),
                    palette,
                    cx,
                )
            };
            action_groups_els.push(vec![open_el]);
            cursor_x += if touch {
                touch_title_w + open_w + 2.0 * (group_gap + sep_w + group_gap)
            } else {
                open_w + INNER_BTN_GAP
            };
        }
        let copy_el = if touch {
            toolbar_icon_button(
                "embed-tb-copy",
                ui::snap_id!("overlay.embed_toolbar.copy"),
                ui::snap_id!("overlay.embed_toolbar"),
                Key::EditorCommonCopy.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, btn, btn),
                false,
                true,
                icon("CopyIcon", TOOLBAR_CHROME_ICON, palette.icon).into_any_element(),
                action(EmbedToolbarAction::Copy),
                palette,
                cx,
            )
        } else {
            inner_toolbar_button(
                "embed-tb-copy",
                ui::snap_id!("overlay.embed_toolbar.copy"),
                Key::EditorCommonCopy.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, btn, INNER_BTN_H),
                false,
                false,
                vec![icon("CopyIcon", INNER_ICON_SIZE, palette.icon).into_any_element()],
                action(EmbedToolbarAction::Copy),
                palette,
                cx,
            )
        };
        cursor_x += if touch {
            btn + group_gap + sep_w + group_gap
        } else {
            btn + INNER_BTN_GAP
        };
        let cap_ink = if has_caption {
            palette.brand
        } else {
            palette.icon
        };
        let caption_el = if touch {
            toolbar_icon_button(
                "embed-tb-caption",
                ui::snap_id!("overlay.embed_toolbar.caption"),
                ui::snap_id!("overlay.embed_toolbar"),
                Key::EditorCommonCaption.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, btn, btn),
                has_caption,
                true,
                chrome_icon(ChromeIcon::Caption, TOOLBAR_CHROME_ICON, cap_ink),
                action(EmbedToolbarAction::Caption),
                palette,
                cx,
            )
        } else {
            inner_toolbar_button(
                "embed-tb-caption",
                ui::snap_id!("overlay.embed_toolbar.caption"),
                Key::EditorCommonCaption.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, btn, INNER_BTN_H),
                has_caption,
                false,
                vec![chrome_icon(ChromeIcon::Caption, INNER_ICON_SIZE, cap_ink)],
                action(EmbedToolbarAction::Caption),
                palette,
                cx,
            )
        };
        let more_x = if touch {
            actions_rect.right() - TOOLBAR_CHROME_BORDER - TOOLBAR_CHROME_PX - btn
        } else {
            actions_rect.right() - btn
        };
        let more_ink = if more_open {
            palette.brand
        } else {
            palette.icon
        };
        let bar_clip = intersect_flow_rect(actions_rect, vp);
        let more_btn = if touch {
            toolbar_icon_button(
                "embed-tb-more",
                ui::snap_id!("overlay.embed_toolbar.more"),
                ui::snap_id!("overlay.embed_toolbar"),
                Key::EditorCommonMore.t(scene.locale),
                FlowRect::new(more_x, btn_y, btn, btn),
                more_open,
                true,
                chrome_icon(ChromeIcon::MoreVertical, TOOLBAR_CHROME_ICON, more_ink),
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::EmbedMore(
                    block_id_owned.to_string(),
                )),
                palette,
                cx,
            )
        } else {
            inner_toolbar_button(
                "embed-tb-more",
                ui::snap_id!("overlay.embed_toolbar.more"),
                Key::EditorCommonMore.t(scene.locale),
                FlowRect::new(more_x, btn_y, btn, INNER_BTN_H),
                more_open,
                more_open,
                vec![chrome_icon(
                    ChromeIcon::MoreVertical,
                    INNER_ICON_SIZE,
                    more_ink,
                )],
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::EmbedMore(
                    block_id_owned.to_string(),
                )),
                palette,
                cx,
            )
        };
        let more = self.trigger_bounds.probe(
            TriggerKey::ToolbarButton("embed", "embed-tb-more"),
            scene.pane_origin,
            bar_clip,
            more_btn,
        );

        let bar = if touch {
            let mut touch_groups = Vec::new();
            if let Some(pill) = title_pill {
                touch_groups.push(vec![pill]);
            }
            touch_groups.extend(action_groups_els);
            touch_groups.push(vec![copy_el]);
            touch_groups.push(vec![caption_el]);
            let strip = self.scroll_toolbar(
                "embed",
                (strip_vis_w, height - 2.0 * TOOLBAR_CHROME_BORDER),
                inner_w,
                scene.direction.is_rtl(),
                append_toolbar_groups(
                    div().flex().items_center().gap(px(group_gap)),
                    touch_groups,
                    palette,
                ),
                cx,
            );
            toolbar_chrome_container(
                "embed-toolbar",
                rect,
                1.0,
                true,
                ui::snap_id!("overlay.embed_toolbar"),
                palette,
            )
            .child(self.toolbar_bounds.measure("embed", open_menu_open))
            .when_some(split_probe, |el, probe| el.child(probe))
            .gap(px(group_gap))
            .child(strip)
            .child(toolbar_separator(palette))
            .child(more)
        } else {
            let mut desktop_row = div().flex().items_center().gap(px(INNER_BTN_GAP));
            for group in action_groups_els {
                desktop_row = desktop_row.children(group);
            }
            desktop_row = desktop_row.child(copy_el).child(caption_el);
            let strip: AnyElement = if action_inner_w > strip_vis_w {
                self.scroll_toolbar(
                    "embed",
                    (strip_vis_w, height),
                    action_inner_w,
                    scene.direction.is_rtl(),
                    desktop_row,
                    cx,
                )
                .into_any_element()
            } else {
                desktop_row.into_any_element()
            };
            let actions_cluster = div()
                .relative()
                .flex_none()
                .h(px(height))
                .block_mouse_except_scroll()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .items_center()
                .gap(px(INNER_BTN_GAP))
                .child(self.toolbar_bounds.measure("embed", open_menu_open))
                .when_some(split_probe, |el, probe| el.child(probe))
                .child(strip)
                .child(more);
            let container = place(rect)
                .id("embed-toolbar")
                .flex()
                .items_center()
                .snapshot(
                    ui::snap_id!("overlay.embed_toolbar"),
                    Some(ui::snap_id!("root.canvas")),
                );
            let spacer = div()
                .flex_1()
                .when(show_title, |el| el.min_w(px(INNER_INSET)));
            if scene.direction.is_rtl() {
                container
                    .child(actions_cluster)
                    .child(spacer)
                    .when_some(title_pill, |el, pill| el.child(pill))
            } else {
                container
                    .when_some(title_pill, |el, pill| el.child(pill))
                    .child(spacer)
                    .child(actions_cluster)
            }
        };
        bar.into_any_element()
    }
}
