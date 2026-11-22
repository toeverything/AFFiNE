//! Shared `Open ▾` dropdown menu, host capabilities, and viewport split probe
//! for `@reference` (`link_popup`) and `EmbedLinkedDoc` / Page `EmbedSyncedDoc` (`embed_toolbar`).

use ui::{
    AnyElement, Context, FontWeight, MouseButton, ScrollEvent, SharedString, SnapshotId, canvas,
    div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    OpenTarget,
    open_target::{OPEN_CHEVRON_BUTTON_WIDTH, OPEN_SPLIT_GAP},
    *,
};

/// Minimum window width (`px`) required to offer `Open in split view`.
pub(crate) const SPLIT_VIEW_MIN_VIEWPORT_WIDTH: f32 = 640.0;
/// Dropdown menu width matching JS `0.27.5` `OpenDocDropdownMenu` (`264px`).
pub(crate) const OPEN_DOC_MENU_WIDTH: f32 = 264.0;

pub(crate) fn embed_open_menu_flag(overlays: &Overlays, block_id: &str) -> bool {
    overlays
        .open_doc_menu
        .borrow()
        .embed_open_menu_block
        .as_deref()
        == Some(block_id)
}

pub(crate) fn clear_embed_open_menu_if_not(overlays: &Overlays, active_block: Option<&str>) {
    let mut menu = overlays.open_doc_menu.borrow_mut();
    if active_block.is_none_or(|id| menu.embed_open_menu_block.as_deref() != Some(id)) {
        menu.embed_open_menu_block = None;
    }
}

pub(crate) fn link_open_menu_flag(overlays: &Overlays) -> bool {
    overlays.open_doc_menu.borrow().link_open_menu_open
}

pub(crate) fn clear_link_open_menu(overlays: &Overlays) {
    overlays.open_doc_menu.borrow_mut().link_open_menu_open = false;
}

pub(crate) fn link_target_mode(overlays: &Overlays) -> Option<String> {
    overlays.open_doc_menu.borrow().link_target_mode.clone()
}

pub(crate) fn reference_target_mode_from_scene(
    overlays: &Overlays,
    scene: &OverlayScene<'_>,
) -> Option<String> {
    overlays.link_popup.as_ref().and_then(|p| match &p.target {
        LinkPopupTarget::Reference {
            block_id,
            utf16_offset,
            page_id,
            ..
        } => {
            let offset = *utf16_offset as u64;
            scene
                .layout
                .block(block_id)
                .and_then(|b| b.body.text.as_ref())
                .and_then(|t| match &t.layout {
                    crate::block_flow::FlowTextLayout::Rich(rich) => rich
                        .inline_decorations()
                        .iter()
                        .find(|d| {
                            matches!(
                                &d.kind,
                                crate::rich_text::DecorationKind::ReferenceChip(r)
                                    if r.page_id == *page_id
                                        && (d.source_utf16.start == offset
                                            || d.source_utf16.contains(&offset))
                            )
                        })
                        .and_then(|d| match &d.kind {
                            crate::rich_text::DecorationKind::ReferenceChip(r) => {
                                r.params.as_ref().and_then(|pm| pm.mode.clone())
                            }
                            _ => None,
                        }),
                    crate::block_flow::FlowTextLayout::Plain(_) => None,
                })
                .or_else(|| link_target_mode(overlays))
        }
        LinkPopupTarget::Link { .. } => None,
    })
}

pub(crate) fn build_link_popup_open_dropdown<V: OverlayHost>(
    overlays: &Overlays,
    scene: &OverlayScene<'_>,
    placed_rect: FlowRect,
    raw_progress: f32,
    same_doc: bool,
    palette: &Palette,
    cx: &mut Context<V>,
) -> (FlowRect, AnyElement) {
    render_open_doc_dropdown(
        overlays,
        scene,
        "link",
        "link-popup-open-menu",
        placed_rect,
        raw_progress.max(0.01),
        true,
        same_doc,
        ui::snap_id!("overlay.link_popup"),
        ui::snap_id!("overlay.link_popup.open_menu_panel"),
        OpenDocMenuConfig {
            target: OpenTarget::Doc,
            panel_id: "link-popup-open-menu-panel",
            row_prefix: "link-popup-open",
            panel_snap: ui::snap_id!("overlay.link_popup.open_menu_panel"),
            active_snap: ui::snap_id!("overlay.link_popup.open_menu.active_view"),
            new_tab_snap: ui::snap_id!("overlay.link_popup.open_menu.new_tab"),
            split_snap: ui::snap_id!("overlay.link_popup.open_menu.split_view"),
            peek_snap: ui::snap_id!("overlay.link_popup.open_menu.center_peek"),
            active_event: OverlayEvent::LinkPopupAction(LinkPopupAction::Open),
            new_tab_event: OverlayEvent::LinkPopupAction(LinkPopupAction::OpenInNewTab),
            split_event: OverlayEvent::LinkPopupAction(LinkPopupAction::OpenInSplitView),
            peek_event: OverlayEvent::LinkPopupAction(LinkPopupAction::OpenInCenterPeek),
        },
        palette,
        cx,
    )
}

pub(crate) fn clear_link_target_mode(overlays: &Overlays) {
    overlays.open_doc_menu.borrow_mut().link_target_mode = None;
}

impl OpenDocMenuState {
    fn clamp_scroll_to_content(&mut self, content_h: f32, inner_h: f32) -> f32 {
        self.menu_max_scroll = (content_h - inner_h).max(0.0);
        self.menu_scroll = self.menu_scroll.min(self.menu_max_scroll);
        self.menu_scroll
    }
}

impl Overlays {
    /// Configure desktop open-doc menu capabilities (`new_tab`, `split_view`, `center_peek`).
    pub fn set_open_doc_capabilities(
        &mut self,
        desktop_open_menu: bool,
        new_tab: bool,
        split_view: bool,
        center_peek: bool,
        _in_peek: bool,
    ) {
        self.open_doc_menu.get_mut().caps = OpenDocHostCapabilities {
            desktop_open_menu,
            new_tab,
            split_view,
            center_peek,
        };
    }

    /// Record optional target mode (`"page"` / `"edgeless"`) for the active `@reference` popup.
    pub fn set_link_popup_target_mode(&mut self, mode: Option<String>) {
        self.open_doc_menu.get_mut().link_target_mode = mode;
    }

    /// Whether the `Open ▾` dropdown is currently open for embed `block_id`.
    pub fn is_embed_open_menu_open(&self, block_id: &str) -> bool {
        matches!(
            &self.block_submenu,
            Some(BlockToolbarSubmenu::EmbedView(id)) if id == block_id
        ) && embed_open_menu_flag(self, block_id)
    }

    /// Toggle the `Open ▾` dropdown for embed `block_id`.
    pub fn toggle_embed_open_menu(&mut self, block_id: &str) -> bool {
        if self.is_embed_open_menu_open(block_id) {
            self.close_block_submenu();
            clear_embed_open_menu_if_not(self, None);
            false
        } else {
            self.hovered_tooltip = None;
            let menu = self.open_doc_menu.get_mut();
            menu.embed_open_menu_block = Some(block_id.to_owned());
            menu.menu_scroll = 0.0;
            self.block_submenu = Some(BlockToolbarSubmenu::EmbedView(block_id.to_owned()));
            self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
            true
        }
    }

    /// Switch from `Open ▾` to the embed view conversion dropdown for `block_id`.
    pub fn open_embed_view_menu(&mut self, block_id: &str) {
        self.hovered_tooltip = None;
        clear_embed_open_menu_if_not(self, None);
        self.block_submenu = Some(BlockToolbarSubmenu::EmbedView(block_id.to_owned()));
        self.block_submenu_measure.set(MeasuredOverlayRect::Pending);
    }

    /// Whether the `Open ▾` dropdown is currently open on the `@reference` capsule.
    pub fn is_link_open_menu_open(&self) -> bool {
        self.block_submenu == Some(BlockToolbarSubmenu::LinkPopupView) && link_open_menu_flag(self)
    }

    /// Toggle the `Open ▾` dropdown on the `@reference` capsule.
    pub fn toggle_link_open_menu(&mut self) -> bool {
        if self.is_link_open_menu_open() {
            self.close_block_submenu();
            clear_link_open_menu(self);
            false
        } else {
            self.hovered_tooltip = None;
            let menu = self.open_doc_menu.get_mut();
            menu.link_open_menu_open = true;
            menu.menu_scroll = 0.0;
            self.block_submenu = Some(BlockToolbarSubmenu::LinkPopupView);
            true
        }
    }

    /// Return the new-tab, split-view, and center-peek options for a host viewport.
    pub fn open_doc_destinations_for_viewport(
        &self,
        is_touch: bool,
        viewport_width: f32,
    ) -> (bool, bool, bool) {
        open_doc_destinations(
            is_touch,
            self.open_doc_menu.borrow().caps,
            split_view_fits(viewport_width),
        )
    }

    /// Switch from `@reference` `Open ▾` to the inline/card/embed view dropdown.
    pub fn switch_link_open_menu_to_view(&mut self) {
        self.hovered_tooltip = None;
        clear_link_open_menu(self);
        self.block_submenu = Some(BlockToolbarSubmenu::LinkPopupView);
    }
}

pub(crate) fn viewport_split_probe(overlays: &Overlays, split_rendered: bool) -> AnyElement {
    let menu = overlays.open_doc_menu.borrow();
    let measured = menu.viewport_split_allowed.get_or_init(Rc::default).clone();
    canvas(
        move |_, window, _| {
            let allowed = split_view_fits(f32::from(window.viewport_size().width));
            if measured.replace(Some(allowed)) != Some(allowed) && allowed != split_rendered {
                window.refresh();
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

fn split_view_fits(viewport_width: f32) -> bool {
    viewport_width >= SPLIT_VIEW_MIN_VIEWPORT_WIDTH
}

fn open_doc_destinations(
    is_touch: bool,
    caps: OpenDocHostCapabilities,
    viewport_split_allowed: bool,
) -> (bool, bool, bool) {
    if is_touch || !caps.desktop_open_menu {
        return (false, false, false);
    }
    (
        caps.new_tab,
        caps.split_view && viewport_split_allowed,
        caps.center_peek,
    )
}

/// Whether the desktop split `Open | ▾` dropdown menu is active for this scene/host.
pub(crate) fn desktop_open_menu_active(overlays: &Overlays, scene: &OverlayScene<'_>) -> bool {
    let (tab, split, peek) = open_doc_destinations(
        scene.is_touch || scene.form_factor.is_touch_form_factor(),
        overlays.open_doc_menu.borrow().caps,
        true,
    );
    tab || split || peek
}

/// Returns `(new_tab, split_view, center_peek)` allowed for the current host and viewport.
pub(crate) fn desktop_open_items_available(
    overlays: &Overlays,
    scene: &OverlayScene<'_>,
) -> (bool, bool, bool) {
    let menu = overlays.open_doc_menu.borrow();
    let viewport_split_allowed = menu
        .viewport_split_allowed
        .get()
        .and_then(|measured| measured.get())
        .unwrap_or_else(|| split_view_fits(f32::from(scene.pane_origin.x) + scene.window.0));
    open_doc_destinations(
        scene.is_touch || scene.form_factor.is_touch_form_factor(),
        menu.caps,
        viewport_split_allowed,
    )
}

pub(crate) fn is_same_open_doc(
    scene: &OverlayScene<'_>,
    target_doc_id: &str,
    target_mode: Option<&str>,
) -> bool {
    is_same_open_doc_target(
        &scene.snapshot.doc_id,
        scene.screen_transform.is_some(),
        target_doc_id,
        target_mode,
    )
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_open_doc_single_button<V: OverlayHost>(
    id: &'static str,
    snap_id: SnapshotId,
    snap_parent: SnapshotId,
    target: OpenTarget,
    locale: Locale,
    same_doc: bool,
    interactive: bool,
    height: f32,
    on_open_event: OverlayEvent,
    palette: &Palette,
    cx: &mut Context<V>,
) -> AnyElement {
    render_open_doc_single_button_inner(
        id,
        target,
        locale,
        same_doc,
        interactive,
        height,
        on_open_event,
        palette,
        cx,
    )
    .snapshot(snap_id, Some(snap_parent))
    .snapshot_focused(false)
    .snapshot_text(target.button_label(locale))
    .into_any_element()
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_open_doc_split_button<V: OverlayHost>(
    open_id: &'static str,
    menu_id: &'static str,
    open_snap: SnapshotId,
    menu_snap: SnapshotId,
    snap_parent: SnapshotId,
    target: OpenTarget,
    locale: Locale,
    same_doc: bool,
    menu_open: bool,
    interactive: bool,
    height: f32,
    on_open_event: OverlayEvent,
    on_toggle_menu_event: OverlayEvent,
    measure: AnyElement,
    palette: &Palette,
    cx: &mut Context<V>,
) -> AnyElement {
    // `SnapshotId` is `Copy` in plain lib builds, but `!Copy` under `test`/`harness`.
    #[allow(clippy::clone_on_copy)]
    let open_parent = snap_parent.clone();
    let left = render_open_doc_single_button_inner(
        open_id,
        target,
        locale,
        same_doc,
        interactive,
        height,
        on_open_event,
        palette,
        cx,
    )
    .snapshot(open_snap, Some(open_parent))
    .snapshot_focused(false)
    .snapshot_text(target.button_label(locale));
    let right = render_open_doc_chevron_inner(
        menu_id,
        menu_open,
        interactive,
        height,
        on_toggle_menu_event,
        palette,
        cx,
    )
    .snapshot(menu_snap, Some(snap_parent))
    .snapshot_focused(menu_open)
    .snapshot_text(Key::EditorOpenDocMenuOpenMenu.t(locale));
    div()
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(OPEN_SPLIT_GAP))
        .child(measure)
        .child(left)
        .child(right)
        .into_any_element()
}

fn render_open_doc_single_button_inner<V: OverlayHost>(
    id: &'static str,
    target: OpenTarget,
    locale: Locale,
    same_doc: bool,
    interactive: bool,
    height: f32,
    on_open_event: OverlayEvent,
    palette: &Palette,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let ink = if same_doc {
        palette
            .theme
            .css_var("--affine-text-disable-color")
            .unwrap_or(palette.text_secondary.opacity(0.45))
    } else {
        palette.text_primary
    };
    let hover = palette.hover;
    let mut el = div()
        .id(id)
        .flex_none()
        .w(px(target.button_width()))
        .h(px(height))
        .px(px(6.0))
        .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(4.0))
        .text_size(px(TYPOGRAPHY.font_xs_px))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .child(icon("ExpandFullIcon", 14.0, ink).into_any_element())
        .child(target.button_label(locale));
    if interactive && !same_doc {
        el = el
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit_val(cx, on_open_event));
    } else if interactive {
        el = el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    el
}

fn render_open_doc_chevron_inner<V: OverlayHost>(
    id: &'static str,
    menu_open: bool,
    interactive: bool,
    height: f32,
    on_toggle_menu_event: OverlayEvent,
    palette: &Palette,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let ink = if menu_open {
        palette.brand
    } else {
        palette.icon
    };
    let hover = palette.hover;
    let mut el = div()
        .id(id)
        .flex_none()
        .w(px(OPEN_CHEVRON_BUTTON_WIDTH))
        .h(px(height))
        .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
        .when(menu_open, |s| s.bg(hover))
        .flex()
        .items_center()
        .justify_center()
        .child(chrome_icon(ChromeIcon::ChevronDown, 12.0, ink));
    if interactive {
        el = el
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit_val(cx, on_toggle_menu_event));
    }
    el
}

pub(crate) struct OpenDocMenuConfig {
    pub target: OpenTarget,
    pub panel_id: &'static str,
    pub row_prefix: &'static str,
    pub panel_snap: SnapshotId,
    pub active_snap: SnapshotId,
    pub new_tab_snap: SnapshotId,
    pub split_snap: SnapshotId,
    pub peek_snap: SnapshotId,
    pub active_event: OverlayEvent,
    pub new_tab_event: OverlayEvent,
    pub split_event: OverlayEvent,
    pub peek_event: OverlayEvent,
}

struct MenuRowSpec {
    suffix: &'static str,
    snap_id: SnapshotId,
    label: &'static str,
    shortcut: &'static str,
    icon_name: &'static str,
    disabled: bool,
    event: OverlayEvent,
}

fn prepare_open_doc_menu(
    overlays: &Overlays,
    scene: &OverlayScene<'_>,
    bar_snap: &'static str,
    button_snap: &'static str,
    bar_rect: FlowRect,
    same_doc: bool,
    config: OpenDocMenuConfig,
) -> (FlowRect, Vec<MenuRowSpec>, SnapshotId) {
    let (allow_tab, allow_split, allow_peek) = desktop_open_items_available(overlays, scene);
    let OpenDocMenuConfig {
        target,
        panel_snap,
        active_snap,
        new_tab_snap,
        split_snap,
        peek_snap,
        active_event,
        new_tab_event,
        split_event,
        peek_event,
        ..
    } = config;
    let mut rows = vec![MenuRowSpec {
        suffix: "active-view",
        snap_id: active_snap,
        label: target.menu_label(scene.locale),
        shortcut: "",
        icon_name: "ExpandFullIcon",
        disabled: same_doc,
        event: active_event,
    }];
    if allow_split {
        rows.push(MenuRowSpec {
            suffix: "split-view",
            snap_id: split_snap,
            label: Key::EditorOpenDocMenuOpenInSplitView.t(scene.locale),
            shortcut: Key::EditorOpenDocMenuSplitViewShortcut.t(scene.locale),
            icon_name: "SplitViewIcon",
            disabled: false,
            event: split_event,
        });
    }
    if allow_tab {
        rows.push(MenuRowSpec {
            suffix: "new-tab",
            snap_id: new_tab_snap,
            label: Key::EditorOpenDocMenuOpenInNewTab.t(scene.locale),
            shortcut: Key::EditorOpenDocMenuNewTabShortcut.t(scene.locale),
            icon_name: "OpenInNewIcon",
            disabled: false,
            event: new_tab_event,
        });
    }
    if allow_peek {
        rows.push(MenuRowSpec {
            suffix: "center-peek",
            snap_id: peek_snap,
            label: Key::EditorOpenDocMenuOpenInCenterPeek.t(scene.locale),
            shortcut: Key::EditorOpenDocMenuCenterPeekShortcut.t(scene.locale),
            icon_name: "CenterPeekIcon",
            disabled: false,
            event: peek_event,
        });
    }
    // A window too short for every row clips the menu to its edge margins and scrolls the rows.
    let vp = scene.popover_viewport();
    let menu_h = open_doc_menu_height(rows.len(), vp.h);
    let anchor = overlays.toolbar_bounds.anchor(
        bar_snap,
        button_snap,
        bar_rect,
        OPEN_DOC_MENU_WIDTH,
        scene.direction,
    );
    let placed = place_popover(
        anchor,
        (OPEN_DOC_MENU_WIDTH, menu_h),
        vp,
        Placement::BelowStart,
        4.0,
        POPOVER_EDGE_MARGIN,
    );
    (placed.rect, rows, panel_snap)
}

fn open_doc_menu_height(row_count: usize, viewport_height: f32) -> f32 {
    let chrome_h = 2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER);
    (chrome_h + row_count as f32 * TOOLBAR_MENU_ROW_H)
        .min((viewport_height - 2.0 * POPOVER_EDGE_MARGIN).max(chrome_h + TOOLBAR_MENU_ROW_H))
        .round()
}

#[allow(clippy::too_many_arguments)]
fn open_menu_row_inner<V: OverlayHost>(
    id: SharedString,
    label: SharedString,
    shortcut: &'static str,
    icon_name: &'static str,
    disabled: bool,
    interactive: bool,
    on_click_event: OverlayEvent,
    palette: &Palette,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let disabled_fg = palette
        .theme
        .css_var("--affine-text-disable-color")
        .unwrap_or(palette.text_secondary.opacity(0.45));
    let fg = if disabled {
        disabled_fg
    } else {
        palette.text_primary
    };
    let icon_fg = if disabled { disabled_fg } else { palette.icon };
    let mut item = div()
        .id(id)
        .flex_none()
        .w_full()
        .h(px(TOOLBAR_MENU_ROW_H))
        .px(px(8.0))
        .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_size(px(TYPOGRAPHY.font_sm_px))
        .text_color(fg)
        .child(icon(icon_name, TOOLBAR_MENU_ICON, icon_fg).into_any_element())
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().flex_1().child(label))
                .when(!shortcut.is_empty(), |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(px(TYPOGRAPHY.font_xs_px))
                            .text_color(if disabled {
                                disabled_fg
                            } else {
                                palette.text_secondary
                            })
                            .child(shortcut),
                    )
                }),
        );
    if interactive && !disabled {
        let hover = palette.hover;
        item = item
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit_val(cx, on_click_event));
    } else if interactive {
        item = item.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    item
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_open_doc_dropdown<V: OverlayHost>(
    overlays: &Overlays,
    scene: &OverlayScene<'_>,
    bar_snap: &'static str,
    button_snap: &'static str,
    bar_rect: FlowRect,
    progress: f32,
    interactive: bool,
    same_doc: bool,
    panel_parent: SnapshotId,
    row_parent: SnapshotId,
    config: OpenDocMenuConfig,
    palette: &Palette,
    cx: &mut Context<V>,
) -> (FlowRect, AnyElement) {
    let (panel_id, row_prefix) = (config.panel_id, config.row_prefix);
    let (placed_rect, rows, panel_snap) = prepare_open_doc_menu(
        overlays,
        scene,
        bar_snap,
        button_snap,
        bar_rect,
        same_doc,
        config,
    );
    let content_h = rows.len() as f32 * TOOLBAR_MENU_ROW_H;
    let inner_h = placed_rect.h - 2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER);
    let scroll = overlays
        .open_doc_menu
        .borrow_mut()
        .clamp_scroll_to_content(content_h, inner_h);
    let mut panel = toolbar_dropdown_panel(
        panel_id,
        placed_rect,
        progress,
        interactive,
        panel_snap,
        panel_parent,
        palette,
    );
    if interactive && content_h > inner_h {
        let rect_h = placed_rect.h;
        panel = panel.on_scroll(cx.listener(move |view, event: &ScrollEvent, window, cx| {
            cx.stop_propagation();
            let delta = crate::scroll::wheel_delta(event, rect_h).1;
            view.dispatch_overlay(OverlayEvent::OpenDocMenuScroll { delta }, window, cx);
        }));
    }
    let mut content = div().flex().flex_col().flex_none().mt(px(-scroll));
    for row in rows {
        let label: SharedString = row.label.into();
        // `SnapshotId` is `Copy` in plain lib builds, but `!Copy` under `test`/`harness`.
        #[allow(clippy::clone_on_copy)]
        let item_parent = row_parent.clone();
        let item = open_menu_row_inner(
            format!("{row_prefix}-{}", row.suffix).into(),
            label.clone(),
            row.shortcut,
            row.icon_name,
            row.disabled,
            interactive,
            row.event,
            palette,
            cx,
        )
        .snapshot(row.snap_id, Some(item_parent))
        .snapshot_focused(false)
        .snapshot_text(&label);
        content = content.child(item);
    }
    let panel = panel.child(content);
    let panel = if interactive {
        dismiss_submenu_outside(panel, bar_rect, cx).into_any_element()
    } else {
        panel.into_any_element()
    };
    (placed_rect, panel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_doc_menu_state_is_local_to_each_overlay() {
        let mut first = Overlays::new();
        let mut second = Overlays::new();
        first.set_open_doc_capabilities(true, true, false, false, false);
        second.set_open_doc_capabilities(true, false, true, true, false);
        assert!(first.toggle_embed_open_menu("first"));
        assert!(second.toggle_link_open_menu());
        second.set_link_popup_target_mode(Some("edgeless".into()));

        let first_probe = {
            let menu = first.open_doc_menu.borrow();
            let probe = menu.viewport_split_allowed.get_or_init(Rc::default);
            probe.set(Some(true));
            Rc::downgrade(probe)
        };
        let second_probe = {
            let menu = second.open_doc_menu.borrow();
            let probe = menu.viewport_split_allowed.get_or_init(Rc::default);
            probe.set(Some(false));
            Rc::downgrade(probe)
        };
        first
            .open_doc_menu
            .get_mut()
            .clamp_scroll_to_content(90.0, 60.0);
        assert!(first.scroll_open_doc_menu(-24.0));

        assert_eq!(
            first.open_doc_destinations_for_viewport(false, 640.0),
            (true, false, false)
        );
        assert_eq!(
            second.open_doc_destinations_for_viewport(false, 640.0),
            (false, true, true)
        );
        assert_eq!(
            first_probe.upgrade().and_then(|probe| probe.get()),
            Some(true)
        );
        assert_eq!(
            second_probe.upgrade().and_then(|probe| probe.get()),
            Some(false)
        );
        assert!(first.is_embed_open_menu_open("first"));
        assert!(!second.is_embed_open_menu_open("first"));
        assert!(!first.is_link_open_menu_open());
        assert!(second.is_link_open_menu_open());
        assert_eq!(link_target_mode(&first), None);
        assert_eq!(link_target_mode(&second).as_deref(), Some("edgeless"));
        assert_eq!(first.open_doc_menu.borrow().menu_scroll, 24.0);
        assert_eq!(second.open_doc_menu.borrow().menu_scroll, 0.0);

        drop(first);
        assert!(first_probe.upgrade().is_none());
        assert!(second.is_link_open_menu_open());
        second.reset();
        assert!(!second.is_link_open_menu_open());
        assert_eq!(
            second.open_doc_destinations_for_viewport(false, 640.0),
            (false, true, true)
        );
    }

    #[test]
    fn open_doc_destinations_follow_viewport_touch_and_host_capabilities() {
        let mut overlays = Overlays::new();
        for (desktop, new_tab, split, peek, touch, width, expected) in [
            (true, true, true, true, false, 639.0, (true, false, true)),
            (true, true, true, true, false, 640.0, (true, true, true)),
            (true, true, true, true, true, 640.0, (false, false, false)),
            (false, true, true, true, false, 640.0, (false, false, false)),
            (true, true, false, false, false, 640.0, (true, false, false)),
            (true, false, true, false, false, 640.0, (false, true, false)),
            (true, false, false, true, false, 640.0, (false, false, true)),
        ] {
            overlays.set_open_doc_capabilities(desktop, new_tab, split, peek, false);
            assert_eq!(
                overlays.open_doc_destinations_for_viewport(touch, width),
                expected
            );
        }
    }

    #[test]
    fn same_open_doc_requires_matching_document_and_view() {
        for (target, edgeless, mode, expected) in [
            ("other", false, Some("page"), false),
            ("doc", false, Some("page"), true),
            ("doc", false, Some("edgeless"), false),
            ("doc", true, Some("page"), false),
            ("doc", true, Some("EDGELESS"), true),
            ("doc", true, None, true),
            ("doc", false, Some("unknown"), true),
        ] {
            assert_eq!(
                is_same_open_doc_target("doc", edgeless, target, mode),
                expected
            );
        }
    }

    #[test]
    fn short_open_doc_menu_keeps_one_row_and_clamps_scroll() {
        let chrome_h = 2.0 * (TOOLBAR_MENU_PADDING + TOOLBAR_CHROME_BORDER);
        let row_h = TOOLBAR_MENU_ROW_H;
        let content_h = 4.0 * row_h;
        let full_h = (chrome_h + content_h).round();
        let short_h = (chrome_h + 2.0 * row_h).round();
        let mut overlays = Overlays::new();

        assert_eq!(
            open_doc_menu_height(4, full_h + 2.0 * POPOVER_EDGE_MARGIN),
            full_h
        );
        assert_eq!(
            open_doc_menu_height(4, short_h + 2.0 * POPOVER_EDGE_MARGIN),
            short_h
        );
        assert_eq!(open_doc_menu_height(4, 0.0), (chrome_h + row_h).round());

        let short_inner_h = short_h - chrome_h;
        let max_scroll = content_h - short_inner_h;
        overlays
            .open_doc_menu
            .get_mut()
            .clamp_scroll_to_content(content_h, short_inner_h);
        assert!(overlays.scroll_open_doc_menu(-content_h));
        assert_eq!(overlays.open_doc_menu.borrow().menu_scroll, max_scroll);
        assert!(!overlays.scroll_open_doc_menu(-1.0));
        assert!(overlays.scroll_open_doc_menu(content_h));
        assert_eq!(overlays.open_doc_menu.borrow().menu_scroll, 0.0);
        assert!(!overlays.scroll_open_doc_menu(1.0));
        assert!(overlays.scroll_open_doc_menu(-1.0));
        assert_eq!(
            overlays
                .open_doc_menu
                .get_mut()
                .clamp_scroll_to_content(content_h, full_h - chrome_h),
            0.0
        );
        assert!(!overlays.scroll_open_doc_menu(-1.0));
    }
}
