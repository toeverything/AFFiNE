//! Page-mode `affine:surface-ref` toolbar (`surface-ref` `configs/toolbar.ts` and the AFFiNE
//! `createSurfaceRefToolbarConfig`): the target title, `Open in edgeless` with its `Open ▾`
//! menu, `Copy`, `Caption`, and a More menu with `Copy original link` and `Delete`. On a
//! desktop pointer the toolbar also shows after a `500 ms` hover (`surface-ref-block.ts`
//! `_initHover`).

mod bar;
mod layout;
#[cfg(test)]
mod tests;

use blocksuite_playground_doc::read::PageSnapshot;
use ui::{AnyElement, ClickEvent, Context, MouseButton, div, prelude::*, px};

use crate::{
    block_flow::{FlowKind, FlowRect, FormFactor},
    directory::{SurfaceRefTargetKind, surface_ref_target_info},
    i18n::{Key, Locale},
    theme::Palette,
};

use super::*;

pub(super) const TITLE_ICON: f32 = 16.0;
pub(super) const TITLE_PAD_X: f32 = 4.0;
pub(super) const TITLE_GAP: f32 = 4.0;
pub(super) const INNER_INSET: f32 = 8.0;
pub(super) const INNER_BTN_H: f32 = 24.0;
pub(super) const INNER_ICON_SIZE: f32 = 16.0;
pub(super) const INNER_BTN_GAP: f32 = 4.0;
pub(super) const INNER_OPEN_MENU_W: f32 = 40.0;
pub(super) const TITLE_MIN_PILL_W: f32 = 2.0 * TITLE_PAD_X + TITLE_ICON;
pub(super) const TITLE_MAX_W_TOUCH: f32 = 180.0;

/// Surface fill matching JS `0.27.5` `var(--affine-white)` on inner toolbar chips and title pills.
pub(super) fn inner_surface_bg(palette: &Palette) -> ui::Hsla {
    palette
        .theme
        .css_var("--affine-white")
        .unwrap_or(palette.panel)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn inner_toolbar_button<V: OverlayHost>(
    id: &'static str,
    snap_id: ui::SnapshotId,
    tooltip: &'static str,
    rect: FlowRect,
    active: bool,
    active_bg: bool,
    children: Vec<AnyElement>,
    on_click_event: OverlayEvent,
    palette: &Palette,
    cx: &mut Context<V>,
) -> AnyElement {
    let hover_bg = palette.hover;
    let tooltip_spec = ToolbarTooltip {
        label: tooltip,
        anchor_screen: rect,
    };
    let hover_overlay = div()
        .absolute()
        .inset_0()
        .rounded(px(4.0))
        .when(active_bg, |el| el.bg(hover_bg))
        .group_hover(id, move |s| s.bg(hover_bg));
    div()
        .id(id)
        .group(id)
        .relative()
        .flex_none()
        .w(px(rect.w))
        .h(px(INNER_BTN_H))
        .px(px(4.0))
        .rounded(px(4.0))
        .bg(inner_surface_bg(palette))
        .shadow(palette.theme.shadows("--affine-button-shadow").into())
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .block_mouse_except_scroll()
        .on_mouse_move(emit_val(
            cx,
            OverlayEvent::SetToolbarTooltip(Some(tooltip_spec)),
        ))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
            view.dispatch_overlay(OverlayEvent::SetToolbarTooltip(None), window, cx);
            view.dispatch_overlay(on_click_event.clone(), window, cx);
        }))
        .snapshot(snap_id, Some(ui::snap_id!("overlay.embed_toolbar")))
        .snapshot_focused(active)
        .snapshot_text(tooltip)
        .child(hover_overlay)
        .children(children)
        .into_any_element()
}

/// Icon and title of the live target shown in the surface reference toolbar.
fn surface_ref_title(
    snapshot: &PageSnapshot,
    reference: &str,
    locale: Locale,
) -> Option<(&'static str, String)> {
    let info = surface_ref_target_info(snapshot, reference)?;
    let title = match info.kind {
        SurfaceRefTargetKind::OtherBlock => Key::EditorSurfaceRefElement.t(locale).to_string(),
        _ => info.title.unwrap_or_default(),
    };
    Some((info.icon, title))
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

        let Some(geom) = layout::compute_surface_ref_layout(
            scene,
            block_world,
            target.as_ref(),
            vp,
            touch,
            desktop_open_menu,
        ) else {
            if open_menu_open || more_open {
                self.close_block_submenu();
            }
            return Vec::new();
        };
        self.embed_toolbar_rect = Some(geom.actions_rect);

        let (_, allow_split, _) = super::link_popup::desktop_open_items_available(self, scene);
        let split_probe =
            open_menu_open.then(|| super::link_popup::viewport_split_probe(self, allow_split));
        let open_dropdown = open_menu_open.then(|| {
            super::link_popup::render_open_doc_dropdown(
                self,
                scene,
                "embed",
                "embed-tb-open",
                geom.actions_rect,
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

        let bar = self.build_surface_ref_bar(
            scene,
            &block_id_owned,
            target,
            &geom,
            vp,
            touch,
            desktop_open_menu,
            open_menu_open,
            more_open,
            has_caption,
            split_probe,
            &action,
            palette,
            cx,
        );
        let mut out = vec![bar];

        if let Some((menu_rect, panel)) = open_dropdown {
            self.block_submenu_measure
                .set(MeasuredOverlayRect::Visible(menu_rect));
            out.push(panel);
        } else if more_open
            && let Some(panel) = self.render_surface_ref_more_menu(
                scene,
                geom.actions_rect,
                vp,
                geom.target_groups > 0,
                &action,
                palette,
                cx,
            )
        {
            out.push(panel);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn render_surface_ref_more_menu<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        actions_rect: FlowRect,
        vp: FlowRect,
        has_link: bool,
        action: &impl Fn(EmbedToolbarAction) -> OverlayEvent,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let Some(trigger) = self
            .trigger_bounds
            .take(&TriggerKey::ToolbarButton("embed", "embed-tb-more"))
        else {
            self.close_block_submenu();
            return None;
        };
        self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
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
                    icon("LinkIcon", MENU_ICON_SIZE, palette.icon).into_any_element(),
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
            toolbar_menu_icon(
                &ui_tokens::icons::DELETE,
                MenuActionVariant::Destructive,
                palette,
            ),
            false,
            MenuActionVariant::Destructive,
            true,
            action(EmbedToolbarAction::Delete),
            palette,
            cx,
        ));
        Some(mount_measured_dropdown(
            dismiss_submenu_outside(panel, actions_rect, cx),
            trigger,
            TOOLBAR_MENU_MIN_W,
            vp,
            scene.direction,
            true,
            std::rc::Rc::clone(&self.block_submenu_measure),
        ))
    }
}
