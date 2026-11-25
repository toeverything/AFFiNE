//! Floating contribution action bars over the embedded mobile page editor (`KeyboardToolbar`
//! and Phone `EdgelessSelection`).

use ui::{
    AnyElement, Context, Direction, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Stateful, StatefulInteractiveElement, Styled, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::contributions::{
    DocScope, EDGELESS_SELECTION_CONTRIB_BORDER_PX, EDGELESS_SELECTION_CONTRIB_BOTTOM_PX,
    EDGELESS_SELECTION_CONTRIB_BTN_HEIGHT_PX, KeyboardToolbarAction, MobileEditorAction,
};

use super::{
    A11yBoundsMap, MobilePalette, MobileShellView, a11y_bounds_probe, a11y_bounds_probe_border,
    row_dir,
};

fn contrib_floating_bar(
    id: &'static str,
    bottom_px: f32,
    inset_e_px: f32,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
) -> Stateful<ui::Div> {
    row_dir(dir)
        .id(id)
        .snapshot(
            ui::snap_id!("{id}"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .absolute()
        .bottom(px(bottom_px))
        .inset_e(px(inset_e_px), dir)
        .occlude()
        .rounded(px(12.0))
        .bg(palette.bg_elevated)
        .border(px(EDGELESS_SELECTION_CONTRIB_BORDER_PX))
        .border_color(palette.border)
        .gap(px(2.0))
        .child(a11y_bounds_probe_border(
            id,
            a11y_bounds.clone(),
            EDGELESS_SELECTION_CONTRIB_BORDER_PX,
        ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_keyboard_toolbar_contrib_bar(
    doc_id: &str,
    keyboard_toolbar_actions: &[KeyboardToolbarAction],
    scope: &DocScope,
    keyboard_bottom_inset: f32,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> Option<AnyElement> {
    let mut bar = contrib_floating_bar(
        "mobile.keyboard_toolbar.contrib",
        keyboard_bottom_inset + playground::overlays::KEYBOARD_TOOLBAR_HEIGHT + 4.0,
        8.0,
        palette,
        dir,
        a11y_bounds,
    );
    let mut count = 0usize;
    for action in keyboard_toolbar_actions {
        if !action.shows(scope, cx) {
            continue;
        }
        let action_id = action.id;
        let action_doc = doc_id.to_string();
        bar = bar.child(
            div()
                .id(action_id)
                .snapshot(
                    ui::snap_id!("{action_id}"),
                    Some(ui::snap_id!("mobile.keyboard_toolbar.contrib")),
                )
                .relative()
                .size(px(44.0))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_keyboard_toolbar_action(action_id, &action_doc, cx);
                }))
                .child(a11y_bounds_probe(action_id, a11y_bounds.clone()))
                .child(
                    svg()
                        .data(action.icon.svg.as_bytes())
                        .size(px(22.0))
                        .text_color(palette.icon_primary),
                ),
        );
        count += 1;
    }
    (count > 0).then(|| bar.into_any_element())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_edgeless_selection_contrib_bar(
    editor_actions: &[MobileEditorAction],
    visible_indices: &[usize],
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> Option<AnyElement> {
    if visible_indices.is_empty() {
        return None;
    }
    let mut bar = contrib_floating_bar(
        "mobile.edgeless_selection.contrib",
        EDGELESS_SELECTION_CONTRIB_BOTTOM_PX,
        12.0,
        palette,
        dir,
        a11y_bounds,
    )
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    let mut count = 0usize;
    for &idx in visible_indices {
        let Some(action) = editor_actions.get(idx) else {
            continue;
        };
        let action_id = action.action.id;
        let label = action.label(locale);
        let icon_svg = action
            .action
            .icon_svg
            .or_else(|| icons::icon_by_name(action.action.icon).map(|def| def.svg));
        let tint = if action.action.accent {
            palette.accent
        } else {
            palette.icon_primary
        };
        let a11y_id = crate::contributions::edgeless_selection_a11y_id(action_id);
        let mut btn = div()
            .id(a11y_id.clone())
            .snapshot(
                ui::snap_id!("{a11y_id}"),
                Some(ui::snap_id!("mobile.edgeless_selection.contrib")),
            )
            .snapshot_text(label)
            .relative()
            .min_w(px(EDGELESS_SELECTION_CONTRIB_BTN_HEIGHT_PX))
            .h(px(EDGELESS_SELECTION_CONTRIB_BTN_HEIGHT_PX))
            .px(px(10.0))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.dispatch_edgeless_selection_action(action_id, cx);
            }))
            .child(a11y_bounds_probe(a11y_id, a11y_bounds.clone()));
        if let Some(svg_data) = icon_svg {
            btn = btn.child(
                svg()
                    .data(svg_data.as_bytes())
                    .size(px(20.0))
                    .text_color(tint),
            );
        }
        if action.action.show_label || icon_svg.is_none() {
            btn = btn.child(
                div()
                    .text_size(px(13.0))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(tint)
                    .child(label),
            );
        }
        bar = bar.child(btn);
        count += 1;
    }
    (count > 0).then(|| bar.into_any_element())
}
