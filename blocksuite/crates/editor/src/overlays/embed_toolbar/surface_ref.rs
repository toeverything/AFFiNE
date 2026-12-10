//! Page-mode `affine:surface-ref` toolbar (`surface-ref` `configs/toolbar.ts` and the AFFiNE
//! `createSurfaceRefToolbarConfig`): the target title, `Open in edgeless` with its `Open ▾`
//! menu, `Copy`, `Caption`, and a More menu with `Copy original link` and `Delete`. On a
//! desktop pointer the toolbar also shows after a `500 ms` hover (`surface-ref-block.ts`
//! `_initHover`).

use blocksuite_playground_doc::read::{BlockContent, PageSnapshot, SurfaceElementKind};
use ui::{AnyElement, Context, FontWeight, MouseButton, div, prelude::*, px};

use crate::{
    block_flow::{FlowKind, FlowRect, FormFactor},
    i18n::Key,
    surface::surface_ref_icon,
    theme::{Palette, TYPOGRAPHY},
};

use super::*;

const TITLE_ICON: f32 = 16.0;
const TITLE_PAD_X: f32 = 4.0;
const TITLE_GAP: f32 = 4.0;
const TITLE_MAX_W: f32 = 180.0;

/// Icon and title of the whiteboard element an `affine:surface-ref` points to, as
/// `SurfaceRefToolbarTitle` shows them: a frame or group title, the root text of a mind map,
/// and no title for other elements. `None` when the element does not exist.
fn surface_ref_title(snapshot: &PageSnapshot, reference: &str) -> Option<(&'static str, String)> {
    let root = snapshot.root.as_ref()?;
    for node in root.walk() {
        match &node.content {
            BlockContent::Frame { title, .. } if node.id == reference => {
                return Some((
                    surface_ref_icon("affine:frame").name,
                    title.plain.trim().to_string(),
                ));
            }
            BlockContent::Surface { elements, .. } => {
                let Some(target) = elements.iter().find(|e| e.id == reference) else {
                    continue;
                };
                return Some(match &target.kind {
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
                                SurfaceElementKind::Shape(shape) => {
                                    Some(shape.text.plain.trim().to_string())
                                }
                                _ => None,
                            })
                            .unwrap_or_default();
                        (surface_ref_icon("mindmap").name, root_text)
                    }
                    _ => (surface_ref_icon("").name, String::new()),
                });
            }
            _ => {}
        }
    }
    None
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
        let target = surface_ref_title(owner, reference);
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

        let title_w = target.as_ref().map_or(0.0, |(_, title)| {
            let text_w = (title.chars().count() as f32 * 6.6).min(TITLE_MAX_W);
            let text_w = if title.is_empty() {
                0.0
            } else {
                TITLE_GAP + text_w
            };
            (2.0 * TITLE_PAD_X + TITLE_ICON + text_w).round()
        });
        let open_w = match (&target, desktop_open_menu) {
            (None, _) => 0.0,
            (Some(_), true) => OpenTarget::Edgeless.split_width(),
            (Some(_), false) => OpenTarget::Edgeless.button_width(),
        };
        // Title and Open when the element exists, Copy, Caption, then the pinned More button.
        let target_groups = if target.is_some() { 2usize } else { 0 };
        let items_total = title_w + open_w + 2.0 * btn;
        let groups_n = target_groups + 2;
        let inner_w =
            items_total + (groups_n - 1) as f32 * sep_w + (2 * groups_n - 2) as f32 * group_gap;
        let pinned = btn + sep_w + 2.0 * group_gap;
        let chrome_x = 2.0 * (TOOLBAR_CHROME_PX + TOOLBAR_CHROME_BORDER);
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(1.0);
        let block_screen = scene.world_to_screen(&block_world);
        let width = if touch {
            (inner_w + pinned + chrome_x).min(max_w)
        } else {
            block_screen.w
        }
        .round();
        let height = btn.max(TOOLBAR_CHROME_HEIGHT) + 2.0 * TOOLBAR_CHROME_BORDER;
        let rect = if touch {
            super::helpers::place_touch_docked_toolbar(vp, width, height)
        } else {
            FlowRect::new(block_screen.x, block_screen.y, width, height)
        };
        self.embed_toolbar_rect = Some(rect);

        let (_, allow_split, _) = super::link_popup::desktop_open_items_available(self, scene);
        let split_probe =
            open_menu_open.then(|| super::link_popup::viewport_split_probe(self, allow_split));
        let open_dropdown = open_menu_open.then(|| {
            super::link_popup::render_open_doc_dropdown(
                self,
                scene,
                "embed",
                "embed-tb-open",
                rect,
                1.0,
                true,
                false,
                "overlay.embed_toolbar",
                "overlay.embed_toolbar.open_menu",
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

        let btn_y = rect.y + (height - btn) * 0.5;
        let mut cursor_x = rect.x + TOOLBAR_CHROME_BORDER + TOOLBAR_CHROME_PX;
        let mut groups: Vec<Vec<AnyElement>> = Vec::new();
        if let Some((title_icon, title)) = target {
            let mut title_el = div()
                .id("embed-tb-title")
                .flex_none()
                .w(px(title_w))
                .h(px(24.0))
                .px(px(TITLE_PAD_X))
                .rounded(px(4.0))
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(TITLE_GAP))
                .bg(chrome_panel_bg(palette))
                .shadow(palette.theme.shadows("--affine-button-shadow").into())
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .snapshot(
                    ui::snap_id!("overlay.embed_toolbar.title"),
                    Some("overlay.embed_toolbar"),
                )
                .snapshot_text(&title)
                .child(icon(title_icon, TITLE_ICON, palette.icon).into_any_element());
            if !title.is_empty() {
                title_el = title_el.child(div().flex_1().truncate().child(title));
            }
            let open_el = if desktop_open_menu {
                super::link_popup::render_open_doc_split_button(
                    "embed-tb-open",
                    "embed-tb-open-menu",
                    ui::snap_id!("overlay.embed_toolbar.open"),
                    ui::snap_id!("overlay.embed_toolbar.open_menu_trigger"),
                    "overlay.embed_toolbar",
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
                    "overlay.embed_toolbar",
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
            groups.push(vec![title_el.into_any_element()]);
            groups.push(vec![open_el]);
            cursor_x += title_w + open_w + 2.0 * (group_gap + sep_w + group_gap);
        }
        let copy_el = toolbar_icon_button(
            "embed-tb-copy",
            ui::snap_id!("overlay.embed_toolbar.copy"),
            "overlay.embed_toolbar",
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
            "overlay.embed_toolbar",
            Key::EditorCommonCaption.t(scene.locale),
            FlowRect::new(cursor_x, btn_y, btn, btn),
            has_caption,
            true,
            chrome_icon(ChromeIcon::Caption, TOOLBAR_CHROME_ICON, cap_ink),
            action(EmbedToolbarAction::Caption),
            palette,
            cx,
        );
        cursor_x += btn + group_gap + sep_w + group_gap;
        let more_ink = if more_open {
            palette.brand
        } else {
            palette.icon
        };
        let bar_clip = intersect_flow_rect(rect, vp);
        let more = self.trigger_bounds.probe(
            TriggerKey::ToolbarButton("embed", "embed-tb-more"),
            scene.pane_origin,
            bar_clip,
            toolbar_icon_button(
                "embed-tb-more",
                ui::snap_id!("overlay.embed_toolbar.more"),
                "overlay.embed_toolbar",
                Key::EditorCommonMore.t(scene.locale),
                FlowRect::new(cursor_x, btn_y, btn, btn),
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

        let strip = self.scroll_toolbar(
            "embed",
            (
                (width - chrome_x - pinned).max(1.0).min(inner_w),
                height
                    - if touch {
                        2.0 * TOOLBAR_CHROME_BORDER
                    } else {
                        4.0
                    },
            ),
            inner_w,
            scene.direction.is_rtl(),
            append_toolbar_groups(
                div().flex().items_center().gap(px(group_gap)),
                groups
                    .into_iter()
                    .chain([vec![copy_el], vec![caption_el]])
                    .collect(),
                palette,
            ),
            cx,
        );
        let bar = if touch {
            toolbar_chrome_container(
                "embed-toolbar",
                rect,
                1.0,
                true,
                ui::snap_id!("overlay.embed_toolbar"),
                palette,
            )
        } else {
            place(rect)
                .id("embed-toolbar")
                .pt(px(4.0))
                .px(px(TOOLBAR_CHROME_PX))
                .flex()
                .items_center()
                .child(div().flex_1())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .snapshot("overlay.embed_toolbar", Some("root.canvas"))
        }
        .child(self.toolbar_bounds.measure("embed", open_menu_open))
        .when_some(split_probe, |el, probe| el.child(probe))
        .gap(px(group_gap))
        .child(strip)
        .child(super::toolbar_separator(palette))
        .child(more);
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
                "overlay.embed_toolbar",
                palette,
            );
            if has_link {
                panel = panel
                    .child(toolbar_menu_row(
                        "embed-more-copy-link",
                        ui::snap_id!("overlay.embed_toolbar.more.copy_link"),
                        "overlay.embed_toolbar.more_menu",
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
                "overlay.embed_toolbar.more_menu",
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
                dismiss_submenu_outside(panel, rect, cx),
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
        };

        for (id, icon) in [
            ("frame", Some("FrameIcon")),
            ("group", Some("GroupIcon")),
            ("mindmap", Some("MindmapIcon")),
            ("other", Some("EdgelessIcon")),
            ("missing", None),
        ] {
            assert_eq!(
                surface_ref_title(&snapshot, id).map(|(actual, _)| actual),
                icon
            );
        }
    }
}
