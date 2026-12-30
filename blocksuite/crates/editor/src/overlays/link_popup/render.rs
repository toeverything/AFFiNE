use ui::{AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, div, prelude::*, px};

use crate::{
    block_flow::FlowRect,
    i18n::Key,
    theme::{Palette, TYPOGRAPHY},
};

use super::*;

impl Overlays {
    pub(in crate::overlays) fn render_link_popup<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        if self.link_popup.is_none()
            || self.open_toolbar().is_some()
            || self.slash_menu().is_some()
            || self.linked_doc_menu().is_some()
            || self.linked_doc_date_picker().is_some()
            || self.active_text_field().is_some()
        {
            return Vec::new();
        }
        let is_ref_target = self
            .link_popup
            .as_ref()
            .is_some_and(|p| matches!(p.target, LinkPopupTarget::Reference { .. }));
        let show_open_split = is_ref_target && desktop_open_menu_active(self, scene);
        let raw_view_open = self.block_submenu == Some(BlockToolbarSubmenu::LinkPopupView);
        if !raw_view_open || !show_open_split {
            clear_link_open_menu(self);
        }
        let open_menu_open = show_open_split && raw_view_open && link_open_menu_flag(self);
        let view_open = raw_view_open && !open_menu_open;
        let more_open = self.block_submenu == Some(BlockToolbarSubmenu::LinkPopupMore);
        let (_, allow_split, _) = desktop_open_items_available(self, scene);
        let target_mode = open_menu::reference_target_mode_from_scene(self, scene);
        let ref_same_doc = self
            .link_popup
            .as_ref()
            .and_then(|p| match &p.target {
                LinkPopupTarget::Reference { page_id, .. } => {
                    Some(is_same_open_doc(scene, page_id, target_mode.as_deref()))
                }
                LinkPopupTarget::Link { .. } => None,
            })
            .unwrap_or(false);
        let open_menu_panel = if open_menu_open {
            self.link_popup
                .as_ref()
                .map(|p| p.presence.progress(now_ms))
        } else {
            None
        };
        let live_anchor = self
            .link_popup
            .as_ref()
            .and_then(|p| live_link_popup_anchor_world(scene.layout, &p.target, p.anchor_utf16));
        let precomputed = self
            .link_popup
            .as_ref()
            .zip(live_anchor)
            .map(|(p, anchor_world)| {
                let label_text = p.target.display_label_cow(scene.locale).into_owned();
                let desired_label_w = Self::link_popup_label_width(&label_text);
                let (placed_rect, label_w, content_width) = Self::link_popup_layout(
                    show_open_split,
                    p,
                    anchor_world,
                    scene,
                    desired_label_w,
                );
                (
                    anchor_world,
                    label_text,
                    label_w,
                    placed_rect,
                    content_width,
                )
            });
        let precomputed_rect = precomputed.as_ref().map(|(_, _, _, rect, _)| *rect);
        let open_menu_btn_measure = self
            .toolbar_bounds
            .measure("link-popup-open-menu", open_menu_open);
        let view_btn_measure = self.toolbar_bounds.measure("link-popup-view", view_open);
        let link_bar_measure = self
            .toolbar_bounds
            .measure("link", view_open || more_open || open_menu_open);
        let more_btn_measure = self.toolbar_bounds.measure("link-popup-more", more_open);
        let view_anchor = if view_open {
            precomputed_rect.map(|rect| {
                self.toolbar_bounds.anchor(
                    "link",
                    "link-popup-view",
                    rect,
                    TOOLBAR_MENU_MIN_W,
                    scene.direction,
                )
            })
        } else {
            None
        };
        let more_anchor = if more_open {
            precomputed_rect.map(|rect| {
                self.toolbar_bounds.anchor(
                    "link",
                    "link-popup-more",
                    rect,
                    TOOLBAR_MENU_MIN_W,
                    scene.direction,
                )
            })
        } else {
            None
        };
        let open_dropdown_built = if let Some(raw_progress) = open_menu_panel
            && let Some(rect) = precomputed_rect
            && self
                .link_popup
                .as_ref()
                .is_some_and(|popup_ref| !popup_ref.presence.closing)
        {
            Some(open_menu::build_link_popup_open_dropdown(
                self,
                scene,
                rect,
                raw_progress,
                ref_same_doc,
                palette,
                cx,
            ))
        } else {
            None
        };
        let split_probe = open_menu_open.then(|| viewport_split_probe(self, allow_split));

        let Some((anchor_world, label_text, label_w, placed_rect, content_width)) = precomputed
        else {
            self.dismiss_link_popup_immediately();
            return Vec::new();
        };
        if !scene.anchor_visible(&anchor_world) {
            self.dismiss_link_popup_immediately();
            return Vec::new();
        }
        let Some(popup) = self.link_popup.as_mut() else {
            return Vec::new();
        };
        popup.rect = None;
        popup.submenu_rect = None;
        let progress = popup.presence.progress(now_ms);
        if popup.presence.closing && progress <= 0.0 {
            return Vec::new();
        }
        let interactive = !popup.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        let touch = scene.form_factor != crate::block_flow::FormFactor::Desktop;
        let vp = scene.popover_viewport();
        let is_ref = matches!(popup.target, LinkPopupTarget::Reference { .. });
        let show_view = !touch
            && match &popup.target {
                LinkPopupTarget::Link { .. } => true,
                LinkPopupTarget::Reference { can_convert, .. } => *can_convert,
            };
        let can_embed = interactive
            && !scene.page_readonly
            && view_open
            && match &popup.target {
                LinkPopupTarget::Link { url, .. } => embed_view_kind_for_url(url).is_some(),
                LinkPopupTarget::Reference { can_embed, .. } => *can_embed,
            };
        popup.rect = Some(placed_rect);

        let btn = TOOLBAR_CHROME_BTN;
        let group_gap = TOOLBAR_CHROME_GAP;
        let sep_w = TOOLBAR_SEP_SLOT;
        let hover_bg = palette.hover;
        let mut cursor_x = placed_rect.x + TOOLBAR_CHROME_BORDER + TOOLBAR_CHROME_PX;
        let btn_y = placed_rect.y + (TOOLBAR_CHROME_HEIGHT - btn) * 0.5;
        let mut groups: Vec<Vec<AnyElement>> = Vec::new();

        if show_open_split {
            groups.push(vec![render_open_doc_split_button(
                "link-popup-open-doc",
                "link-popup-open-menu",
                ui::snap_id!("overlay.link_popup.open_doc"),
                ui::snap_id!("overlay.link_popup.open_menu"),
                ui::snap_id!("overlay.link_popup"),
                OpenTarget::Doc,
                scene.locale,
                ref_same_doc,
                open_menu_open,
                interactive,
                btn,
                OverlayEvent::LinkPopupAction(LinkPopupAction::Open),
                OverlayEvent::LinkPopupAction(LinkPopupAction::ToggleOpenMenu),
                open_menu_btn_measure,
                palette,
                cx,
            )]);
            cursor_x += OpenTarget::Doc.split_width() + group_gap + sep_w + group_gap;
        }

        let mut preview = div()
            .id("link-popup-open")
            .flex_none()
            .w(px(label_w))
            .h(px(btn))
            .px(px(6.0))
            .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
            .overflow_hidden()
            .flex()
            .items_center()
            .text_size(px(TYPOGRAPHY.font_sm_px))
            .text_color(if is_ref {
                palette.text_primary
            } else {
                chrome_link_color(palette)
            })
            .snapshot(
                ui::snap_id!("overlay.link_popup.open"),
                Some(ui::snap_id!("overlay.link_popup")),
            )
            .snapshot_text(&label_text)
            .child(div().w_full().truncate().child(label_text));
        if interactive {
            preview = preview
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit_val(
                    cx,
                    OverlayEvent::LinkPopupAction(LinkPopupAction::Open),
                ));
        }
        cursor_x += label_w + group_gap + sep_w + group_gap;
        groups.push(vec![preview.into_any_element()]);

        if scene.page_readonly {
            groups.push(vec![toolbar_icon_button(
                "link-popup-copy",
                ui::snap_id!("overlay.link_popup.copy"),
                ui::snap_id!("overlay.link_popup"),
                Key::EditorCommonCopyLink.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, btn, btn),
                false,
                interactive,
                icon("CopyIcon", TOOLBAR_CHROME_ICON, palette.icon).into_any_element(),
                OverlayEvent::LinkPopupAction(LinkPopupAction::Copy),
                palette,
                cx,
            )]);
        } else {
            let mut g_actions = vec![toolbar_icon_button(
                "link-popup-copy",
                ui::snap_id!("overlay.link_popup.copy"),
                ui::snap_id!("overlay.link_popup"),
                Key::EditorCommonCopyLink.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, btn, btn),
                false,
                interactive,
                icon("CopyIcon", TOOLBAR_CHROME_ICON, palette.icon).into_any_element(),
                OverlayEvent::LinkPopupAction(LinkPopupAction::Copy),
                palette,
                cx,
            )];
            cursor_x += btn + 4.0;
            if is_ref {
                g_actions.push(toolbar_icon_button(
                    "link-popup-alias",
                    ui::snap_id!("overlay.link_popup.alias"),
                    ui::snap_id!("overlay.link_popup"),
                    Key::EditorLinkPopupEditDescription.t(scene.locale),
                    FlowRect::new(cursor_x, btn_y, btn, btn),
                    false,
                    interactive,
                    chrome_icon(ChromeIcon::Edit, TOOLBAR_CHROME_ICON, palette.icon),
                    OverlayEvent::LinkPopupAction(LinkPopupAction::EditAlias),
                    palette,
                    cx,
                ));
            } else {
                g_actions.push(toolbar_icon_button(
                    "link-popup-edit",
                    ui::snap_id!("overlay.link_popup.edit"),
                    ui::snap_id!("overlay.link_popup"),
                    Key::EditorLinkPopupEditDescription.t(scene.locale),
                    FlowRect::new(cursor_x, btn_y, btn, btn),
                    false,
                    interactive,
                    chrome_icon(ChromeIcon::Edit, TOOLBAR_CHROME_ICON, palette.icon),
                    OverlayEvent::LinkPopupAction(LinkPopupAction::Edit),
                    palette,
                    cx,
                ));
            }
            groups.push(g_actions);
            cursor_x += btn + group_gap + sep_w + group_gap;

            if show_view {
                let view_ink = if view_open {
                    palette.brand
                } else {
                    palette.text_primary
                };
                let mut view_btn = div()
                    .id("link-popup-view")
                    .relative()
                    .child(view_btn_measure)
                    .flex_none()
                    .w(px(92.0))
                    .h(px(btn))
                    .px(px(6.0))
                    .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(view_ink)
                    .snapshot(
                        ui::snap_id!("overlay.link_popup.view"),
                        Some(ui::snap_id!("overlay.link_popup")),
                    )
                    .snapshot_focused(view_open)
                    .snapshot_text(Key::EditorCommonInlineView.t(scene.locale))
                    .child(Key::EditorCommonInlineView.t(scene.locale))
                    .child(chrome_icon(ChromeIcon::ChevronDown, 12.0, view_ink));
                if interactive {
                    let ev = if open_menu_open {
                        OverlayEvent::LinkPopupAction(LinkPopupAction::SwitchToViewMenu)
                    } else {
                        OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::LinkPopupView)
                    };
                    view_btn = view_btn
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(emit_val(cx, ev));
                }
                groups.push(vec![view_btn.into_any_element()]);
            }

            let more_ink = if more_open {
                palette.brand
            } else {
                palette.icon
            };
            let more_btn = toolbar_icon_button(
                "link-popup-more",
                ui::snap_id!("overlay.link_popup.more"),
                ui::snap_id!("overlay.link_popup"),
                Key::EditorCommonMore.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, btn, btn),
                more_open,
                interactive,
                chrome_icon(ChromeIcon::MoreVertical, TOOLBAR_CHROME_ICON, more_ink),
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::LinkPopupMore),
                palette,
                cx,
            );
            groups.push(vec![
                div()
                    .relative()
                    .flex_none()
                    .child(more_btn)
                    .child(more_btn_measure)
                    .into_any_element(),
            ]);
        }

        let mut submenu_panel = None;
        if let Some((menu_rect, panel)) = open_dropdown_built {
            popup.submenu_rect = Some(menu_rect);
            submenu_panel = Some(panel);
        } else if interactive && !scene.page_readonly && view_open {
            let mut rows: Vec<(&str, &str, bool, Option<LinkPopupAction>)> = vec![
                (
                    "inline",
                    Key::EditorCommonInlineView.t(scene.locale),
                    true,
                    None,
                ),
                (
                    "card",
                    Key::EditorCommonCardView.t(scene.locale),
                    false,
                    Some(LinkPopupAction::ConvertToCard),
                ),
            ];
            if can_embed {
                rows.push((
                    "embed",
                    Key::EditorCommonEmbedView.t(scene.locale),
                    false,
                    Some(LinkPopupAction::ConvertToEmbed),
                ));
            }
            let menu_h = (2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER)
                + rows.len() as f32 * MENU_ROW_HEIGHT)
                .round();
            let menu_placed = place_popover(
                view_anchor.unwrap_or(placed_rect),
                (TOOLBAR_MENU_MIN_W, menu_h),
                vp,
                Placement::BelowStart,
                4.0,
                POPOVER_EDGE_MARGIN,
            );
            popup.submenu_rect = Some(menu_placed.rect);
            let mut panel = toolbar_dropdown_panel(
                "link-popup-view-menu",
                menu_placed.rect,
                progress,
                interactive,
                ui::snap_id!("overlay.link_popup.view_menu"),
                ui::snap_id!("overlay.link_popup"),
                palette,
            );
            for (suffix, label, selected, act) in rows {
                let ev = match act {
                    Some(action) => OverlayEvent::LinkPopupAction(action),
                    None => OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::LinkPopupView),
                };
                panel = panel.child(choice_row(
                    format!("link-popup-view-{suffix}"),
                    ui::snap_id!("overlay.link_popup.{suffix}"),
                    ui::snap_id!("overlay.link_popup.view_menu"),
                    label,
                    selected,
                    ev,
                    palette,
                    cx,
                ));
            }
            submenu_panel = Some(panel.into_any_element());
        } else if interactive && !scene.page_readonly && more_open {
            let menu_h = (2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER) + MENU_ROW_HEIGHT).round();
            let menu_placed = place_popover(
                more_anchor.unwrap_or(placed_rect),
                (TOOLBAR_MENU_MIN_W, menu_h),
                vp,
                Placement::BelowStart,
                4.0,
                POPOVER_EDGE_MARGIN,
            );
            popup.submenu_rect = Some(menu_placed.rect);
            let unlink_label = if is_ref {
                Key::EditorCommonDelete
            } else {
                Key::EditorCommonRemoveLink
            }
            .t(scene.locale);
            let panel = toolbar_dropdown_panel(
                "link-popup-more-menu",
                menu_placed.rect,
                progress,
                interactive,
                ui::snap_id!("overlay.link_popup.more_menu"),
                ui::snap_id!("overlay.link_popup"),
                palette,
            )
            .child(toolbar_menu_row(
                "link-popup-unlink",
                ui::snap_id!("overlay.link_popup.unlink"),
                ui::snap_id!("overlay.link_popup.more_menu"),
                unlink_label,
                toolbar_menu_icon(
                    if is_ref {
                        &ui_tokens::icons::DELETE
                    } else {
                        &ui_tokens::icons::UNLINK
                    },
                    MenuActionVariant::Destructive,
                    palette,
                ),
                false,
                MenuActionVariant::Destructive,
                interactive,
                OverlayEvent::LinkPopupAction(LinkPopupAction::Unlink),
                palette,
                cx,
            ));
            submenu_panel = Some(panel.into_any_element());
        }
        let submenu_rect = popup
            .submenu_rect
            .map(|rect| OverlayScene::rect_to_window(rect, scene.pane_origin));
        let available =
            (placed_rect.w - 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER)).max(1.0);
        let strip = self.scroll_toolbar(
            "link",
            (available, TOOLBAR_CHROME_HEIGHT),
            content_width,
            scene.direction.is_rtl(),
            append_toolbar_groups(
                div().flex().items_center().gap(px(group_gap)),
                groups,
                palette,
            ),
            cx,
        );
        let mut root = toolbar_chrome_container(
            "link-popup",
            placed_rect,
            progress,
            interactive,
            ui::snap_id!("overlay.link_popup"),
            palette,
        )
        .child(link_bar_measure)
        .when_some(split_probe, |el, probe| el.child(probe))
        .child(strip);
        if interactive {
            root = root.on_mouse_down_out(cx.listener(
                move |view, ev: &MouseDownEvent, window, cx| {
                    let (x, y) = (f32::from(ev.position.x), f32::from(ev.position.y));
                    if submenu_rect.is_some_and(|r| r.contains(x, y)) {
                        return;
                    }
                    view.dispatch_overlay(OverlayEvent::CloseLinkPopup, window, cx);
                },
            ));
        }
        let mut out = vec![root.into_any_element()];
        out.extend(submenu_panel);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_flow::{FlowLayout, FlowStats, FormFactor, PageGeometry};
    use crate::theme::{PlaygroundTheme, register_bundled_fonts};
    use blocksuite_playground_doc::read::PageSnapshot;
    use std::collections::BTreeSet;
    use ui::{
        Application, Bounds, Direction, HeadlessPlatform, Pixels, Point, Window, WindowBounds,
        WindowOptions, point, size,
    };

    struct TestHost {
        submenu: BlockToolbarSubmenu,
        target: LinkPopupTarget,
        expected_rect: Option<FlowRect>,
        actual_rect: Option<FlowRect>,
        actual_submenu_rect: Option<FlowRect>,
        expected_submenu_rect: Option<FlowRect>,
    }

    impl OverlayHost for TestHost {
        fn overlay_pane_origin(&self) -> Point<Pixels> {
            point(px(0.0), px(0.0))
        }
        fn code_toolbar_target_is_current(&self, _: u64, _: &str, _: &str) -> bool {
            false
        }
        fn callout_picker_target_is_current(&self, _: (u64, u64), _: &str, _: &str) -> bool {
            false
        }
        fn code_menu_target_is_current(&self, _: u64, _: &str, _: &str, _: u64) -> bool {
            false
        }
        fn code_menu_source(&self, _: u64, _: &str, _: &str) -> Option<(&str, &str)> {
            None
        }
        fn dispatch_overlay(&mut self, _: OverlayEvent, _: &mut Window, _: &mut Context<Self>) {}
        fn block_url(&self, _: &str, _: &str) -> String {
            String::new()
        }
    }

    impl Render for TestHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let snapshot = PageSnapshot {
                doc_id: "doc".into(),
                surface_ref_registration: Default::default(),
                root: None,
                detached: Vec::new(),
                lookup: Default::default(),
            };
            let layout = std::rc::Rc::new(FlowLayout {
                blocks: vec![crate::block_flow::FlowBlock {
                    block_id: self.target.block_id().to_string(),
                    is_title_block: false,
                    x: 220.0,
                    y: 240.0,
                    has_gutter_chevron: false,
                    args: Default::default(),
                    body: std::rc::Rc::new(crate::block_flow::BlockBody::test_paragraph(
                        80.0, 22.0,
                    )),
                }],
                width: 400.0,
                height: 800.0,
                direction: Direction::Ltr,
                stats: FlowStats::default(),
                lookup: Default::default(),
            });
            let local_collapsed = BTreeSet::new();
            let scene = OverlayScene {
                snapshot: &snapshot,
                surface_ref_owner: None,
                layout: &layout,
                geometry: PageGeometry {
                    viewport_width: 1280.0,
                    side_padding: 96.0,
                    column_x: 168.0,
                    column_width: 752.0,
                },
                window: (1280.0, 800.0),
                pane_origin: point(px(0.0), px(0.0)),
                bottom_inset: 0.0,
                bottom_toolbar_inset: 0.0,
                scroll_y: 0.0,
                direction: Direction::Ltr,
                locale: ui_i18n::Locale::En,
                form_factor: FormFactor::Desktop,
                default_code_line_numbers: None,
                is_touch: false,
                focused_code_block: None,
                selected_code_block: None,
                selected_image_block: None,
                can_download_blobs: false,
                can_reload_attachment: false,
                selected_attachment_block: None,
                selected_bookmark_block: None,
                selected_embed_block: None,
                selected_callout_block: None,
                selected_latex_block: None,
                selection: None,
                selection_inside_callout: false,
                screen_transform: None,
                suppress_floating_format_buttons: false,
                page_readonly: false,
                local_collapsed: &local_collapsed,
                topbar_height: 52.0,
                audio_ui: None,
            };
            let palette = PlaygroundTheme::Light.palette();
            let mut overlays = Overlays::new();
            overlays.open_link_popup(self.target.clone(), None, None, false, 0.0);
            overlays.block_submenu = Some(self.submenu.clone());
            let expected_rect = overlays
                .link_popup
                .as_ref()
                .and_then(|p| Overlays::compute_link_popup_rect(&overlays, p, &scene));
            let _ = overlays.render_link_popup(&scene, &palette, 200.0, cx);
            let popup = overlays.link_popup().expect("open link popup");
            self.expected_rect = expected_rect;
            self.actual_rect = popup.rect;
            self.actual_submenu_rect = popup.submenu_rect;
            if let Some(rect) = expected_rect {
                let (anchor_key, row_count) = match self.submenu {
                    BlockToolbarSubmenu::LinkPopupView => ("link-popup-view", 3.0),
                    BlockToolbarSubmenu::LinkPopupMore => ("link-popup-more", 1.0),
                    _ => unreachable!(),
                };
                let anchor = overlays.toolbar_bounds.anchor(
                    "link",
                    anchor_key,
                    rect,
                    TOOLBAR_MENU_MIN_W,
                    scene.direction,
                );
                let menu_h = (2.0 * (MENU_PADDING + TOOLBAR_CHROME_BORDER)
                    + row_count * MENU_ROW_HEIGHT)
                    .round();
                self.expected_submenu_rect = Some(
                    place_popover(
                        anchor,
                        (TOOLBAR_MENU_MIN_W, menu_h),
                        scene.popover_viewport(),
                        Placement::BelowStart,
                        4.0,
                        POPOVER_EDGE_MARGIN,
                    )
                    .rect,
                );
            }
            div().size_full()
        }
    }

    #[test]
    fn render_link_popup_precomputed_rect_matches_submenu_anchor_geometry() {
        for (submenu, target) in [
            (
                BlockToolbarSubmenu::LinkPopupView,
                LinkPopupTarget::Link {
                    block_id: "b1".into(),
                    start_utf16: 0,
                    end_utf16: 5,
                    url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
                },
            ),
            (
                BlockToolbarSubmenu::LinkPopupMore,
                LinkPopupTarget::Reference {
                    block_id: "b2".into(),
                    utf16_offset: 0,
                    page_id: "p1".into(),
                    title: "Architecture Notes".into(),
                    can_convert: true,
                    can_embed: true,
                },
            ),
        ] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform).run_embedded(|_| {});
            let window = app.update(|cx| {
                register_bundled_fonts(cx).unwrap();
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| {
                        cx.new(|_| TestHost {
                            submenu,
                            target: target.clone(),
                            expected_rect: None,
                            actual_rect: None,
                            actual_submenu_rect: None,
                            expected_submenu_rect: None,
                        })
                    },
                )
                .unwrap()
            });
            app.update(|cx| {
                window
                    .update(cx, |host, _, _| {
                        assert!(host.expected_rect.is_some());
                        assert_eq!(host.actual_rect, host.expected_rect);
                        assert!(host.actual_submenu_rect.is_some());
                        assert_eq!(host.actual_submenu_rect, host.expected_submenu_rect);
                    })
                    .unwrap();
            });
        }
    }
}
