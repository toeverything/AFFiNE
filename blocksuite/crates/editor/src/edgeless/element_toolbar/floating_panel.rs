//! Shared floating surface chrome, popover placement, and choice rows for
//! `chrome.edgeless_element_toolbar`.

use ui::{
    ClickEvent, Context, FontWeight, Hsla, MouseButton, SharedString, canvas, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    overlays::{
        Placement, TOOLBAR_CHROME_BORDER, TOOLBAR_CHROME_RADIUS, chrome_border_color, place_popover,
    },
    theme::{IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{EdgelessElementAction, EdgelessElementToolbarHost};

/// Active-row styling for a choice row in an element toolbar submenu.
#[derive(Clone, Copy)]
pub(super) enum ChoiceActiveStyle {
    BrandCheck,
    BrandCheckAndHover,
    HoverOnly,
}

/// Overlay panel background, 0.5 px border, and shadow tokens matching BlockSuite `panelBaseStyle`.
pub(super) fn toolbar_chrome_tokens(
    palette: &Palette,
    theme: PlaygroundTheme,
) -> (Hsla, Hsla, Vec<ui::BoxShadow>) {
    let panel_bg = theme
        .css_color("--affine-background-overlay-panel-color")
        .unwrap_or(palette.panel);
    let border_col = chrome_border_color(palette);
    let shadows = {
        let s = theme.shadows("--affine-overlay-shadow");
        if s.is_empty() {
            theme.shadows("--affine-toolbar-shadow")
        } else {
            s
        }
    };
    (panel_bg, border_col, shadows)
}

/// Stop left/right/middle mouse presses and wheel scroll from leaking through floating chrome.
pub(super) fn isolate_floating_chrome(el: ui::Div) -> ui::Div {
    el.cursor_default()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
}

pub(super) fn menu_check(color: Hsla) -> ui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            IconPaint::from_def(&ui_tokens::icons::DONE).paint(bounds, color, window, cx);
        },
    )
    .w(px(16.0))
    .h(px(16.0))
}

/// Places a toolbar submenu or popover against the full viewport with standard 8 px gap and 10 px margin.
pub(super) fn place_toolbar_popover(
    trigger: FlowRect,
    size: (f32, f32),
    viewport: (f32, f32),
    placement: Placement,
) -> FlowRect {
    place_popover(
        trigger,
        size,
        FlowRect::new(0.0, 0.0, viewport.0, viewport.1),
        placement,
        ui::Direction::Ltr,
        8.0,
        10.0,
    )
    .rect
}

/// Positioned, event-isolated floating chrome surface with theme background, border, and shadow.
pub(super) fn floating_surface(
    rect: FlowRect,
    radius: f32,
    palette: &Palette,
    theme: PlaygroundTheme,
) -> ui::Div {
    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let mut surface = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .rounded(px(radius))
            .bg(panel_bg)
            .border(px(TOOLBAR_CHROME_BORDER))
            .border_color(border_col),
    );
    if !shadows.is_empty() {
        surface = surface.shadow(shadows.into());
    }
    surface
}

/// Standard 8 px radius floating popover surface.
pub(super) fn floating_popover(
    rect: FlowRect,
    palette: &Palette,
    theme: PlaygroundTheme,
) -> ui::Div {
    floating_surface(rect, TOOLBAR_CHROME_RADIUS, palette, theme)
}

/// Choice row for simple single-label element toolbar dropdowns.
#[allow(clippy::too_many_arguments)]
pub(super) fn submenu_choice_row<V: EdgelessElementToolbarHost>(
    id: impl Into<SharedString>,
    snap_id: ui::SnapshotId,
    label: impl Into<SharedString>,
    row_h: f32,
    active: bool,
    active_style: ChoiceActiveStyle,
    palette: &Palette,
    action: EdgelessElementAction,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let hover_bg = palette.hover;
    let label: SharedString = label.into();
    let (text_col, show_hover_bg, show_check) = match active_style {
        ChoiceActiveStyle::BrandCheck => (
            if active {
                palette.brand
            } else {
                palette.text_primary
            },
            false,
            active,
        ),
        ChoiceActiveStyle::BrandCheckAndHover => (
            if active {
                palette.brand
            } else {
                palette.text_primary
            },
            active,
            active,
        ),
        ChoiceActiveStyle::HoverOnly => (palette.icon, active, false),
    };
    div()
        .id(id.into())
        .w_full()
        .h(px(row_h))
        .px(px(10.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .text_size(px(TYPOGRAPHY.font_xs_px))
        .font_weight(FontWeight::MEDIUM)
        .text_color(text_col)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .when(show_hover_bg, |el| el.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.edgeless_element_action(action.clone(), window, cx);
        }))
        .snapshot(
            snap_id,
            Some(ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu")),
        )
        .snapshot_text(label.as_ref())
        .child(div().flex_1().child(label))
        .children(show_check.then(|| menu_check(text_col)))
}
