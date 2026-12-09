//! Shared floating toolbar chrome (`ToolbarChrome`), hover `Tooltip`, and deterministic
//! scheduler-clock `HoverController` (500 ms enter / 250 ms leave + safe bridge).
//!
//! Aligns Page and block toolbars with BlockSuite `0.27.5` `<editor-toolbar>`,
//! `<editor-icon-button>`, `<editor-menu-button>`, and `whenHover`.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

mod hover;
mod icons;
mod trigger_bounds;

pub use hover::{HoverController, HoverPhase, TableScreenBox, safe_bridge_contains};
pub use icons::{ChromeIcon, chrome_icon, duotone_text_badge};
pub use trigger_bounds::TriggerKey;
pub(crate) use trigger_bounds::{
    MeasuredOverlayRect, TriggerBounds, intersect_flow_rect, rect_intersects,
};

use ui::{
    AnyElement, Bounds, ClickEvent, Context, Div, FontWeight, Hsla, Length, MouseButton,
    MouseDownEvent, MouseMoveEvent, Overflow, ParentElement, SharedString, SnapshotId, Stateful,
    div, point, prelude::*, px, size,
};

use crate::{
    block_flow::FlowRect,
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_EDGE_MARGIN, Placement,
    effective_min_width, emit, measured_popover, place, place_popover,
};

type ToolbarValue<T> = Rc<Cell<Option<T>>>;

/// Button bounds and scroll positions belong to the mounted editor.
#[derive(Default)]
pub(super) struct ToolbarBounds {
    elements: HashMap<&'static str, ToolbarValue<FlowRect>>,
    scroll: RefCell<HashMap<&'static str, ToolbarValue<f32>>>,
}

impl ToolbarBounds {
    pub(super) fn measure(&mut self, id: &'static str, open: bool) -> AnyElement {
        let slot = self.elements.entry(id).or_default().clone();
        ui::canvas(
            move |bounds, window, _| {
                let rect = FlowRect::new(
                    bounds.origin.x.into(),
                    bounds.origin.y.into(),
                    bounds.size.width.into(),
                    bounds.size.height.into(),
                );
                if slot.replace(Some(rect)) != Some(rect) && open {
                    window.refresh();
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    pub(super) fn button(
        &mut self,
        id: &'static str,
        open: bool,
        button: AnyElement,
    ) -> AnyElement {
        div()
            .relative()
            .flex_none()
            .child(button)
            .child(self.measure(id, open))
            .into_any_element()
    }

    pub(super) fn anchor(
        &self,
        bar: &'static str,
        button: &'static str,
        rect: FlowRect,
        width: f32,
        direction: ui::Direction,
    ) -> FlowRect {
        let measured = self
            .elements
            .get(bar)
            .and_then(|b| b.get())
            .zip(self.elements.get(button).and_then(|b| b.get()));
        let mut anchor = measured.map_or(rect, |(root, child)| {
            // The probe fills the inside of the toolbar's symmetric border.
            // Its center coincides with the center of the placed outer box.
            child.translated(
                (rect.x - root.x) + (rect.w - root.w) * 0.5,
                (rect.y - root.y) + (rect.h - root.h) * 0.5,
            )
        });
        if direction.is_rtl() {
            anchor.x = anchor.right() - width;
        }
        anchor
    }
}

/// Content-box height of a desktop floating toolbar (`36px` + `0.5px` border).
pub const TOOLBAR_CHROME_HEIGHT: f32 = 36.0;
/// Horizontal padding inside a desktop floating toolbar (`0 6px`).
pub const TOOLBAR_CHROME_PX: f32 = 6.0;
/// Flex gap between top-level items/groups inside a desktop floating toolbar (`8px`).
pub const TOOLBAR_CHROME_GAP: f32 = 8.0;
/// Corner radius of a desktop floating toolbar (`8px`).
pub const TOOLBAR_CHROME_RADIUS: f32 = 8.0;
/// Hairline border thickness (`0.5px` `layer/insideBorder/border`).
pub const TOOLBAR_CHROME_BORDER: f32 = 0.5;
/// Desktop icon button footprint (`24 × 24`, radius `4px`).
pub const TOOLBAR_CHROME_BTN: f32 = 24.0;
/// Desktop icon size inside a `24 × 24` button (`20px`).
pub const TOOLBAR_CHROME_ICON: f32 = 20.0;
/// Desktop button corner radius (`4px`).
pub const TOOLBAR_CHROME_BTN_RADIUS: f32 = 4.0;
/// Offset from anchor to floating toolbar (`10px`).
pub const TOOLBAR_CHROME_OFFSET: f32 = 10.0;
/// Width of the full-height separator slot (`4px`, containing a `0.5px` line).
pub const TOOLBAR_SEP_SLOT: f32 = 4.0;
/// Dropdown menu panel padding (`8px`).
pub const TOOLBAR_MENU_PADDING: f32 = 8.0;
/// Dropdown menu minimum width (`176px`).
pub const TOOLBAR_MENU_MIN_W: f32 = 176.0;
/// Dropdown menu row height (`30px`).
pub const TOOLBAR_MENU_ROW_H: f32 = 30.0;
/// Dropdown menu icon size (`20px`).
pub const TOOLBAR_MENU_ICON: f32 = 20.0;
/// Tooltip offset above its anchor button (`8px`).
pub const TOOLTIP_OFFSET: f32 = 8.0;
/// Hover enter delay before opening hover-triggered surfaces (`500ms`).
pub const HOVER_ENTER_DELAY_MS: f64 = 500.0;
/// Hover leave delay before closing hover-triggered surfaces (`250ms`).
pub const HOVER_LEAVE_DELAY_MS: f64 = 250.0;

/// Visual variant of a toolbar dropdown menu item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuActionVariant {
    #[default]
    Normal,
    /// Neutral at rest; hover applies `--affine-background-error-color` + `--affine-error-color`.
    Destructive,
}

/// Active hover tooltip shown above a toolbar button (`8px` offset, `top`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToolbarTooltip {
    pub label: &'static str,
    pub anchor_screen: FlowRect,
}

impl ToolbarTooltip {
    pub(crate) fn center(&self) -> (f32, f32) {
        (
            self.anchor_screen.x + self.anchor_screen.w * 0.5,
            self.anchor_screen.y + self.anchor_screen.h * 0.5,
        )
    }
}

/// Active dropdown submenu on a block or inline toolbar (`ToolbarChrome` single-open invariant).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockToolbarSubmenu {
    ImageMore(String),
    AttachmentView(String),
    AttachmentMore(String),
    BookmarkView(String),
    BookmarkStyle(String),
    BookmarkMore(String),
    CalloutColor(String),
    CalloutMore(String),
    EmbedView(String),
    EmbedStyle(String),
    EmbedMore(String),
    LinkPopupView,
    LinkPopupMore,
}

/// Hairline border color (`--affine-v2-layer-insideBorder-border`).
pub fn chrome_border_color(palette: &Palette) -> Hsla {
    palette
        .theme
        .css_var("--affine-v2-layer-insideBorder-border")
        .unwrap_or(palette.border)
}

/// Panel fill color (`--affine-v2-layer-background-overlayPanel`).
pub fn chrome_panel_bg(palette: &Palette) -> Hsla {
    palette
        .theme
        .css_var("--affine-v2-layer-background-overlayPanel")
        .unwrap_or(palette.panel)
}

/// Primary outer selection ring color (`--affine-v2-layer-insideBorder-primaryBorder`).
pub fn chrome_primary_border(palette: &Palette) -> Hsla {
    palette
        .theme
        .css_var("--affine-v2-layer-insideBorder-primaryBorder")
        .unwrap_or(palette.brand)
}

/// Destructive hover background (`--affine-background-error-color`).
pub fn chrome_error_bg(palette: &Palette) -> Hsla {
    palette
        .theme
        .css_var("--affine-background-error-color")
        .unwrap_or(palette.hover)
}

/// Destructive hover foreground (`--affine-error-color`).
pub fn chrome_error_fg(palette: &Palette) -> Hsla {
    palette
        .theme
        .css_var("--affine-error-color")
        .unwrap_or(palette.text_primary)
}

/// Link preview color (`--affine-link-color`).
pub fn chrome_link_color(palette: &Palette) -> Hsla {
    palette.link
}

/// Tooltip background and foreground colors matching BlockSuite `0.27.5` `tooltip.ts`.
pub fn toolbar_tooltip_colors(palette: &Palette) -> (Hsla, Hsla) {
    let bg = palette
        .theme
        .css_var("--affine-v2-tooltips-background")
        .or_else(|| palette.theme.css_var("--affine-tooltip"))
        .unwrap_or(palette.text_primary);
    let fg = palette
        .theme
        .css_var("--affine-v2-tooltips-foreground")
        .or_else(|| palette.theme.css_var("--affine-white"))
        .unwrap_or(palette.panel);
    (bg, fg)
}

/// Build the shared desktop floating toolbar container (`h = 36`, `px = 6`, `gap = 8`, `radius = 8`,
/// `0.5px` insideBorder, `--affine-overlay-shadow`).
pub fn toolbar_chrome_container(
    id: impl Into<SharedString>,
    rect: FlowRect,
    progress: f32,
    interactive: bool,
    snapshot_id: SnapshotId,
    palette: &Palette,
) -> Stateful<Div> {
    let mut root = place(rect)
        .id(id.into())
        .px(px(TOOLBAR_CHROME_PX))
        .rounded(px(TOOLBAR_CHROME_RADIUS))
        .bg(chrome_panel_bg(palette))
        .border(px(TOOLBAR_CHROME_BORDER))
        .border_color(chrome_border_color(palette))
        .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
        .flex()
        .items_center()
        .gap(px(TOOLBAR_CHROME_GAP))
        .opacity(progress)
        .snapshot(snapshot_id, Some("root.canvas"))
        .snapshot_focused(interactive);
    if interactive {
        root = root
            .block_mouse_except_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    root
}

impl Overlays {
    /// Clip a toolbar row and move its layout and hit targets together on horizontal scroll.
    pub fn scroll_toolbar<V: 'static>(
        &self,
        id: &'static str,
        size: (f32, f32),
        content_width: f32,
        rtl: bool,
        row: Div,
        cx: &mut Context<V>,
    ) -> Div {
        let (width, height) = size;
        let max = (content_width - width).max(0.0);
        let offset = self
            .toolbar_bounds
            .scroll
            .borrow_mut()
            .entry(id)
            .or_default()
            .clone();
        let stored = offset.get();
        let x = stored
            .unwrap_or(if rtl { max } else { 0.0 })
            .clamp(0.0, max);
        // A narrower row lowers `max`: keep the stored offset on the position drawn.
        if stored.is_some_and(|stored| stored != x) {
            offset.set(Some(x));
        }
        let mut clip = div()
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .overflow_hidden();
        if max > 0.0 {
            clip = clip.on_scroll(cx.listener(move |_, ev, _, cx| {
                let (dx, dy) = crate::scroll::wheel_delta(ev, height);
                let current = offset.get().unwrap_or(x).clamp(0.0, max);
                let next = (current - crate::scroll::dominant_axis_delta(dx, dy)).clamp(0.0, max);
                if next != current {
                    offset.set(Some(next));
                    cx.notify();
                    cx.stop_propagation();
                }
            }));
        } else {
            offset.set(None);
        }
        clip.child(
            row.absolute()
                .left(px(-x))
                .top(px(0.0))
                .w(px(content_width.max(width)))
                .h(px(height)),
        )
    }
}

/// Full-height `0.5px` vertical separator inside a `4px` slot, automatically placed between
/// top-level action groups.
pub fn toolbar_separator(palette: &Palette) -> AnyElement {
    div()
        .flex_none()
        .w(px(TOOLBAR_SEP_SLOT))
        .h(px(TOOLBAR_CHROME_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(0.5))
                .h(px(TOOLBAR_CHROME_HEIGHT))
                .bg(palette.border),
        )
        .into_any_element()
}

/// Horizontal `0.5px` separator between groups inside a dropdown menu.
pub fn menu_horizontal_separator(palette: &Palette) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .py(px(4.0))
        .child(div().h(px(0.5)).bg(palette.border))
        .into_any_element()
}

/// Append grouped children to a toolbar container, inserting `toolbar_separator` automatically
/// between every non-empty group.
pub fn append_toolbar_groups<P: ParentElement>(
    mut container: P,
    groups: Vec<Vec<AnyElement>>,
    palette: &Palette,
) -> P {
    let mut first = true;
    for group in groups {
        if group.is_empty() {
            continue;
        }
        if !first {
            container = container.child(toolbar_separator(palette));
        }
        first = false;
        if group.len() == 1 {
            if let Some(el) = group.into_iter().next() {
                container = container.child(el);
            }
        } else {
            let mut row = div().flex_none().flex().items_center().gap(px(4.0));
            for el in group {
                row = row.child(el);
            }
            container = container.child(row);
        }
    }
    container
}

/// Build a standard `24 × 24` desktop toolbar icon button (radius `4`, hover `--affine-hover-color`,
/// active = icon `--affine-primary-color` with **no** background wash, hover tooltip, click on release).
#[allow(clippy::too_many_arguments)]
pub fn toolbar_icon_button<V: OverlayHost>(
    id: impl Into<SharedString>,
    snap_id: SnapshotId,
    snap_parent: &'static str,
    tooltip: &'static str,
    anchor_screen: FlowRect,
    active: bool,
    interactive: bool,
    content: AnyElement,
    on_click_event: OverlayEvent,
    palette: &Palette,
    cx: &mut Context<V>,
) -> AnyElement {
    let hover = palette.hover;
    let tip = ToolbarTooltip {
        label: tooltip,
        anchor_screen,
    };
    let mut btn = div()
        .id(id.into())
        .flex_none()
        .w(px(anchor_screen.w))
        .h(px(anchor_screen.h))
        .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .snapshot(snap_id, Some(snap_parent))
        .snapshot_focused(active)
        .snapshot_text(tooltip)
        .child(content);
    if interactive {
        btn = btn
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_mouse_move(emit(cx, move |_: &MouseMoveEvent| {
                OverlayEvent::SetToolbarTooltip(Some(tip))
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                view.dispatch_overlay(OverlayEvent::SetToolbarTooltip(None), window, cx);
                view.dispatch_overlay(on_click_event.clone(), window, cx);
            }));
    }
    btn.into_any_element()
}

/// Build a single-line menu row label container compatible with Taffy `AvailableSpace::MaxContent`.
///
/// Uses `flex_grow(1.0) + flex_shrink(1.0) + flex_basis(Length::Auto)` rather than `.flex_1()`
/// (`flex_basis: 0%`) so `MaxContent` measurement counts the full intrinsic label width while
/// narrow `Definite` layouts still shrink and ellipsize cleanly without wrapping.
pub(crate) fn menu_row_label_box(label: impl Into<SharedString>) -> Div {
    div()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(Length::Auto)
        .min_w(px(0.0))
        .whitespace_nowrap()
        .truncate()
        .child(label.into())
}

/// Build a content-measured dropdown menu body styled with `ToolbarChrome` (`padding = 8`,
/// `min-w = effective_min_width(min_width, max_w)`, `radius = 8`, `0.5px` border,
/// `--affine-overlay-shadow`) for mounting inside [`mount_measured_dropdown`].
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn measured_toolbar_dropdown_body(
    id: impl Into<SharedString>,
    min_width: f32,
    viewport: FlowRect,
    progress: f32,
    interactive: bool,
    snap_id: SnapshotId,
    snap_parent: &'static str,
    palette: &Palette,
) -> Stateful<Div> {
    let max_w = (viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(0.0);
    let max_h = (viewport.h - 2.0 * POPOVER_EDGE_MARGIN).max(0.0);
    let eff_min_w = effective_min_width(min_width, max_w);
    let mut panel = div()
        .id(id.into())
        .min_w(px(eff_min_w))
        .flex()
        .flex_col()
        .p(px(TOOLBAR_MENU_PADDING))
        .rounded(px(TOOLBAR_CHROME_RADIUS))
        .bg(chrome_panel_bg(palette))
        .border(px(TOOLBAR_CHROME_BORDER))
        .border_color(chrome_border_color(palette))
        .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
        .opacity(progress)
        .snapshot(snap_id, Some(snap_parent))
        .snapshot_focused(interactive);
    panel.style().max_size.width = Some(px(max_w).into());
    panel.style().max_size.height = Some(px(max_h).into());
    panel.style().overflow.x = Some(Overflow::Hidden);
    panel.style().overflow.y = Some(Overflow::Scroll);
    if interactive {
        panel = panel
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    panel
}

/// Mount a content-measured dropdown panel inside `ui_kit::MeasuredPopover`, reading its live
/// pane-local trigger rectangle from `trigger` during `prepaint` and publishing the final placed
/// bounds into `measured_cell`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn mount_measured_dropdown(
    panel: impl IntoElement,
    trigger: Rc<Cell<Option<FlowRect>>>,
    min_width: f32,
    viewport: FlowRect,
    direction: ui::Direction,
    interactive: bool,
    measured_cell: Rc<Cell<MeasuredOverlayRect>>,
) -> AnyElement {
    let max_w = (viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(0.0);
    let max_h = (viewport.h - 2.0 * POPOVER_EDGE_MARGIN).max(0.0);
    measured_popover(panel, move |measured_size| {
        let trigger_rect = trigger
            .get()
            .filter(|rect| rect_intersects(*rect, viewport))?;
        let width = f32::from(measured_size.width);
        let height = f32::from(measured_size.height);
        let mut anchor = trigger_rect;
        if direction.is_rtl() {
            anchor.x = trigger_rect.right() - width;
        }
        let placed = place_popover(
            anchor,
            (width, height),
            viewport,
            Placement::BelowStart,
            4.0,
            POPOVER_EDGE_MARGIN,
        );
        Some(Bounds::new(
            point(px(placed.rect.x), px(placed.rect.y)),
            size(px(placed.rect.w), px(placed.rect.h)),
        ))
    })
    .min_width(px(min_width))
    .max_width(px(max_w))
    .max_height(px(max_h))
    .on_placed(move |placed| match placed {
        Some(placed) if interactive => {
            measured_cell.set(MeasuredOverlayRect::Visible(FlowRect::new(
                f32::from(placed.origin.x),
                f32::from(placed.origin.y),
                f32::from(placed.size.width),
                f32::from(placed.size.height),
            )));
        }
        Some(_) => {}
        None => measured_cell.set(MeasuredOverlayRect::Hidden),
    })
    .into_any_element()
}

/// Build a shared dropdown menu panel (`padding = 8`, `min-w = 176`, `radius = 8`,
/// `0.5px` border, `--affine-overlay-shadow`).
#[inline(always)]
pub fn toolbar_dropdown_panel(
    id: impl Into<SharedString>,
    rect: FlowRect,
    progress: f32,
    interactive: bool,
    snap_id: SnapshotId,
    snap_parent: &'static str,
    palette: &Palette,
) -> Stateful<Div> {
    toolbar_dropdown_panel_inner(id.into(), rect, progress, interactive, palette)
        .snapshot(snap_id, Some(snap_parent))
        .snapshot_focused(interactive)
}

fn toolbar_dropdown_panel_inner(
    id: SharedString,
    rect: FlowRect,
    progress: f32,
    interactive: bool,
    palette: &Palette,
) -> Stateful<Div> {
    let mut panel = place(rect)
        .id(id)
        .flex()
        .flex_col()
        .p(px(TOOLBAR_MENU_PADDING))
        .rounded(px(TOOLBAR_CHROME_RADIUS))
        .bg(chrome_panel_bg(palette))
        .border(px(TOOLBAR_CHROME_BORDER))
        .border_color(chrome_border_color(palette))
        .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
        .overflow_hidden()
        .opacity(progress);
    if interactive {
        panel = panel
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    }
    panel
}

/// Close the open block toolbar submenu on a press outside `panel` and its toolbar `bar`. A
/// press on the toolbar is left to its toggle buttons.
pub fn dismiss_submenu_outside<V: OverlayHost>(
    panel: Stateful<Div>,
    bar: FlowRect,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    panel.on_mouse_down_out(cx.listener(move |view, ev: &MouseDownEvent, window, cx| {
        let bar = OverlayScene::rect_to_window(bar, view.overlay_pane_origin());
        if !bar.contains(f32::from(ev.position.x), f32::from(ev.position.y)) {
            view.dispatch_overlay(OverlayEvent::CloseBlockSubmenu, window, cx);
        }
    }))
}

impl Overlays {
    /// Close the open toolbar submenu and its tooltip. Returns whether either was open.
    pub fn close_block_submenu(&mut self) -> bool {
        let cleared_tooltip = self.hovered_tooltip.take().is_some();
        let closed_submenu = self.block_submenu.take().is_some();
        self.block_submenu_measure.set(MeasuredOverlayRect::Hidden);
        closed_submenu || cleared_tooltip
    }

    /// Close the open block toolbar submenu when its measured trigger was clipped out during the
    /// previous frame's `prepaint`, returning `true` if a submenu was dismissed.
    pub(super) fn dismiss_hidden_block_submenu(&mut self) -> bool {
        if self.block_submenu.is_some()
            && !matches!(
                self.block_submenu,
                Some(BlockToolbarSubmenu::LinkPopupView | BlockToolbarSubmenu::LinkPopupMore)
            )
            && self.block_submenu_measure.get().is_hidden()
        {
            self.block_submenu = None;
            return true;
        }
        false
    }

    /// Close the open toolbar submenu once the toolbar that owns it is no longer shown.
    pub(super) fn retain_block_submenu(&mut self, scene: &OverlayScene<'_>) {
        use BlockToolbarSubmenu as S;
        if let Some(sub) = &self.block_submenu {
            let shown = match sub {
                S::ImageMore(id) => {
                    scene.selected_image_block == Some(id.as_str())
                        || self.image_hover.active_target() == Some(id)
                }
                S::AttachmentView(id) | S::AttachmentMore(id) => {
                    scene.selected_attachment_block == Some(id.as_str())
                }
                S::BookmarkView(id) | S::BookmarkStyle(id) | S::BookmarkMore(id) => {
                    scene.selected_bookmark_block == Some(id.as_str())
                }
                S::CalloutColor(id) | S::CalloutMore(id) => {
                    scene.selected_callout_block == Some(id.as_str())
                }
                S::EmbedView(id) | S::EmbedStyle(id) | S::EmbedMore(id) => {
                    scene.selected_embed_block == Some(id.as_str())
                        || (scene.screen_transform.is_none()
                            && self.surface_ref_hover.active_target() == Some(id))
                }
                S::LinkPopupView | S::LinkPopupMore => self.link_popup.is_some(),
            };
            if !shown {
                self.close_block_submenu();
            }
        }
    }
}

/// Build a single dropdown menu row (`min-h = 30`, `px = 8`, `gap = 8`, `20px` icon, `font-sm`).
///
/// `MenuActionVariant::Destructive` stays neutral at rest and switches to
/// `--affine-background-error-color` + `--affine-error-color` on hover.
#[allow(clippy::too_many_arguments)]
pub fn toolbar_menu_row<V: OverlayHost>(
    id: impl Into<SharedString>,
    snap_id: SnapshotId,
    snap_parent: &'static str,
    label: impl Into<SharedString>,
    leading: AnyElement,
    selected: bool,
    variant: MenuActionVariant,
    interactive: bool,
    on_click_event: OverlayEvent,
    palette: &Palette,
    cx: &mut Context<V>,
) -> AnyElement {
    let label_str: SharedString = label.into();
    let hover_bg = match variant {
        MenuActionVariant::Normal => palette.hover,
        MenuActionVariant::Destructive => chrome_error_bg(palette),
    };
    let hover_fg = match variant {
        MenuActionVariant::Normal => palette.text_primary,
        MenuActionVariant::Destructive => chrome_error_fg(palette),
    };
    let mut row = div()
        .id(id.into())
        .flex_none()
        .h(px(TOOLBAR_MENU_ROW_H))
        .px(px(8.0))
        .rounded(px(TOOLBAR_CHROME_BTN_RADIUS))
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_size(px(TYPOGRAPHY.font_sm_px))
        .whitespace_nowrap()
        .text_color(palette.text_primary)
        .when(selected, |el| el.bg(palette.hover))
        .snapshot(snap_id, Some(snap_parent))
        .snapshot_focused(selected)
        .snapshot_text(&label_str)
        .child(leading)
        .child(menu_row_label_box(label_str));
    if interactive {
        row = row
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit(cx, move |_: &ClickEvent| on_click_event.clone()));
    }
    row.into_any_element()
}

/// Render a hover tooltip above `tooltip.anchor_screen` (`8px` offset, `Placement::Above`).
pub fn render_toolbar_tooltip(
    tooltip: &ToolbarTooltip,
    viewport: FlowRect,
    palette: &Palette,
) -> AnyElement {
    let est_w = (tooltip.label.chars().count() as f32 * 6.8 + 16.0).clamp(40.0, 220.0);
    let h = 24.0_f32;
    let placed = place_popover(
        tooltip.anchor_screen,
        (est_w, h),
        viewport,
        Placement::Above,
        TOOLTIP_OFFSET,
        POPOVER_EDGE_MARGIN,
    );
    let (bg, fg) = toolbar_tooltip_colors(palette);
    place(placed.rect)
        .id("toolbar-tooltip")
        .px(px(8.0))
        .rounded(px(4.0))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(TYPOGRAPHY.font_xs_px))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .snapshot("overlay.toolbar_tooltip", Some("root.canvas"))
        .snapshot_text(tooltip.label)
        .child(tooltip.label)
        .into_any_element()
}

/// Extract hostname-only preview for bookmark/embed link chips (`https://www.affine.pro/docs` -> `affine.pro`).
pub fn hostname_preview(url: &str) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let clean = host.strip_prefix("www.").unwrap_or(host);
    if clean.is_empty() {
        trimmed.to_string()
    } else {
        clean.to_string()
    }
}

#[cfg(test)]
mod tests {
    use ui::{AppContext, Application, HeadlessPlatform, Render, Window, WindowOptions};

    use super::*;

    /// A 100 px toolbar strip over a row of `content` px.
    struct Strip {
        overlays: Overlays,
        content: f32,
    }

    impl Render for Strip {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.overlays.scroll_toolbar(
                "strip",
                (100.0, 36.0),
                self.content,
                false,
                div(),
                cx,
            ))
        }
    }

    #[test]
    fn toolbar_scroll_clamps_to_a_narrower_row_and_restarts_after_reset() {
        let platform = HeadlessPlatform::new(400, 200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|_| Strip {
                        overlays: Overlays::default(),
                        content: 300.0,
                    })
                })
            })
            .expect("open window");
        let headless = platform.windows().into_iter().next().expect("window");
        let offset = |content: Option<f32>, reset: bool| {
            app.update(|cx| {
                win.update(cx, |strip, _, cx| {
                    if let Some(content) = content {
                        strip.content = content;
                    }
                    if reset {
                        strip.overlays.reset();
                    }
                    cx.notify();
                })
                .expect("update strip")
            });
            headless.request_frame();
            app.update(|cx| {
                win.update(cx, |strip, _, _| {
                    let scroll = strip.overlays.toolbar_bounds.scroll.borrow();
                    scroll.get("strip").and_then(|offset| offset.get())
                })
                .expect("read strip")
            })
        };
        let wheel = |dx: f32| {
            headless.dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position: ui::point(ui::px(50.0), ui::px(18.0)),
                delta: ui::ScrollDelta::Pixels(ui::point(ui::px(dx), ui::px(0.0))),
                modifiers: Default::default(),
                touch_phase: ui::TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        };
        assert_eq!(offset(None, false), None);
        wheel(-140.0);
        // Rows: the new row width, whether the document was replaced, the wheel delta, and
        // the stored offset after the next frame.
        for (content, reset, dx, expected) in [
            (None, false, 0.0, Some(140.0)),
            (Some(150.0), false, 10.0, Some(50.0)),
            (None, false, 0.0, Some(40.0)),
            (None, true, 0.0, None),
        ] {
            assert_eq!(offset(content, reset), expected);
            if dx != 0.0 {
                wheel(dx);
            }
        }
    }

    #[test]
    fn hover_controller_enter_500ms_leave_250ms_and_bridge_cancel() {
        let mut ctrl = HoverController::<String>::default();
        assert_eq!(ctrl.active_target(), None);

        assert!(ctrl.on_hover("img-1".into(), 100.0));
        assert_eq!(ctrl.next_deadline_ms(), Some(600.0));
        assert!(!ctrl.tick(599.0));
        assert_eq!(ctrl.active_target(), None);

        assert!(ctrl.tick(600.0));
        assert_eq!(ctrl.active_target().map(String::as_str), Some("img-1"));
        assert_eq!(ctrl.next_deadline_ms(), None);

        // Leaving starts a 250 ms grace window while remaining visible.
        assert!(ctrl.on_leave(700.0));
        assert_eq!(ctrl.active_target().map(String::as_str), Some("img-1"));
        assert_eq!(ctrl.next_deadline_ms(), Some(950.0));

        // Moving onto the surface or bridge cancels the pending leave.
        assert!(ctrl.keep_open());
        assert_eq!(ctrl.next_deadline_ms(), None);
        assert_eq!(ctrl.active_target().map(String::as_str), Some("img-1"));

        // Leaving again closes after 250 ms.
        assert!(ctrl.on_leave(1000.0));
        assert!(!ctrl.tick(1249.0));
        assert_eq!(ctrl.active_target().map(String::as_str), Some("img-1"));
        assert!(ctrl.tick(1250.0));
        assert_eq!(ctrl.active_target(), None);
    }

    #[test]
    fn hostname_preview_strips_scheme_www_and_path() {
        for (input, expected) in [
            ("https://www.affine.pro/docs/guide?x=1", "affine.pro"),
            ("http://github.com/toeverything/AFFiNE", "github.com"),
            ("https://example.org", "example.org"),
        ] {
            assert_eq!(hostname_preview(input), expected, "input={input}");
        }
    }

    fn srgb_luminance(rgb: [u8; 3]) -> f64 {
        let lin = |c: u8| {
            let s = f64::from(c) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
    }

    fn wcag_contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
        let la = srgb_luminance(a);
        let lb = srgb_luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    fn hsla_rgb8(color: Hsla) -> [u8; 3] {
        let rgb: ui::Rgba = color.into();
        [
            (rgb.r * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgb.g * 255.0).round().clamp(0.0, 255.0) as u8,
            (rgb.b * 255.0).round().clamp(0.0, 255.0) as u8,
        ]
    }

    #[test]
    fn toolbar_tooltip_meets_wcag_contrast_in_light_and_dark_themes() {
        use crate::theme::{PlaygroundTheme, register_bundled_fonts};

        struct TooltipView {
            theme: PlaygroundTheme,
        }

        impl Render for TooltipView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = self.theme.palette();
                let tip = ToolbarTooltip {
                    label: "Underline",
                    anchor_screen: FlowRect::new(120.0, 64.0, 24.0, 24.0),
                };
                div()
                    .relative()
                    .size_full()
                    .bg(palette.panel)
                    .child(render_toolbar_tooltip(
                        &tip,
                        FlowRect::new(0.0, 0.0, 320.0, 120.0),
                        &palette,
                    ))
            }
        }

        for (theme, expected_bg, expected_fg) in [
            (PlaygroundTheme::Light, [0, 0, 0], [255, 255, 255]),
            (PlaygroundTheme::Dark, [65, 65, 65], [255, 255, 255]),
        ] {
            let palette = theme.palette();
            let (bg, fg) = toolbar_tooltip_colors(&palette);
            let bg_rgb = hsla_rgb8(bg);
            let fg_rgb = hsla_rgb8(fg);
            for c in 0..3 {
                assert!(
                    bg_rgb[c].abs_diff(expected_bg[c]) <= 1,
                    "{theme:?} bg channel {c}: got {bg_rgb:?}, expected {expected_bg:?}"
                );
                assert!(
                    fg_rgb[c].abs_diff(expected_fg[c]) <= 1,
                    "{theme:?} fg channel {c}: got {fg_rgb:?}, expected {expected_fg:?}"
                );
            }
            assert!(
                wcag_contrast(fg_rgb, bg_rgb) >= 4.5,
                "{theme:?} token contrast must be >= 4.5"
            );

            let platform = HeadlessPlatform::new(320, 120, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                register_bundled_fonts(cx).expect("register bundled fonts");
            });
            let win = app
                .update(|cx| {
                    cx.open_window(WindowOptions::default(), |_, cx| {
                        cx.new(|_| TooltipView { theme })
                    })
                })
                .expect("open window");
            let headless = platform.windows().into_iter().next().expect("window");
            headless.request_frame();
            let (frame, img) = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    (
                        window.frame_snapshot().clone(),
                        window.render_to_image().expect("render tooltip image"),
                    )
                })
                .expect("read tooltip frame")
            });
            let bounds = frame
                .elements
                .get("overlay.toolbar_tooltip")
                .expect("tooltip element")
                .bounds;
            let x0 = (bounds.x.floor().max(0.0) as u32).min(img.width());
            let y0 = (bounds.y.floor().max(0.0) as u32).min(img.height());
            let x1 = ((bounds.x + bounds.width).ceil().max(0.0) as u32).min(img.width());
            let y1 = ((bounds.y + bounds.height).ceil().max(0.0) as u32).min(img.height());
            let sampled = img.get_pixel(x0 + 2, y0 + 2).0;
            let sampled_bg = [sampled[0], sampled[1], sampled[2]];
            for c in 0..3 {
                assert!(
                    sampled_bg[c].abs_diff(expected_bg[c]) <= 3,
                    "{theme:?} rendered tooltip bg {sampled_bg:?} != {expected_bg:?}"
                );
            }
            let mut max_contrast = 0.0_f64;
            let mut legible_pixels = 0usize;
            for y in (y0 + 2)..y1.saturating_sub(2) {
                for x in (x0 + 2)..x1.saturating_sub(2) {
                    let p = img.get_pixel(x, y).0;
                    let ratio = wcag_contrast([p[0], p[1], p[2]], sampled_bg);
                    max_contrast = max_contrast.max(ratio);
                    if ratio >= 4.5 {
                        legible_pixels += 1;
                    }
                }
            }
            assert!(
                max_contrast >= 4.5 && legible_pixels >= 20,
                "{theme:?} rendered tooltip text unreadable: bg={sampled_bg:?}, max_contrast={max_contrast:.2}, legible_pixels={legible_pixels}"
            );
        }
    }

    #[test]
    fn toolbar_icon_button_click_clears_tooltip_before_action() {
        use crate::theme::PlaygroundTheme;

        struct ButtonHost {
            events: Vec<OverlayEvent>,
        }

        impl OverlayHost for ButtonHost {
            fn block_url(&self, _: &str, _: &str) -> String {
                String::new()
            }

            fn code_toolbar_target_is_current(&self, _: u64, _: &str, _: &str) -> bool {
                false
            }

            fn code_menu_target_is_current(&self, _: u64, _: &str, _: &str, _: u64) -> bool {
                false
            }

            fn callout_picker_target_is_current(&self, _: (u64, u64), _: &str, _: &str) -> bool {
                false
            }

            fn code_menu_source(&self, _: u64, _: &str, _: &str) -> Option<(&str, &str)> {
                None
            }

            fn dispatch_overlay(
                &mut self,
                event: OverlayEvent,
                _: &mut Window,
                _: &mut Context<Self>,
            ) {
                self.events.push(event);
            }
        }

        impl Render for ButtonHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let palette = PlaygroundTheme::Dark.palette();
                let anchor = FlowRect::new(40.0, 40.0, 24.0, 24.0);
                div()
                    .relative()
                    .size_full()
                    .child(place(anchor).child(toolbar_icon_button(
                        "host-btn",
                        ui::snap_id!("overlay.format_toolbar.contrib.summon"),
                        "root",
                        "Summon",
                        anchor,
                        false,
                        true,
                        div().w(px(16.0)).h(px(16.0)).into_any_element(),
                        OverlayEvent::HostAction(0),
                        &palette,
                        cx,
                    )))
            }
        }

        let platform = HeadlessPlatform::new(200, 120, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|_| ButtonHost { events: Vec::new() })
                })
            })
            .expect("open window");
        let headless = platform.windows().into_iter().next().expect("window");
        headless.request_frame();

        headless.dispatch_input(ui::PlatformInput::MouseMove(MouseMoveEvent {
            position: ui::point(px(52.0), px(52.0)),
            pressed_button: None,
            modifiers: Default::default(),
        }));
        headless.simulate_click(ui::point(px(52.0), px(52.0)));

        let events = app.update(|cx| {
            win.update(cx, |host, _, _| host.events.clone())
                .expect("read host events")
        });
        assert!(
            matches!(
                events.first(),
                Some(OverlayEvent::SetToolbarTooltip(Some(_)))
            ),
            "hover sets tooltip: {events:?}"
        );
        assert_eq!(
            &events[events.len().saturating_sub(2)..],
            &[
                OverlayEvent::SetToolbarTooltip(None),
                OverlayEvent::HostAction(0),
            ],
            "click clears tooltip before dispatching action: {events:?}"
        );
    }
}
