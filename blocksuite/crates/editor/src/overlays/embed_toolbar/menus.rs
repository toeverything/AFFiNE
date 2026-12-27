use blocksuite_playground_doc::read::BlockContent;
use ui::{AnyElement, Context, FontWeight, MouseButton, div, prelude::*, px};

use crate::{
    block_flow::FlowRect,
    i18n::Key,
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    BlockToolbarSubmenu, BookmarkCardStyle, CARD_STYLE_MENU_SIZE, ChromeIcon, EmbedToolbarAction,
    MeasuredOverlayRect, OpenDocMenuConfig, OpenTarget, OverlayEvent, OverlayHost, OverlayScene,
    Overlays, TOOLBAR_CHROME_BTN_RADIUS, TOOLBAR_CHROME_ICON, TOOLBAR_MENU_MIN_W, TriggerKey,
    card_style_options, choice_row, chrome_icon, chrome_link_color, dismiss_submenu_outside,
    emit_val, icon, measured_toolbar_dropdown_body, mount_measured_dropdown,
    render_open_doc_dropdown, render_open_doc_single_button, render_open_doc_split_button,
    toolbar_icon_button,
};

#[derive(Clone, Copy)]
pub(super) struct EmbedToolbarMenuCtx<'a> {
    pub(super) scene: &'a OverlayScene<'a>,
    pub(super) block_id: &'a str,
    pub(super) rect: FlowRect,
    pub(super) vp: FlowRect,
    pub(super) bar_clip: Option<FlowRect>,
    pub(super) btn: f32,
    pub(super) btn_y: f32,
    pub(super) group_gap: f32,
    pub(super) sep_w: f32,
    pub(super) palette: &'a Palette,
}

#[derive(Clone, Copy)]
pub(super) struct EmbedTrailingControls {
    pub(super) open_menu_open: bool,
    pub(super) view_open: bool,
    pub(super) style_open: bool,
    pub(super) more_open: bool,
    pub(super) has_style: bool,
    pub(super) has_caption: bool,
    pub(super) view_label: &'static str,
    pub(super) view_w: f32,
    pub(super) style_w: f32,
}

impl Overlays {
    pub(super) fn render_embed_open_dropdown<V: OverlayHost>(
        &self,
        ctx: &EmbedToolbarMenuCtx<'_>,
        embed_same_doc: bool,
        cx: &mut Context<V>,
    ) -> (FlowRect, AnyElement) {
        render_open_doc_dropdown(
            self,
            ctx.scene,
            "embed",
            "embed-tb-open",
            ctx.rect,
            1.0,
            true,
            embed_same_doc,
            ui::snap_id!("overlay.embed_toolbar"),
            ui::snap_id!("overlay.embed_toolbar.open_menu"),
            OpenDocMenuConfig {
                target: OpenTarget::Doc,
                panel_id: "embed-open-menu",
                row_prefix: "embed-open",
                panel_snap: ui::snap_id!("overlay.embed_toolbar.open_menu"),
                active_snap: ui::snap_id!("overlay.embed_toolbar.open_menu.active_view"),
                new_tab_snap: ui::snap_id!("overlay.embed_toolbar.open_menu.new_tab"),
                split_snap: ui::snap_id!("overlay.embed_toolbar.open_menu.split_view"),
                peek_snap: ui::snap_id!("overlay.embed_toolbar.open_menu.center_peek"),
                active_event: OverlayEvent::EmbedToolbarAction {
                    block_id: ctx.block_id.to_string(),
                    action: EmbedToolbarAction::Open,
                },
                new_tab_event: OverlayEvent::EmbedToolbarAction {
                    block_id: ctx.block_id.to_string(),
                    action: EmbedToolbarAction::OpenInNewTab,
                },
                split_event: OverlayEvent::EmbedToolbarAction {
                    block_id: ctx.block_id.to_string(),
                    action: EmbedToolbarAction::OpenInSplitView,
                },
                peek_event: OverlayEvent::EmbedToolbarAction {
                    block_id: ctx.block_id.to_string(),
                    action: EmbedToolbarAction::OpenInCenterPeek,
                },
            },
            ctx.palette,
            cx,
        )
    }

    pub(super) fn render_embed_open_button<V: OverlayHost>(
        ctx: &EmbedToolbarMenuCtx<'_>,
        embed_same_doc: bool,
        open_menu_open: bool,
        open_btn_measure: Option<AnyElement>,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let open_ev = OverlayEvent::EmbedToolbarAction {
            block_id: ctx.block_id.to_string(),
            action: EmbedToolbarAction::Open,
        };
        if let Some(measure) = open_btn_measure {
            render_open_doc_split_button(
                "embed-tb-open",
                "embed-tb-open-menu",
                ui::snap_id!("overlay.embed_toolbar.open"),
                ui::snap_id!("overlay.embed_toolbar.open_menu_trigger"),
                ui::snap_id!("overlay.embed_toolbar"),
                OpenTarget::Doc,
                ctx.scene.locale,
                embed_same_doc,
                open_menu_open,
                true,
                ctx.btn,
                open_ev,
                OverlayEvent::EmbedToolbarAction {
                    block_id: ctx.block_id.to_string(),
                    action: EmbedToolbarAction::ToggleOpenMenu,
                },
                measure,
                ctx.palette,
                cx,
            )
        } else {
            render_open_doc_single_button(
                "embed-tb-open",
                ui::snap_id!("overlay.embed_toolbar.open"),
                ui::snap_id!("overlay.embed_toolbar"),
                OpenTarget::Doc,
                ctx.scene.locale,
                embed_same_doc,
                true,
                ctx.btn,
                open_ev,
                ctx.palette,
                cx,
            )
        }
    }

    pub(super) fn render_embed_preview_button<V: OverlayHost>(
        ctx: &EmbedToolbarMenuCtx<'_>,
        kind_tag: &str,
        preview_label: String,
        preview_w: f32,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let hover = ctx.palette.hover;
        let open_ev = OverlayEvent::EmbedToolbarAction {
            block_id: ctx.block_id.to_string(),
            action: EmbedToolbarAction::Open,
        };
        let link_color = if kind_tag == "external" {
            chrome_link_color(ctx.palette)
        } else {
            ctx.palette.text_primary
        };
        div()
            .id("embed-tb-preview")
            .flex_none()
            .w(px(preview_w))
            .h(px(ctx.btn))
            .px(px(6.0))
            .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
            .overflow_hidden()
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .text_size(px(TYPOGRAPHY.font_sm_px))
            .text_color(link_color)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit_val(cx, open_ev))
            .snapshot(
                ui::snap_id!("overlay.embed_toolbar.preview"),
                Some(ui::snap_id!("overlay.embed_toolbar")),
            )
            .snapshot_text(&preview_label)
            .child(div().w_full().truncate().child(preview_label))
            .into_any_element()
    }

    pub(super) fn render_embed_link_group<V: OverlayHost>(
        ctx: &EmbedToolbarMenuCtx<'_>,
        copy_link_label: Option<&'static str>,
        has_edit: bool,
        link_count: usize,
        cursor_x: &mut f32,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        let mut link_group = Vec::with_capacity(link_count);
        let copy_link = copy_link_label.map(|label| {
            (
                "embed-tb-copy-link",
                ui::snap_id!("overlay.embed_toolbar.copy_link"),
                label,
                icon("CopyIcon", TOOLBAR_CHROME_ICON, ctx.palette.icon).into_any_element(),
                EmbedToolbarAction::CopyLink,
            )
        });
        let edit = has_edit.then(|| {
            (
                "embed-tb-edit",
                ui::snap_id!("overlay.embed_toolbar.edit"),
                Key::EditorCommonEditDescription.t(ctx.scene.locale),
                chrome_icon(ChromeIcon::Edit, TOOLBAR_CHROME_ICON, ctx.palette.icon),
                EmbedToolbarAction::Edit,
            )
        });
        for (id, snap, label, glyph, action) in copy_link.into_iter().chain(edit) {
            link_group.push(toolbar_icon_button(
                id,
                snap,
                ui::snap_id!("overlay.embed_toolbar"),
                label,
                FlowRect::new(*cursor_x, ctx.btn_y, ctx.btn, ctx.btn),
                false,
                true,
                glyph,
                OverlayEvent::EmbedToolbarAction {
                    block_id: ctx.block_id.to_string(),
                    action,
                },
                ctx.palette,
                cx,
            ));
            *cursor_x += ctx.btn + ctx.group_gap;
        }
        link_group
    }

    pub(super) fn render_embed_trailing_controls<V: OverlayHost>(
        &mut self,
        ctx: &EmbedToolbarMenuCtx<'_>,
        groups: &mut Vec<Vec<AnyElement>>,
        controls: EmbedTrailingControls,
        cursor_x: &mut f32,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let hover = ctx.palette.hover;
        let toggle_view_ev = if controls.open_menu_open {
            OverlayEvent::EmbedToolbarAction {
                block_id: ctx.block_id.to_string(),
                action: EmbedToolbarAction::OpenViewMenu,
            }
        } else {
            OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::EmbedView(
                ctx.block_id.to_string(),
            ))
        };
        let view_ink = if controls.view_open {
            ctx.palette.brand
        } else {
            ctx.palette.text_primary
        };
        groups.push(vec![
            self.trigger_bounds.probe(
                TriggerKey::ToolbarButton("embed", "embed-tb-view"),
                ctx.scene.pane_origin,
                ctx.bar_clip,
                div()
                    .id("embed-tb-view")
                    .flex_none()
                    .w(px(controls.view_w))
                    .h(px(ctx.btn))
                    .px(px(6.0))
                    .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(view_ink)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit_val(cx, toggle_view_ev))
                    .snapshot(
                        ui::snap_id!("overlay.embed_toolbar.view"),
                        Some(ui::snap_id!("overlay.embed_toolbar")),
                    )
                    .snapshot_focused(controls.view_open)
                    .snapshot_text(controls.view_label)
                    .child(controls.view_label)
                    .child(chrome_icon(ChromeIcon::ChevronDown, 12.0, view_ink))
                    .into_any_element(),
            ),
        ]);
        *cursor_x += controls.view_w + ctx.group_gap + ctx.sep_w + ctx.group_gap;

        if controls.has_style {
            let style_button = self.trigger_bounds.probe(
                TriggerKey::ToolbarButton("embed", "embed-tb-style"),
                ctx.scene.pane_origin,
                ctx.bar_clip,
                toolbar_icon_button(
                    "embed-tb-style",
                    ui::snap_id!("overlay.embed_toolbar.style"),
                    ui::snap_id!("overlay.embed_toolbar"),
                    Key::EditorCommonCardStyle.t(ctx.scene.locale),
                    FlowRect::new(*cursor_x, ctx.btn_y, ctx.btn, ctx.btn),
                    controls.style_open,
                    true,
                    icon(
                        ui_tokens::icons::PALETTE.name,
                        TOOLBAR_CHROME_ICON,
                        ctx.palette.icon,
                    )
                    .into_any_element(),
                    OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::EmbedStyle(
                        ctx.block_id.to_string(),
                    )),
                    ctx.palette,
                    cx,
                ),
            );
            groups.push(vec![style_button]);
            *cursor_x += controls.style_w + ctx.group_gap + ctx.sep_w + ctx.group_gap;
        }

        let cap_ink = if controls.has_caption {
            ctx.palette.brand
        } else {
            ctx.palette.icon
        };
        groups.push(vec![toolbar_icon_button(
            "embed-tb-caption",
            ui::snap_id!("overlay.embed_toolbar.caption"),
            ui::snap_id!("overlay.embed_toolbar"),
            Key::EditorCommonCaption.t(ctx.scene.locale),
            FlowRect::new(*cursor_x, ctx.btn_y, ctx.btn, ctx.btn),
            controls.has_caption,
            true,
            chrome_icon(ChromeIcon::Caption, TOOLBAR_CHROME_ICON, cap_ink),
            OverlayEvent::EmbedToolbarAction {
                block_id: ctx.block_id.to_string(),
                action: EmbedToolbarAction::Caption,
            },
            ctx.palette,
            cx,
        )]);
        *cursor_x += ctx.btn + ctx.group_gap + ctx.sep_w + ctx.group_gap;

        let more_ink = if controls.more_open {
            ctx.palette.brand
        } else {
            ctx.palette.icon
        };
        self.trigger_bounds.probe(
            TriggerKey::ToolbarButton("embed", "embed-tb-more"),
            ctx.scene.pane_origin,
            ctx.bar_clip,
            toolbar_icon_button(
                "embed-tb-more",
                ui::snap_id!("overlay.embed_toolbar.more"),
                ui::snap_id!("overlay.embed_toolbar"),
                Key::EditorCommonMore.t(ctx.scene.locale),
                FlowRect::new(*cursor_x, ctx.btn_y, ctx.btn, ctx.btn),
                controls.more_open,
                true,
                chrome_icon(ChromeIcon::MoreVertical, TOOLBAR_CHROME_ICON, more_ink),
                OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::EmbedMore(
                    ctx.block_id.to_string(),
                )),
                ctx.palette,
                cx,
            ),
        )
    }

    pub(super) fn render_embed_view_menu<V: OverlayHost>(
        &mut self,
        ctx: &EmbedToolbarMenuCtx<'_>,
        content: &BlockContent,
        kind_tag: &str,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let Some(trigger) = self
            .trigger_bounds
            .take(&TriggerKey::ToolbarButton("embed", "embed-tb-view"))
        else {
            self.close_block_submenu();
            return None;
        };
        self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
        // Every view a block can convert to; the current one is the selected row. An
        // external embed converts only when its URL is a web link.
        let current = match kind_tag {
            "linked" => EmbedToolbarAction::ConvertToCard,
            _ => EmbedToolbarAction::ConvertToEmbed,
        };
        let convertible = match content {
            BlockContent::ExternalEmbed { url, .. } => {
                crate::clipboard::sanitize::sanitize_url(url).is_some_and(|u| !u.starts_with('#'))
            }
            _ => true,
        };
        let rows: Vec<(&str, &str, bool, EmbedToolbarAction)> = [
            (
                "inline",
                Key::EditorCommonInlineView,
                EmbedToolbarAction::ConvertToInline,
            ),
            (
                "card",
                Key::EditorCommonCardView,
                EmbedToolbarAction::ConvertToCard,
            ),
            (
                "embed",
                Key::EditorCommonEmbedView,
                EmbedToolbarAction::ConvertToEmbed,
            ),
        ]
        .into_iter()
        .filter(|(_, _, action)| *action == current || convertible)
        .map(|(suffix, label, action)| {
            (suffix, label.t(ctx.scene.locale), action == current, action)
        })
        .collect();
        let mut panel = measured_toolbar_dropdown_body(
            "embed-view-menu",
            TOOLBAR_MENU_MIN_W,
            ctx.vp,
            1.0,
            true,
            ui::snap_id!("overlay.embed_toolbar.view_menu"),
            ui::snap_id!("overlay.embed_toolbar"),
            ctx.palette,
        );
        for (suffix, label, selected, action) in rows {
            panel = panel.child(choice_row(
                format!("embed-view-{suffix}"),
                ui::snap_id!("overlay.embed_toolbar.view.{suffix}"),
                ui::snap_id!("overlay.embed_toolbar.view_menu"),
                label,
                selected,
                OverlayEvent::EmbedToolbarAction {
                    block_id: ctx.block_id.to_string(),
                    action,
                },
                ctx.palette,
                cx,
            ));
        }
        Some(mount_measured_dropdown(
            dismiss_submenu_outside(panel, ctx.rect, cx),
            trigger,
            TOOLBAR_MENU_MIN_W,
            ctx.vp,
            ctx.scene.direction,
            true,
            std::rc::Rc::clone(&self.block_submenu_measure),
        ))
    }

    pub(super) fn render_embed_style_menu<V: OverlayHost>(
        &mut self,
        ctx: &EmbedToolbarMenuCtx<'_>,
        current_style: BookmarkCardStyle,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let Some(trigger) = self
            .trigger_bounds
            .take(&TriggerKey::ToolbarButton("embed", "embed-tb-style"))
        else {
            self.close_block_submenu();
            return None;
        };
        self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
        let panel = measured_toolbar_dropdown_body(
            "embed-style-menu",
            CARD_STYLE_MENU_SIZE.0,
            ctx.vp,
            1.0,
            true,
            ui::snap_id!("overlay.embed_toolbar.style_menu"),
            ui::snap_id!("overlay.embed_toolbar"),
            ctx.palette,
        )
        .child(card_style_options(
            ui::snap_id!("overlay.embed_toolbar.style_menu"),
            [
                ui::snap_id!("overlay.embed_toolbar.style.horizontal"),
                ui::snap_id!("overlay.embed_toolbar.style.list"),
            ],
            current_style,
            ctx.scene.locale,
            |style| OverlayEvent::EmbedToolbarAction {
                block_id: ctx.block_id.to_string(),
                action: EmbedToolbarAction::SetStyle(style),
            },
            ctx.palette,
            cx,
        ));
        Some(mount_measured_dropdown(
            dismiss_submenu_outside(panel, ctx.rect, cx),
            trigger,
            CARD_STYLE_MENU_SIZE.0,
            ctx.vp,
            ctx.scene.direction,
            true,
            std::rc::Rc::clone(&self.block_submenu_measure),
        ))
    }
}
