//! Painting for the `KeyboardToolbar` strip and the shell that docks its tool panel.

use ui::{AnyElement, ClickEvent, Context, FontWeight, Hsla, ScrollEvent, div, prelude::*, px};

use super::{
    HostAction, KEYBOARD_TOOLBAR_BUTTON, KEYBOARD_TOOLBAR_HEIGHT, KeyboardToolbarAction,
    KeyboardToolbarLevel, KeyboardToolbarPanel, MarkState, OverlayEvent, OverlayHost, OverlayScene,
    Overlays, ToolbarItemSpec, emit, emit_bar_scroll, icon, place,
};
use super::{STRIP_GAP, STRIP_PADDING};
use crate::{
    block_flow::FlowRect,
    i18n::Key,
    theme::{Palette, TYPOGRAPHY},
};

pub(in crate::overlays) fn toolbar_icon(
    name: &'static str,
    size: f32,
    ink: Hsla,
    accent: Option<Hsla>,
) -> AnyElement {
    let Some(layers) = ui_tokens::icons::icon_layers(name) else {
        return icon(name, size, ink).into_any_element();
    };
    div()
        .relative()
        .size(px(size))
        .children(
            layers
                .iter()
                .enumerate()
                .map(move |(index, &(key, data, rgb))| {
                    let color = if index == 0 {
                        accent.or_else(|| rgb.map(|value| ui::rgb(value).into()))
                    } else {
                        rgb.map(|value| ui::rgb(value).into())
                    }
                    .unwrap_or(ink);
                    ui::canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            let _ = window.paint_svg(
                                bounds,
                                key.into(),
                                Some(data.as_bytes()),
                                ui::TransformationMatrix::unit(),
                                color,
                                cx,
                            );
                        },
                    )
                    .absolute()
                    .inset_0()
                }),
        )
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

        self.keyboard_toolbar.strip_rtl = scene.direction.is_rtl();
        self.keyboard_toolbar.last_marks = marks.clone();
        let bar_rect = layout.bar_rect;
        let bar = self.render_toolbar_strip(bar_rect, &marks, palette, scene, cx);

        if let (Some(panel_kind), Some(panel_rect)) = (active_panel, layout.panel_rect) {
            let targets = (panel_kind == KeyboardToolbarPanel::More)
                .then(|| self.keyboard_doc_targets(scene.snapshot, scene.locale))
                .unwrap_or_default();
            let panel =
                self.render_tool_panel(panel_kind, panel_rect, &targets, palette, scene.locale, cx);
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

    pub(super) fn is_item_active(&self, item: &ToolbarItemSpec, marks: &MarkState) -> bool {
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
        scene: &OverlayScene<'_>,
        cx: &mut Context<V>,
    ) -> ui::Stateful<ui::Div> {
        let locale = scene.locale;
        let rtl = self.keyboard_toolbar.strip_rtl;
        let pad_x = STRIP_PADDING;
        let gap = STRIP_GAP;
        let btn = KEYBOARD_TOOLBAR_BUTTON;
        let in_sub = self.keyboard_toolbar_shows_back();

        let item_count = self.keyboard_toolbar_strip_items().count();

        // Reserve the leading buttons and the trailing divider and Dismiss button.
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

        let position = |element: ui::Stateful<ui::Div>, inline: f32, width: f32| {
            element
                .absolute()
                .left(px(if rtl {
                    avail_w - inline - width
                } else {
                    inline
                }))
                .top_0()
        };
        for (idx, item) in self.keyboard_toolbar_strip_items().enumerate() {
            let item_x = (idx as f32 * (btn + gap) - scroll_x).round();
            if item_x + btn <= 0.0 || item_x >= avail_w {
                continue;
            }
            let fully_visible = item_x >= -0.5 && item_x + btn <= avail_w + 0.5;
            let action = item.action();
            let disabled = self.is_action_disabled(action);
            let active = self.is_item_active(item, marks);
            let accent = (action == KeyboardToolbarAction::ToggleHighlightPanel).then(|| {
                marks
                    .color
                    .as_deref()
                    .and_then(|value| palette.theme.css_color(value))
                    .unwrap_or(palette.icon)
            });
            let btn_el = self.render_strip_button(
                item.id(),
                item.name().text(locale),
                item.icon(),
                action,
                disabled,
                active,
                fully_visible,
                accent,
                palette,
                hover,
                active_bg,
                cx,
            );
            scroll_strip = scroll_strip.child(position(btn_el, item_x, btn));
        }
        if scroll_x > 0.5 {
            for (step_x, alpha) in [(0.0, 0.92), (4.0, 0.65), (8.0, 0.35), (12.0, 0.12)] {
                scroll_strip = scroll_strip.child(
                    div()
                        .absolute()
                        .left(px(if rtl { avail_w - step_x - 4.0 } else { step_x }))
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
                        .left(px(if rtl {
                            offset_r - 4.0
                        } else {
                            (avail_w - offset_r).max(0.0)
                        }))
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
            Key::EditorKeyboardToolbarDismiss.t(locale),
            "KeyboardIcon",
            KeyboardToolbarAction::Dismiss,
            false,
            false,
            true,
            None,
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
            .dir_ltr()
            .when(rtl, |mut row| {
                row.style().flex_direction = Some(ui::FlexDirection::RowReverse);
                row
            })
            .items_center()
            .gap(px(gap))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .block_mouse_except_scroll()
            .on_scroll(emit_bar_scroll(cx, |event: &ScrollEvent| {
                OverlayEvent::KeyboardToolbarScroll(crate::scroll::strip_delta(event))
            }))
            .snapshot(
                ui::snap_id!("overlay.keyboard_toolbar"),
                Some(ui::snap_id!("root.canvas")),
            );

        if in_sub {
            bar = bar.child(self.render_strip_button(
                "back",
                Key::EditorKeyboardToolbarBack.t(locale),
                "",
                KeyboardToolbarAction::BackToMainToolbar,
                false,
                false,
                true,
                None,
                palette,
                hover,
                active_bg,
                cx,
            ));
        }

        bar.children(self.keyboard_toolbar_host_actions().iter().map(|action| {
            let id = action.id;
            div()
                .id(id)
                .flex_none()
                .size(px(btn))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .snapshot(
                    ui::snap_id!("overlay.keyboard_toolbar.{id}"),
                    Some(ui::snap_id!("overlay.keyboard_toolbar")),
                )
                .snapshot_text(action.label)
                .on_click(emit(cx, move |_: &ClickEvent| {
                    OverlayEvent::KeyboardToolbarHostAction(id)
                }))
                .child(
                    HostAction {
                        show_label: false,
                        ..*action
                    }
                    .render_toolbar_content(20.0, 0.0, palette),
                )
        }))
        .child(scroll_strip)
        .child(divider)
        .child(dismiss)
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
        accent: Option<Hsla>,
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
                    Some(ui::snap_id!("overlay.keyboard_toolbar")),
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

        let icon_name = match action {
            KeyboardToolbarAction::ToggleMorePanel if active => "CloseIcon",
            KeyboardToolbarAction::BackToMainToolbar => "ArrowLeftBigIcon",
            _ => icon_name,
        };
        let icon_ink = if action == KeyboardToolbarAction::ToggleHighlightPanel {
            palette.icon
        } else {
            ink
        };
        button.child(toolbar_icon(icon_name, 20.0, icon_ink, accent))
    }
}
