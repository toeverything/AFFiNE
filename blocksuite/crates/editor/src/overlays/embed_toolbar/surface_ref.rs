//! Page-mode `affine:surface-ref` toolbar (`surface-ref` `configs/toolbar.ts` and the AFFiNE
//! `createSurfaceRefToolbarConfig`): the target title, `Open in edgeless` with its `Open ▾`
//! menu, `Copy`, `Caption`, and a More menu with `Copy original link` and `Delete`. On a
//! desktop pointer the toolbar also shows after a `500 ms` hover (`surface-ref-block.ts`
//! `_initHover`).

use blocksuite_playground_doc::read::{BlockContent, PageSnapshot, SurfaceElementKind};
use ui::{AnyElement, Context, FontWeight, MouseButton, div, prelude::*, px};

use crate::{
    block_flow::{FlowKind, FlowRect, FormFactor},
    directory::{SurfaceRefTarget, surface_ref_target},
    i18n::{Key, Locale},
    surface::surface_ref_icon,
    theme::{Palette, TYPOGRAPHY},
};

use super::*;

const TITLE_ICON: f32 = 16.0;
const TITLE_PAD_X: f32 = 4.0;
const TITLE_GAP: f32 = 4.0;
const INNER_INSET: f32 = 8.0;
const TITLE_MIN_PILL_W: f32 = 2.0 * TITLE_PAD_X + TITLE_ICON;
const TITLE_MAX_W_DESKTOP: f32 = 360.0;
const TITLE_MAX_W_TOUCH: f32 = 180.0;

/// Icon and title of the live target shown in the surface reference toolbar.
fn surface_ref_title(
    snapshot: &PageSnapshot,
    reference: &str,
    locale: Locale,
) -> Option<(&'static str, String)> {
    Some(match surface_ref_target(snapshot, reference)? {
        SurfaceRefTarget::Block(node) => match &node.content {
            BlockContent::Frame { title, .. } => (
                surface_ref_icon("affine:frame").name,
                title.plain.trim().to_string(),
            ),
            _ => (
                surface_ref_icon("").name,
                Key::EditorSurfaceRefElement.t(locale).to_string(),
            ),
        },
        SurfaceRefTarget::Element(target, elements) => match &target.kind {
            SurfaceElementKind::Group { title, .. } => (
                surface_ref_icon("group").name,
                title.plain.trim().to_string(),
            ),
            SurfaceElementKind::Mindmap(mindmap) => {
                let root_text = mindmap
                    .nodes
                    .iter()
                    .find(|(_, detail)| detail.parent.is_none())
                    .and_then(|(id, _)| elements.iter().find(|e| &e.id == id))
                    .and_then(|e| match &e.kind {
                        SurfaceElementKind::Shape(shape) => Some(shape.text.plain.trim()),
                        _ => None,
                    })
                    .unwrap_or_default();
                (surface_ref_icon("mindmap").name, root_text.to_string())
            }
            _ => (surface_ref_icon("").name, String::new()),
        },
    })
}

impl Overlays {
    /// Track the pointer for the desktop hover toolbar of a Page surface reference: `500 ms`
    /// over the card shows it, and the toolbar, its menus, and the bridge to them keep it.
    pub(crate) fn sync_surface_ref_hover(
        &mut self,
        scene: &OverlayScene<'_>,
        x: f32,
        y: f32,
        now_ms: f64,
    ) -> bool {
        let desktop = !scene.is_touch && scene.form_factor == FormFactor::Desktop;
        if !desktop || scene.page_readonly || scene.screen_transform.is_some() {
            return self.surface_ref_hover.reset();
        }
        let (wx, wy) = scene.screen_to_world(x, y);
        let hit = (!self.shields_point(x, y))
            .then(|| {
                scene
                    .layout
                    .blocks
                    .iter()
                    .find(|b| b.body.kind == FlowKind::SurfaceRef && b.rect().contains(wx, wy))
            })
            .flatten()
            .map(|b| b.block_id.clone());
        let anchor = self
            .surface_ref_hover
            .active_target()
            .and_then(|id| scene.layout.block(id))
            .map(|b| scene.world_to_screen(&b.rect()));
        let kept = self.embed_submenu_contains(x, y)
            || self
                .embed_toolbar_rect
                .zip(anchor)
                .is_some_and(|(bar, anchor)| {
                    hit.is_none() && safe_bridge_contains(bar, anchor, x, y)
                });
        let hover = &mut self.surface_ref_hover;
        let changed = match hit {
            _ if kept => hover.keep_open(),
            Some(id) => hover.on_hover(id, now_ms),
            None => hover.on_leave(now_ms),
        };
        hover.tick(now_ms) || changed
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_surface_ref_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        block_id: &str,
        block_world: FlowRect,
        reference: &str,
        has_caption: bool,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        // A reference whose element is gone keeps `Copy`, `Caption`, and `Delete`, so the
        // card can still be removed. Only a live element gets the title, Open, and its link.
        let owner = scene.surface_ref_owner.as_deref().unwrap_or(scene.snapshot);
        let target = surface_ref_title(owner, reference, scene.locale);
        let block_id_owned = block_id.to_string();
        let action = |action: EmbedToolbarAction| OverlayEvent::EmbedToolbarAction {
            block_id: block_id_owned.clone(),
            action,
        };
        let vp = scene.popover_viewport();
        let touch = scene.is_touch || scene.form_factor.is_touch_form_factor();
        let btn = if touch { 44.0 } else { TOOLBAR_CHROME_BTN };
        let group_gap = if touch || vp.w < 460.0 {
            2.0
        } else {
            TOOLBAR_CHROME_GAP
        };
        let sep_w = TOOLBAR_SEP_SLOT;

        if matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::EmbedMore(id)) if id == block_id
        ) {
            self.dismiss_hidden_block_submenu();
        }
        let desktop_open_menu = super::link_popup::desktop_open_menu_active(self, scene);
        let open_menu_open = desktop_open_menu
            && target.is_some()
            && matches!(
                &self.block_submenu,
                Some(BlockToolbarSubmenu::EmbedView(id)) if id == block_id
            )
            && super::link_popup::embed_open_menu_flag(self, block_id);
        if !open_menu_open {
            super::link_popup::clear_embed_open_menu_if_not(self, None);
        }
        let more_open = matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::EmbedMore(id)) if id == block_id
        );

        let open_w = match (&target, desktop_open_menu) {
            (None, _) => 0.0,
            (Some(_), true) => OpenTarget::Edgeless.split_width(),
            (Some(_), false) => OpenTarget::Edgeless.button_width(),
        };
        let block_screen = scene.world_to_screen(&block_world);
        let chrome_x = 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER);
        let pinned = btn + sep_w + 2.0 * group_gap;
        let height = btn.max(TOOLBAR_CHROME_HEIGHT) + 2.0 * TOOLBAR_CHROME_BORDER;

        // Action cluster on desktop holds Open (when live), Copy, Caption, separator, and More.
        let action_groups = if target.is_some() { 3usize } else { 2 };
        let action_items_w = open_w + 2.0 * btn;
        let action_inner_w = action_items_w
            + (action_groups - 1) as f32 * sep_w
            + (2 * action_groups - 2) as f32 * group_gap;
        let action_pill_w = (action_inner_w + pinned + chrome_x).round();

        let vp_left = vp.x + POPOVER_EDGE_MARGIN;
        let vp_right = vp.right() - POPOVER_EDGE_MARGIN;
        let vp_top = vp.y + POPOVER_EDGE_MARGIN;
        let vp_bottom = vp.bottom() - POPOVER_EDGE_MARGIN;

        let bar_x = (block_screen.x + INNER_INSET)
            .clamp(vp_left, vp_right.max(vp_left))
            .round();
        let desktop_bar_w = ((block_screen.right() - INNER_INSET).min(vp_right) - bar_x)
            .max(1.0)
            .round();
        let avail_title_w = desktop_bar_w - action_pill_w - INNER_INSET;
        let show_title = target.is_some() && (touch || avail_title_w >= TITLE_MIN_PILL_W);
        let title_max_w = if touch {
            TITLE_MAX_W_TOUCH
        } else {
            avail_title_w.min(TITLE_MAX_W_DESKTOP)
        };
        let title_w = if show_title {
            target.as_ref().map_or(0.0, |(_, title)| {
                let max_text_w =
                    (title_max_w - 2.0 * TITLE_PAD_X - TITLE_ICON - TITLE_GAP).max(0.0);
                let text_w = (title.chars().count() as f32 * 6.6).min(max_text_w);
                let text_w = if title.is_empty() || max_text_w <= 0.0 {
                    0.0
                } else {
                    TITLE_GAP + text_w
                };
                (2.0 * TITLE_PAD_X + TITLE_ICON + text_w).round()
            })
        } else {
            0.0
        };
        // Title and Open when the element exists, Copy, Caption, then the pinned More button.
        let target_groups = if target.is_some() { 2usize } else { 0 };
        let items_total = title_w + open_w + 2.0 * btn;
        let groups_n = target_groups + 2;
        let inner_w =
            items_total + (groups_n - 1) as f32 * sep_w + (2 * groups_n - 2) as f32 * group_gap;
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(1.0);
        let width = if touch {
            (inner_w + pinned + chrome_x).min(max_w).round()
        } else {
            desktop_bar_w
        };
        let rect = if touch {
            super::helpers::place_touch_docked_toolbar(vp, width, height)
        } else {
            let max_y = (vp_bottom - height).max(vp_top);
            let bar_y = if block_screen.h >= height + 2.0 * INNER_INSET {
                let y = (block_screen.y + INNER_INSET).max(vp_top).round();
                if y + height + INNER_INSET > block_screen.bottom().min(vp.bottom()) {
                    if open_menu_open || more_open {
                        self.close_block_submenu();
                    }
                    return Vec::new();
                }
                y
            } else if block_screen.h >= height + 4.0 {
                (block_screen.y + ((block_screen.h - height) * 0.5).max(2.0))
                    .clamp(vp_top, max_y)
                    .round()
            } else {
                (block_screen.y - height - INNER_INSET)
                    .clamp(vp_top, max_y)
                    .round()
            };
            FlowRect::new(bar_x, bar_y, width, height)
        };

        let pill_max_w = if show_title && !touch {
            (width - title_w - INNER_INSET).max(1.0)
        } else {
            width
        };
        let strip_vis_w = if touch {
            (width - chrome_x - pinned).max(1.0).min(inner_w)
        } else {
            (pill_max_w - chrome_x - pinned)
                .max(1.0)
                .min(action_inner_w)
        };
        let actual_actions_w = (strip_vis_w + pinned + chrome_x).round();
        let actions_x = if touch {
            rect.x
        } else if scene.direction.is_rtl() {
            rect.x
        } else {
            (rect.right() - actual_actions_w).round()
        };
        let actions_rect = if touch {
            rect
        } else {
            FlowRect::new(actions_x, rect.y, actual_actions_w, height)
        };
        self.embed_toolbar_rect = Some(actions_rect);

        let (_, allow_split, _) = super::link_popup::desktop_open_items_available(self, scene);
        let split_probe =
            open_menu_open.then(|| super::link_popup::viewport_split_probe(self, allow_split));
        let open_dropdown = open_menu_open.then(|| {
            super::link_popup::render_open_doc_dropdown(
                self,
                scene,
                "embed",
                "embed-tb-open",
                actions_rect,
                1.0,
                true,
                false,
                ui::snap_id!("overlay.embed_toolbar"),
                ui::snap_id!("overlay.embed_toolbar.open_menu"),
                super::link_popup::OpenDocMenuConfig {
                    target: OpenTarget::Edgeless,
                    panel_id: "embed-open-menu",
                    row_prefix: "embed-open",
                    panel_snap: ui::snap_id!("overlay.embed_toolbar.open_menu"),
                    active_snap: ui::snap_id!("overlay.embed_toolbar.open_menu.active_view"),
                    new_tab_snap: ui::snap_id!("overlay.embed_toolbar.open_menu.new_tab"),
                    split_snap: ui::snap_id!("overlay.embed_toolbar.open_menu.split_view"),
                    peek_snap: ui::snap_id!("overlay.embed_toolbar.open_menu.center_peek"),
                    active_event: action(EmbedToolbarAction::Open),
                    new_tab_event: action(EmbedToolbarAction::OpenInNewTab),
                    split_event: action(EmbedToolbarAction::OpenInSplitView),
                    peek_event: action(EmbedToolbarAction::OpenInCenterPeek),
                },
                palette,
                cx,
            )
        });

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
        let mut cursor_x = actions_rect.x + TOOLBAR_CHROME_BORDER + TOOLBAR_CHROME_PX - scroll_x;
        let mut title_pill: Option<AnyElement> = None;
        let mut action_groups_els: Vec<Vec<AnyElement>> = Vec::new();
        if let Some((title_icon, title)) = target {
            if show_title {
                let mut title_el = div()
                    .id("embed-tb-title")
                    .flex_none()
                    .w(px(title_w))
                    .h(px(24.0))
                    .px(px(TITLE_PAD_X))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(palette.border)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(TITLE_GAP))
                    .bg(chrome_panel_bg(palette))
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
                    .child(icon(title_icon, TITLE_ICON, palette.icon).into_any_element());
                if !title.is_empty() && title_w > TITLE_MIN_PILL_W {
                    title_el = title_el.child(div().flex_1().truncate().child(title));
                }
                title_pill = Some(title_el.into_any_element());
            }
            let open_el = if desktop_open_menu {
                super::link_popup::render_open_doc_split_button(
                    "embed-tb-open",
                    "embed-tb-open-menu",
                    ui::snap_id!("overlay.embed_toolbar.open"),
                    ui::snap_id!("overlay.embed_toolbar.open_menu_trigger"),
                    ui::snap_id!("overlay.embed_toolbar"),
                    OpenTarget::Edgeless,
                    scene.locale,
                    false,
                    open_menu_open,
                    true,
                    btn,
                    action(EmbedToolbarAction::Open),
                    action(EmbedToolbarAction::ToggleOpenMenu),
                    self.toolbar_bounds.measure("embed-tb-open", open_menu_open),
                    palette,
                    cx,
                )
            } else {
                super::link_popup::render_open_doc_single_button(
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
            };
            action_groups_els.push(vec![open_el]);
            cursor_x += if touch {
                title_w + open_w + 2.0 * (group_gap + sep_w + group_gap)
            } else {
                open_w + group_gap + sep_w + group_gap
            };
        }
        let copy_el = toolbar_icon_button(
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
        );
        cursor_x += btn + group_gap + sep_w + group_gap;
        let cap_ink = if has_caption {
            palette.brand
        } else {
            palette.icon
        };
        let caption_el = toolbar_icon_button(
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
        );
        let more_x = actions_rect.right() - TOOLBAR_CHROME_BORDER - TOOLBAR_CHROME_PX - btn;
        let more_ink = if more_open {
            palette.brand
        } else {
            palette.icon
        };
        let bar_clip = intersect_flow_rect(actions_rect, vp);
        let more = self.trigger_bounds.probe(
            TriggerKey::ToolbarButton("embed", "embed-tb-more"),
            scene.pane_origin,
            bar_clip,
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
                    block_id_owned.clone(),
                )),
                palette,
                cx,
            ),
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
            .child(super::toolbar_separator(palette))
            .child(more)
        } else {
            let mut desktop_actions = action_groups_els;
            desktop_actions.push(vec![copy_el]);
            desktop_actions.push(vec![caption_el]);
            let strip = self.scroll_toolbar(
                "embed",
                (strip_vis_w, height - 2.0 * TOOLBAR_CHROME_BORDER),
                action_inner_w,
                scene.direction.is_rtl(),
                append_toolbar_groups(
                    div().flex().items_center().gap(px(group_gap)),
                    desktop_actions,
                    palette,
                ),
                cx,
            );
            let actions_pill = div()
                .flex_none()
                .h(px(height))
                .px(px(TOOLBAR_CHROME_PX))
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .bg(chrome_panel_bg(palette))
                .shadow(palette.theme.shadows("--affine-menu-shadow").into())
                .block_mouse_except_scroll()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .items_center()
                .gap(px(group_gap))
                .child(self.toolbar_bounds.measure("embed", open_menu_open))
                .when_some(split_probe, |el, probe| el.child(probe))
                .child(strip)
                .child(super::toolbar_separator(palette))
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
                    .child(actions_pill)
                    .child(spacer)
                    .when_some(title_pill, |el, pill| el.child(pill))
            } else {
                container
                    .when_some(title_pill, |el, pill| el.child(pill))
                    .child(spacer)
                    .child(actions_pill)
            }
        };
        let mut out = vec![bar.into_any_element()];

        if let Some((menu_rect, panel)) = open_dropdown {
            self.block_submenu_measure
                .set(MeasuredOverlayRect::Visible(menu_rect));
            out.push(panel);
        } else if more_open {
            let Some(trigger) = self
                .trigger_bounds
                .take(&TriggerKey::ToolbarButton("embed", "embed-tb-more"))
            else {
                self.close_block_submenu();
                return out;
            };
            self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
            let has_link = target_groups > 0;
            let mut panel = measured_toolbar_dropdown_body(
                "embed-more-menu",
                TOOLBAR_MENU_MIN_W,
                vp,
                1.0,
                true,
                ui::snap_id!("overlay.embed_toolbar.more_menu"),
                ui::snap_id!("overlay.embed_toolbar"),
                palette,
            );
            if has_link {
                panel = panel
                    .child(toolbar_menu_row(
                        "embed-more-copy-link",
                        ui::snap_id!("overlay.embed_toolbar.more.copy_link"),
                        ui::snap_id!("overlay.embed_toolbar.more_menu"),
                        Key::EditorCommonCopyOriginalLink.t(scene.locale),
                        icon("LinkIcon", TOOLBAR_MENU_ICON, palette.icon).into_any_element(),
                        false,
                        MenuActionVariant::Normal,
                        true,
                        action(EmbedToolbarAction::CopyOriginalLink),
                        palette,
                        cx,
                    ))
                    .child(menu_horizontal_separator(palette));
            }
            panel = panel.child(toolbar_menu_row(
                "embed-more-delete",
                ui::snap_id!("overlay.embed_toolbar.more.delete"),
                ui::snap_id!("overlay.embed_toolbar.more_menu"),
                Key::EditorCommonDelete.t(scene.locale),
                icon("DeleteIcon", TOOLBAR_MENU_ICON, palette.icon).into_any_element(),
                false,
                MenuActionVariant::Destructive,
                true,
                action(EmbedToolbarAction::Delete),
                palette,
                cx,
            ));
            out.push(mount_measured_dropdown(
                dismiss_submenu_outside(panel, actions_rect, cx),
                trigger,
                TOOLBAR_MENU_MIN_W,
                vp,
                scene.direction,
                true,
                std::rc::Rc::clone(&self.block_submenu_measure),
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{
        BlockNode, MindmapLayoutType, MindmapStyle, RichText, SurfaceElement, SurfaceMindmap,
    };

    use super::*;

    #[test]
    fn surface_ref_toolbar_title_icon_follows_the_live_target() {
        let element = |id: &str, kind| SurfaceElement {
            id: id.to_string(),
            index: "a0".into(),
            hidden: false,
            locked_by_self: false,
            seed: 1,
            rotate: 0.0,
            props: BTreeMap::new(),
            kind,
        };
        let node = |id: &str, flavour: &str, content, children| BlockNode {
            id: id.into(),
            flavour: flavour.into(),
            version: Some(1),
            content,
            props: BTreeMap::new(),
            children,
        };
        let elements = vec![
            element(
                "group",
                SurfaceElementKind::Group {
                    title: RichText::default(),
                    children: Vec::new(),
                },
            ),
            element(
                "mindmap",
                SurfaceElementKind::Mindmap(SurfaceMindmap {
                    layout_type: MindmapLayoutType::Right,
                    style: MindmapStyle::One,
                    nodes: BTreeMap::new(),
                }),
            ),
            element(
                "other",
                SurfaceElementKind::Unknown {
                    element_type: "other".into(),
                },
            ),
        ];
        let frame = node(
            "frame",
            "affine:frame",
            BlockContent::Frame {
                title: RichText::default(),
                xywh: "[0,0,100,100]".into(),
            },
            vec![],
        );
        let surface = node(
            "surface",
            "affine:surface",
            BlockContent::Surface {
                element_count: elements.len(),
                elements,
            },
            vec![frame],
        );
        let snapshot = PageSnapshot {
            doc_id: "page".into(),
            root: Some(surface),
            detached: vec![],
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        };

        for (id, icon) in [
            ("frame", Some("FrameIcon")),
            ("group", Some("GroupIcon")),
            ("mindmap", Some("MindmapIcon")),
            ("other", Some("EdgelessIcon")),
            ("missing", None),
        ] {
            assert_eq!(
                surface_ref_title(&snapshot, id, Locale::En).map(|(actual, _)| actual),
                icon
            );
        }
    }
}
