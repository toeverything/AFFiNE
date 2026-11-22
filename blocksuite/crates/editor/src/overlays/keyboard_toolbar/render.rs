//! Painting for the `KeyboardToolbar` strip and the shell that docks its tool panel.

use ui::{AnyElement, ClickEvent, Context, FontWeight, Hsla, ScrollEvent, div, prelude::*, px};

use super::{
    KEYBOARD_TOOLBAR_BUTTON, KEYBOARD_TOOLBAR_HEIGHT, KeyboardToolbarAction, KeyboardToolbarLevel,
    KeyboardToolbarPanel, MarkState, OverlayEvent, OverlayHost, OverlayScene, Overlays,
    ToolbarItemSpec, emit, icon, place,
};
use crate::{
    block_flow::FlowRect,
    theme::{Palette, TYPOGRAPHY},
};

/// The `Inline Eq` glyph (a crisp geometric summation `∑`), distinct from block `TeXIcon`.
pub(super) fn inline_math_icon_glyph(color: Hsla, size: f32) -> AnyElement {
    ui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);

            let mut sigma = ui::PathBuilder::stroke(px(1.6));
            sigma.move_to(ui::point(px(x + w * 0.74), px(y + h * 0.30)));
            sigma.line_to(ui::point(px(x + w * 0.74), px(y + h * 0.22)));
            sigma.line_to(ui::point(px(x + w * 0.26), px(y + h * 0.22)));
            sigma.line_to(ui::point(px(x + w * 0.54), px(y + h * 0.50)));
            sigma.line_to(ui::point(px(x + w * 0.26), px(y + h * 0.78)));
            sigma.line_to(ui::point(px(x + w * 0.74), px(y + h * 0.78)));
            sigma.line_to(ui::point(px(x + w * 0.74), px(y + h * 0.70)));
            if let Ok(path) = sigma.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(size))
    .h(px(size))
    .into_any_element()
}

/// The `Image` glyph (frame, ridge and sun), `size` px square.
pub(super) fn image_icon_glyph(color: Hsla, size: f32) -> AnyElement {
    ui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);

            let mut frame = ui::PathBuilder::stroke(px(1.5));
            frame.move_to(ui::point(px(x + w * 0.16), px(y + h * 0.20)));
            frame.line_to(ui::point(px(x + w * 0.84), px(y + h * 0.20)));
            frame.line_to(ui::point(px(x + w * 0.84), px(y + h * 0.80)));
            frame.line_to(ui::point(px(x + w * 0.16), px(y + h * 0.80)));
            frame.close();
            if let Ok(path) = frame.build() {
                window.paint_path(path, color);
            }

            let mut ridge = ui::PathBuilder::stroke(px(1.5));
            ridge.move_to(ui::point(px(x + w * 0.20), px(y + h * 0.72)));
            ridge.line_to(ui::point(px(x + w * 0.44), px(y + h * 0.48)));
            ridge.line_to(ui::point(px(x + w * 0.60), px(y + h * 0.64)));
            ridge.line_to(ui::point(px(x + w * 0.72), px(y + h * 0.52)));
            ridge.line_to(ui::point(px(x + w * 0.82), px(y + h * 0.68)));
            if let Ok(path) = ridge.build() {
                window.paint_path(path, color);
            }

            let mut sun = ui::PathBuilder::fill();
            let cx_pt = x + w * 0.66;
            let cy_pt = y + h * 0.36;
            let r = w * 0.075;
            sun.move_to(ui::point(px(cx_pt - r), px(cy_pt)));
            sun.line_to(ui::point(px(cx_pt), px(cy_pt - r)));
            sun.line_to(ui::point(px(cx_pt + r), px(cy_pt)));
            sun.line_to(ui::point(px(cx_pt), px(cy_pt + r)));
            sun.close();
            if let Ok(path) = sun.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(size))
    .h(px(size))
    .into_any_element()
}

impl Overlays {
    pub(crate) fn render_keyboard_toolbar<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let layout = self.keyboard_toolbar_layout(
            scene.window.0,
            scene.window.1,
            scene.topbar_height,
            scene.bottom_inset,
        )?;
        let active_panel = if self.keyboard_toolbar.marks_disabled {
            None
        } else {
            self.keyboard_toolbar.active_panel
        };

        let marks = scene
            .selection
            .map(|s| s.marks.clone())
            .or_else(|| self.open_toolbar().map(|t| t.selection.marks.clone()))
            .unwrap_or_default();

        let bar_rect = layout.bar_rect;
        let bar = self.render_toolbar_strip(bar_rect, &marks, palette, cx);

        if let (Some(panel_kind), Some(panel_rect)) = (active_panel, layout.panel_rect) {
            let targets = (panel_kind == KeyboardToolbarPanel::More)
                .then(|| self.keyboard_doc_targets(scene.snapshot))
                .unwrap_or_default();
            let panel = self.render_tool_panel(panel_kind, panel_rect, &targets, palette, cx);
            let total_height = bar_rect.h + panel_rect.h;
            let container = place(FlowRect::new(0.0, bar_rect.y, bar_rect.w, total_height))
                .id("keyboard-toolbar-shell")
                .flex()
                .flex_col()
                .child(bar)
                .child(panel);
            Some(container.into_any_element())
        } else {
            let skirt = (scene.bottom_inset > 0.0).then(|| {
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(bar_rect.h))
                    .w(px(bar_rect.w))
                    .h(px(4.0))
                    .bg(palette.panel)
            });
            Some(
                place(bar_rect)
                    .child(bar)
                    .children(skirt)
                    .into_any_element(),
            )
        }
    }

    fn is_action_disabled(&self, action: KeyboardToolbarAction) -> bool {
        self.is_keyboard_toolbar_action_disabled(action)
    }

    fn is_item_active(&self, item: &ToolbarItemSpec, marks: &MarkState) -> bool {
        match item {
            ToolbarItemSpec::ToolPanel { panel, .. } => {
                !self.keyboard_toolbar.marks_disabled
                    && self.keyboard_toolbar.active_panel == Some(*panel)
            }
            ToolbarItemSpec::SubToolbar { .. } => {
                !self.keyboard_toolbar.marks_disabled
                    && self.keyboard_toolbar.level == KeyboardToolbarLevel::TextStyle
            }
            ToolbarItemSpec::Action(spec) => match spec.action {
                KeyboardToolbarAction::Bold => marks.bold,
                KeyboardToolbarAction::Italic => marks.italic,
                KeyboardToolbarAction::Underline => marks.underline,
                KeyboardToolbarAction::Strike => marks.strike,
                KeyboardToolbarAction::InlineCode => marks.code,
                KeyboardToolbarAction::Link => marks.link.is_some() || self.link_field().is_some(),
                _ => false,
            },
        }
    }

    fn render_toolbar_strip<V: OverlayHost>(
        &self,
        rect: FlowRect,
        marks: &MarkState,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> ui::Stateful<ui::Div> {
        let pad_x = 4.0;
        let gap = 2.0;
        let btn = KEYBOARD_TOOLBAR_BUTTON;
        let in_sub = !self.keyboard_toolbar.marks_disabled
            && self.keyboard_toolbar.level == KeyboardToolbarLevel::TextStyle;

        let item_count = self.keyboard_toolbar_strip_items().count();

        // Reserve fixed slots: Back (when in Aa sub-toolbar) + right divider (9px) + Dismiss (44px).
        // Remaining items sit in a horizontally scrollable `.item-container` (`0.27.5` `keyboard-toolbar.ts`).
        let avail_w = self.keyboard_toolbar_strip_avail_w(rect.w);
        let content_w = if item_count == 0 {
            0.0
        } else {
            item_count as f32 * btn + (item_count - 1) as f32 * gap
        };
        let max_scroll = (content_w - avail_w).max(0.0).ceil();
        let scroll_x = self.keyboard_toolbar.strip_scroll.clamp(0.0, max_scroll);

        let hover = palette.hover;
        let active_bg = palette.brand.opacity(0.14);

        let mut scroll_strip = div()
            .relative()
            .flex_none()
            .w(px(avail_w))
            .h(px(btn))
            .overflow_hidden();

        for (idx, item) in self.keyboard_toolbar_strip_items().enumerate() {
            let item_x = (idx as f32 * (btn + gap) - scroll_x).round();
            if item_x + btn <= 0.0 || item_x >= avail_w {
                continue;
            }
            let fully_visible = item_x >= -0.5 && item_x + btn <= avail_w + 0.5;
            let action = item.action();
            let disabled = self.is_action_disabled(action);
            let active = self.is_item_active(item, marks);
            let btn_el = self.render_strip_button(
                item.id(),
                item.name(),
                item.icon(),
                action,
                disabled,
                active,
                fully_visible,
                palette,
                hover,
                active_bg,
                cx,
            );
            scroll_strip = scroll_strip.child(btn_el.absolute().left(px(item_x)).top(px(0.0)));
        }
        if scroll_x > 0.5 {
            for (step_x, alpha) in [(0.0, 0.92), (4.0, 0.65), (8.0, 0.35), (12.0, 0.12)] {
                scroll_strip = scroll_strip.child(
                    div()
                        .absolute()
                        .left(px(step_x))
                        .top(px(0.0))
                        .w(px(4.0))
                        .h(px(btn))
                        .bg(palette.panel.opacity(alpha)),
                );
            }
        }
        if scroll_x + avail_w < content_w - 0.5 {
            for (offset_r, alpha) in [(4.0, 0.92), (8.0, 0.65), (12.0, 0.35), (16.0, 0.12)] {
                scroll_strip = scroll_strip.child(
                    div()
                        .absolute()
                        .left(px((avail_w - offset_r).max(0.0)))
                        .top(px(0.0))
                        .w(px(4.0))
                        .h(px(btn))
                        .bg(palette.panel.opacity(alpha)),
                );
            }
        }

        let divider = div()
            .flex_none()
            .w(px(1.0))
            .h(px(24.0))
            .mx(px(3.0))
            .bg(palette.border);

        let dismiss = self.render_strip_button(
            "dismiss",
            "Dismiss",
            "KeyboardIcon",
            KeyboardToolbarAction::Dismiss,
            false,
            false,
            true,
            palette,
            hover,
            active_bg,
            cx,
        );

        let mut bar = div()
            .id("keyboard-toolbar")
            .flex_none()
            .w(px(rect.w))
            .h(px(KEYBOARD_TOOLBAR_HEIGHT))
            .px(px(pad_x))
            .flex()
            .items_center()
            .gap(px(gap))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .occlude()
            .on_scroll(emit(cx, move |event: &ScrollEvent| {
                let (dx, dy) = crate::scroll::wheel_delta(event, rect.h);
                OverlayEvent::KeyboardToolbarScroll(crate::scroll::dominant_axis_delta(dx, dy))
            }))
            .snapshot(
                ui::snap_id!("overlay.keyboard_toolbar"),
                Some("root.canvas"),
            );

        if in_sub {
            bar = bar.child(self.render_strip_button(
                "back",
                "Back",
                "",
                KeyboardToolbarAction::BackToMainToolbar,
                false,
                false,
                true,
                palette,
                hover,
                active_bg,
                cx,
            ));
        }

        bar.child(scroll_strip).child(divider).child(dismiss)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_strip_button<V: OverlayHost>(
        &self,
        id: &'static str,
        label: &'static str,
        icon_name: &'static str,
        action: KeyboardToolbarAction,
        disabled: bool,
        active: bool,
        record_snapshot: bool,
        palette: &Palette,
        hover: Hsla,
        active_bg: Hsla,
        cx: &mut Context<V>,
    ) -> ui::Stateful<ui::Div> {
        let btn = KEYBOARD_TOOLBAR_BUTTON;
        let ink = if active { palette.brand } else { palette.icon };
        let mut button = div()
            .id(id)
            .flex_none()
            .w(px(btn))
            .h(px(btn))
            .rounded(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(TYPOGRAPHY.font_sm_px))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ink)
            .when(active, |el| el.bg(active_bg));
        if record_snapshot {
            button = button
                .snapshot(
                    ui::snap_id!("overlay.keyboard_toolbar.{id}"),
                    Some("overlay.keyboard_toolbar"),
                )
                .snapshot_focused(active)
                .snapshot_text(label);
        }

        if disabled {
            button = button.opacity(0.35);
        } else {
            button = button
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(emit(cx, move |_: &ClickEvent| {
                    OverlayEvent::KeyboardToolbar(action)
                }));
        }

        match action {
            KeyboardToolbarAction::ToggleMorePanel if active => button.child(
                div()
                    .text_size(px(20.0))
                    .text_color(palette.brand)
                    .child("\u{00D7}"),
            ),
            KeyboardToolbarAction::OpenTextSubToolbar => button.child("Aa"),
            KeyboardToolbarAction::BackToMainToolbar => {
                button.child(div().text_size(px(18.0)).child("\u{2190}"))
            }
            KeyboardToolbarAction::Image => button.child(image_icon_glyph(ink, 20.0)),
            KeyboardToolbarAction::InlineMath => button.child(inline_math_icon_glyph(ink, 20.0)),
            KeyboardToolbarAction::ToggleHighlightPanel => button.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(div().text_size(px(14.0)).line_height(px(15.0)).child("A"))
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(3.0))
                            .rounded(px(1.5))
                            .bg(palette.brand),
                    ),
            ),
            _ if !icon_name.is_empty() => button.child(icon(icon_name, 20.0, ink)),
            _ => button.child(label),
        }
    }
}
