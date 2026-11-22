//! Non-focus-stealing lightweight toolbar for inline hyperlinks (`affine-link-popover`)
//! and `@reference` chips (`reference-popup`) built on the shared `ToolbarChrome`.
//!
//! Positioned above the inline (`Placement::Above`, offset `10px`) with 500 ms enter / 250 ms
//! leave hover delay and safe bridge.

mod open_menu;
mod open_target;

pub(super) use open_menu::{
    OpenDocMenuConfig, clear_embed_open_menu_if_not, clear_link_open_menu,
    desktop_open_items_available, desktop_open_menu_active, embed_open_menu_flag, is_same_open_doc,
    link_open_menu_flag, render_open_doc_dropdown, render_open_doc_single_button,
    render_open_doc_split_button, viewport_split_probe,
};
pub(super) use open_target::OpenTarget;

use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, MouseDownEvent, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    theme::{Palette, TYPOGRAPHY},
};

use super::*;

/// Desktop hover delay before opening the inline link / `@reference` floating capsule (ms).
pub const LINK_HOVER_DELAY_MS: f64 = HOVER_ENTER_DELAY_MS;

/// Compact domain + path preview for an inline URL (`https://www.affine.pro/docs/` -> `affine.pro/docs`).
pub fn domain_preview(url: &str) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let without_www = without_scheme
        .strip_prefix("www.")
        .unwrap_or(without_scheme);
    let clean = without_www.trim_end_matches('/');
    if clean.is_empty() {
        trimmed.to_string()
    } else {
        clean.to_string()
    }
}

/// Target inspected by the lightweight link / reference capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkPopupTarget {
    Link {
        block_id: String,
        start_utf16: usize,
        end_utf16: usize,
        url: String,
    },
    Reference {
        block_id: String,
        utf16_offset: usize,
        page_id: String,
        title: String,
        /// False when inside `affine:table` or `affine:database`.
        can_convert: bool,
        /// False when self-referencing, targeting a node, or inside `edgeless-text` / `embed-synced-doc`.
        can_embed: bool,
    },
}

impl LinkPopupTarget {
    pub fn block_id(&self) -> &str {
        match self {
            Self::Link { block_id, .. } | Self::Reference { block_id, .. } => block_id,
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::Link { url, .. } => hostname_preview(url),
            Self::Reference { title, .. } => {
                if title.is_empty() {
                    "Untitled".to_string()
                } else {
                    title.clone()
                }
            }
        }
    }
}

/// Action triggered from the link / reference lightweight capsule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkPopupAction {
    Open,
    ToggleOpenMenu,
    SwitchToViewMenu,
    OpenInNewTab,
    OpenInSplitView,
    OpenInCenterPeek,
    Edit,
    EditAlias,
    Copy,
    ConvertToCard,
    ConvertToEmbed,
    Unlink,
}

/// Open state of the non-focus-stealing link / reference capsule.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkPopupState {
    pub target: LinkPopupTarget,
    pub anchor_world: FlowRect,
    /// True when opened by desktop hover (dismisses after 250 ms leave delay outside bridge).
    pub from_hover: bool,
    pub presence: Presence,
    pub rect: Option<FlowRect>,
    pub submenu_rect: Option<FlowRect>,
}

impl Overlays {
    /// Active (non-closing) link / reference popup capsule.
    pub fn link_popup(&self) -> Option<&LinkPopupState> {
        self.link_popup
            .as_ref()
            .filter(|popup| !popup.presence.closing)
    }

    /// Open or update the lightweight link / reference capsule without stealing focus.
    pub fn open_link_popup(
        &mut self,
        target: LinkPopupTarget,
        anchor_world: FlowRect,
        from_hover: bool,
        now_ms: f64,
    ) {
        if let Some(existing) = self.link_popup.as_mut()
            && existing.target == target
            && !existing.presence.closing
        {
            existing.anchor_world = anchor_world;
            if !from_hover {
                existing.from_hover = false;
            }
            return;
        }
        let presence = match self.link_popup.take() {
            Some(prev) => prev.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        if matches!(
            self.block_submenu,
            Some(BlockToolbarSubmenu::LinkPopupView | BlockToolbarSubmenu::LinkPopupMore)
        ) {
            self.block_submenu = None;
        }
        clear_link_open_menu(self);
        open_menu::clear_link_target_mode(self);
        self.link_popup = Some(LinkPopupState {
            target,
            anchor_world,
            from_hover,
            presence,
            rect: None,
            submenu_rect: None,
        });
    }

    /// Dismiss the lightweight link / reference capsule.
    pub fn close_link_popup(&mut self, now_ms: f64) -> bool {
        if matches!(
            self.block_submenu,
            Some(BlockToolbarSubmenu::LinkPopupView | BlockToolbarSubmenu::LinkPopupMore)
        ) {
            self.block_submenu = None;
        }
        clear_link_open_menu(self);
        open_menu::clear_link_target_mode(self);
        match self
            .link_popup
            .as_mut()
            .filter(|popup| !popup.presence.closing)
        {
            Some(popup) => {
                popup.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    fn link_popup_label_width(label_text: &str) -> f32 {
        (label_text.chars().count() as f32 * 6.8 + 16.0).clamp(60.0, 140.0)
    }

    fn link_popup_layout(
        show_open_split: bool,
        popup: &LinkPopupState,
        scene: &OverlayScene<'_>,
        desired_label: f32,
    ) -> (FlowRect, f32, f32) {
        let viewport = scene.popover_viewport();
        let show_view = !scene.form_factor.is_touch_form_factor()
            && match &popup.target {
                LinkPopupTarget::Link { .. } => true,
                LinkPopupTarget::Reference { can_convert, .. } => *can_convert,
            };
        let open_menu_w = if show_open_split {
            OpenTarget::Doc.split_width()
        } else {
            0.0
        };
        let (actions, separators) = if scene.page_readonly {
            (
                TOOLBAR_CHROME_BTN + open_menu_w,
                1 + usize::from(show_open_split),
            )
        } else {
            (
                3.0 * TOOLBAR_CHROME_BTN + 4.0 + open_menu_w + if show_view { 92.0 } else { 0.0 },
                2 + usize::from(show_open_split) + usize::from(show_view),
            )
        };
        let fixed = 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER)
            + actions
            + separators as f32 * (2.0 * TOOLBAR_CHROME_GAP + TOOLBAR_SEP_SLOT);
        let available = (viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(1.0);
        let label = desired_label.min((available - fixed).max(TOOLBAR_CHROME_BTN));
        let width = (fixed + label).ceil().min(available);
        let height = TOOLBAR_CHROME_HEIGHT + 2.0 * TOOLBAR_CHROME_BORDER;
        let rect = place_popover(
            scene.world_to_screen(&popup.anchor_world),
            (width, height),
            viewport,
            Placement::Above,
            TOOLBAR_CHROME_OFFSET,
            POPOVER_EDGE_MARGIN,
        )
        .rect;
        (
            rect,
            label,
            fixed + label - 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER),
        )
    }

    fn compute_link_popup_rect(
        overlays: &Overlays,
        popup: &LinkPopupState,
        scene: &OverlayScene<'_>,
    ) -> FlowRect {
        let show_open_split = matches!(popup.target, LinkPopupTarget::Reference { .. })
            && desktop_open_menu_active(overlays, scene);
        Self::link_popup_layout(
            show_open_split,
            popup,
            scene,
            Self::link_popup_label_width(&popup.target.display_label()),
        )
        .0
    }

    /// True if `(x, y)` is inside the open link popup rect, its open submenu, or the safe
    /// hover bridge connecting it to its anchor rect.
    pub fn retain_or_reopen_link_popup_on_hover(
        &mut self,
        scene: &OverlayScene<'_>,
        x: f32,
        y: f32,
        now_ms: f64,
    ) -> bool {
        let Some(popup) = self.link_popup.as_ref() else {
            return false;
        };
        if popup.presence.gone(now_ms) {
            return false;
        }
        let rect = popup
            .rect
            .unwrap_or_else(|| Self::compute_link_popup_rect(self, popup, scene));
        let anchor = scene.world_to_screen(&popup.anchor_world);
        let in_sub = popup.submenu_rect.is_some_and(|r| r.contains(x, y));
        if !in_sub && !safe_bridge_contains(rect, anchor, x, y) {
            return false;
        }
        let Some(popup) = self.link_popup.as_mut() else {
            return false;
        };
        if popup.presence.closing {
            popup.presence = popup.presence.reopened(now_ms);
        }
        true
    }

    /// True if `(x, y)` is inside the open link popup rect or its safe hover bridge.
    pub fn link_popup_contains_hover(&self, scene: &OverlayScene<'_>, x: f32, y: f32) -> bool {
        let Some(popup) = self.link_popup() else {
            return false;
        };
        let rect = popup
            .rect
            .unwrap_or_else(|| Self::compute_link_popup_rect(self, popup, scene));
        let anchor = scene.world_to_screen(&popup.anchor_world);
        popup.submenu_rect.is_some_and(|r| r.contains(x, y))
            || safe_bridge_contains(rect, anchor, x, y)
    }

    pub(super) fn render_link_popup<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        if self.open_toolbar().is_some()
            || self.slash_menu().is_some()
            || self.linked_doc_menu().is_some()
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
        let open_menu_btn_measure = self
            .toolbar_bounds
            .measure("link-popup-open-menu", open_menu_open);
        let view_btn_measure = self.toolbar_bounds.measure("link-popup-view", view_open);
        let link_bar_measure = self
            .toolbar_bounds
            .measure("link", view_open || more_open || open_menu_open);
        let more_btn_measure = self.toolbar_bounds.measure("link-popup-more", more_open);
        let view_anchor = if view_open {
            self.link_popup.as_ref().map(|p| {
                self.toolbar_bounds.anchor(
                    "link",
                    "link-popup-view",
                    Self::compute_link_popup_rect(self, p, scene),
                    TOOLBAR_MENU_MIN_W,
                    scene.direction,
                )
            })
        } else {
            None
        };
        let more_anchor = if more_open {
            self.link_popup.as_ref().map(|p| {
                self.toolbar_bounds.anchor(
                    "link",
                    "link-popup-more",
                    Self::compute_link_popup_rect(self, p, scene),
                    TOOLBAR_MENU_MIN_W,
                    scene.direction,
                )
            })
        } else {
            None
        };
        let open_dropdown_built = if let Some(raw_progress) = open_menu_panel
            && let Some(popup_ref) = self.link_popup.as_ref()
            && !popup_ref.presence.closing
        {
            Some(open_menu::build_link_popup_open_dropdown(
                self,
                scene,
                Self::compute_link_popup_rect(self, popup_ref, scene),
                raw_progress,
                ref_same_doc,
                palette,
                cx,
            ))
        } else {
            None
        };
        let split_probe = open_menu_open.then(|| viewport_split_probe(self, allow_split));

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
        if !scene.anchor_visible(&popup.anchor_world) {
            if popup.from_hover {
                self.link_popup = None;
            }
            return Vec::new();
        }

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
        let label_text = popup.target.display_label();
        let label_w = Self::link_popup_label_width(&label_text);
        let (placed_rect, label_w, content_width) =
            Self::link_popup_layout(show_open_split, popup, scene, label_w);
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
                "overlay.link_popup",
                OpenTarget::Doc,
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
                Some("overlay.link_popup"),
            )
            .snapshot_text(&label_text)
            .child(div().w_full().truncate().child(label_text));
        if interactive {
            preview = preview
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, |_: &ClickEvent| {
                    OverlayEvent::LinkPopupAction(LinkPopupAction::Open)
                }));
        }
        cursor_x += label_w + group_gap + sep_w + group_gap;
        groups.push(vec![preview.into_any_element()]);

        if scene.page_readonly {
            groups.push(vec![toolbar_icon_button(
                "link-popup-copy",
                ui::snap_id!("overlay.link_popup.copy"),
                "overlay.link_popup",
                "Copy link",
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
                "overlay.link_popup",
                "Copy link",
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
                    "overlay.link_popup",
                    "Edit Alias",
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
                    "overlay.link_popup",
                    "Edit Description",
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
                        Some("overlay.link_popup"),
                    )
                    .snapshot_focused(view_open)
                    .snapshot_text("Inline view")
                    .child("Inline view")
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
                        .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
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
                "overlay.link_popup",
                "More",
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
                ("inline", "Inline view", true, None),
                (
                    "card",
                    "Card view",
                    false,
                    Some(LinkPopupAction::ConvertToCard),
                ),
            ];
            if can_embed {
                rows.push((
                    "embed",
                    "Embed view",
                    false,
                    Some(LinkPopupAction::ConvertToEmbed),
                ));
            }
            let menu_h = (2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER)
                + rows.len() as f32 * TOOLBAR_MENU_ROW_H)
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
                "overlay.link_popup",
                palette,
            );
            for (suffix, label, selected, act) in rows {
                let ev = match act {
                    Some(action) => OverlayEvent::LinkPopupAction(action),
                    None => OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::LinkPopupView),
                };
                panel = panel.child(toolbar_menu_row(
                    format!("link-popup-view-{suffix}"),
                    ui::snap_id!("overlay.link_popup.{suffix}"),
                    "overlay.link_popup.view_menu",
                    label,
                    chrome_icon(ChromeIcon::Bookmark, TOOLBAR_MENU_ICON, palette.icon),
                    selected,
                    MenuActionVariant::Normal,
                    interactive,
                    ev,
                    palette,
                    cx,
                ));
            }
            submenu_panel = Some(panel.into_any_element());
        } else if interactive && !scene.page_readonly && more_open {
            let menu_h =
                (2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER) + TOOLBAR_MENU_ROW_H).round();
            let menu_placed = place_popover(
                more_anchor.unwrap_or(placed_rect),
                (TOOLBAR_MENU_MIN_W, menu_h),
                vp,
                Placement::BelowStart,
                4.0,
                POPOVER_EDGE_MARGIN,
            );
            popup.submenu_rect = Some(menu_placed.rect);
            let unlink_label = if is_ref { "Delete" } else { "Remove link" };
            let panel = toolbar_dropdown_panel(
                "link-popup-more-menu",
                menu_placed.rect,
                progress,
                interactive,
                ui::snap_id!("overlay.link_popup.more_menu"),
                "overlay.link_popup",
                palette,
            )
            .child(toolbar_menu_row(
                "link-popup-unlink",
                ui::snap_id!("overlay.link_popup.unlink"),
                "overlay.link_popup.more_menu",
                unlink_label,
                if is_ref {
                    icon("DeleteIcon", TOOLBAR_MENU_ICON, palette.icon).into_any_element()
                } else {
                    chrome_icon(ChromeIcon::Unlink, TOOLBAR_MENU_ICON, palette.icon)
                },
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
