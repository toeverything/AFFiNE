use blocksuite_editor::{
    i18n::{self, Key},
    overlays::toolbar_tooltip_colors,
    scroll::{ScrollAxis, wheel_delta},
    theme::IconPaint,
};
use ui::{
    AnyElement, Context, Hsla, MouseButton, Pixels, Size, Stateful, div, prelude::*, px, svg,
};

use super::{
    EDGELESS_VIEWPORT_ID, PRESENTATION_ICON,
    present::{FRAME_ORDER_ROW_HEIGHT, Menu},
};
use crate::{
    PlaygroundView,
    theme::{IconDef, Palette, icons},
};

const BOTTOM: f32 = 12.0;
const MENU_WIDTH: f32 = 280.0;

impl PlaygroundView {
    pub(super) fn presentation_toolbar(
        &self,
        viewport: Size<Pixels>,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.edgeless_presentation;
        let locale = self.locale;
        let viewport_width = f32::from(viewport.width);
        if state.hide_toolbar {
            return div()
                .absolute()
                .right(px(BOTTOM))
                .bottom(px(BOTTOM))
                .p(px(4.0))
                .rounded(px(8.0))
                .bg(palette.panel)
                .child(
                    action(
                        "show",
                        Key::EditorEdgelessPresentShowToolbar.t(locale),
                        palette,
                        cx,
                        |this, cx| {
                            this.edgeless_presentation.hide_toolbar = false;
                            cx.notify();
                        },
                    )
                    .child(icon(PRESENTATION_ICON, palette.icon)),
                )
                .into_any_element();
        }

        let dense = viewport_width < 554.0;
        let compact = viewport_width < 300.0;
        let gap = if !dense {
            8.0
        } else if (300.0..309.0).contains(&viewport_width) {
            1.0
        } else {
            2.0
        };
        let title = (!dense).then(|| {
            state.current().map_or_else(
                || Key::EditorEdgelessPresentNoFrame.t(locale).to_string(),
                |frame| frame.title.clone(),
            )
        });
        let current = usize::from(!state.frames.is_empty()) + state.index;
        let count = format!("{current} / {}", state.frames.len());
        let progress = action(
            "current",
            Key::EditorEdgelessPresentCenterCurrentFrame.t(locale),
            palette,
            cx,
            |this, cx| {
                this.center_presentation_frame(this.canvas_rect_cached().1);
                cx.notify();
            },
        )
        .snapshot_text(count.clone())
        .w(px(if dense { 54.0 } else { 140.0 }))
        .gap(px(8.0))
        .when_some(title.filter(|title| !title.is_empty()), |el, title| {
            el.child(
                div()
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_toolbar.presentation.current.title"),
                        Some(ui::snap_id!("chrome.edgeless_toolbar.presentation")),
                    )
                    .min_w(px(0.0))
                    .truncate()
                    .child(title),
            )
        })
        .child(
            div()
                .snapshot(
                    ui::snap_id!("chrome.edgeless_toolbar.presentation.current.count"),
                    Some(ui::snap_id!("chrome.edgeless_toolbar.presentation")),
                )
                .flex_shrink(0.0)
                .whitespace_nowrap()
                .text_color(palette.text_secondary)
                .child(count),
        );

        let (fullscreen_label, fullscreen_icon) = if self.is_presentation_fullscreen() {
            (
                Key::EditorEdgelessPresentExitFullScreen.t(locale),
                &icons::EXPAND_CLOSE,
            )
        } else {
            (
                Key::EditorEdgelessPresentEnterFullScreen.t(locale),
                &icons::EXPAND_FULL,
            )
        };
        let warning = self
            .theme
            .css_var("--affine-warning-color")
            .unwrap_or(palette.error);
        let strip = div()
            .id("presentation-controls")
            .snapshot(
                ui::snap_id!("chrome.edgeless_toolbar.presentation"),
                Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
            )
            .flex()
            .items_center()
            .gap(px(gap))
            .p(px(4.0))
            .rounded(px(12.0))
            .bg(palette.panel)
            .shadow(self.theme.shadows("--affine-toolbar-shadow").into())
            .text_size(px(14.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                action(
                    "previous",
                    Key::EditorEdgelessPresentPrevious.t(locale),
                    palette,
                    cx,
                    |this, cx| {
                        this.step_presentation(false, cx);
                    },
                )
                .child(icon_def(&icons::START_POINT_ARROW, palette.icon)),
            )
            .child(progress)
            .child(
                action(
                    "next",
                    Key::EditorEdgelessPresentNext.t(locale),
                    palette,
                    cx,
                    |this, cx| {
                        this.step_presentation(true, cx);
                    },
                )
                .child(icon_def(&icons::END_POINT_ARROW, palette.icon)),
            )
            .when(!compact, |strip| strip.child(divider(palette)))
            .child(
                action("fullscreen", fullscreen_label, palette, cx, |this, cx| {
                    this.set_presentation_fullscreen(!this.is_presentation_fullscreen(), cx);
                })
                .child(icon_def(fullscreen_icon, palette.icon)),
            )
            .when(!dense, |strip| {
                strip.child(
                    action(
                        "order",
                        Key::EditorEdgelessPresentFrameOrder.t(locale),
                        palette,
                        cx,
                        |this, cx| {
                            this.toggle_presentation_menu(Menu::Frames, cx);
                        },
                    )
                    .child(icon_def(&icons::LAYER, palette.icon)),
                )
            })
            .child(
                action(
                    "settings",
                    Key::EditorEdgelessPresentPlaybackSettings.t(locale),
                    palette,
                    cx,
                    |this, cx| {
                        this.toggle_presentation_menu(Menu::Settings, cx);
                    },
                )
                .child(icon_def(&icons::SETTINGS, palette.icon)),
            )
            .child(divider(palette))
            .child(
                action(
                    "stop",
                    Key::EditorEdgelessPresentStop.t(locale),
                    &Palette {
                        hover: warning.opacity(0.9),
                        ..*palette
                    },
                    cx,
                    |this, cx| this.stop_presentation(cx),
                )
                .h(px(32.0))
                .w(px(32.0))
                .rounded(px(8.0))
                .bg(warning)
                .child(icon_def(&icons::STOP_AI, ui::white())),
            );

        let menu = state.menu.map(|kind| {
            let width = (viewport_width - 16.0).clamp(1.0, MENU_WIDTH);
            let height = (f32::from(viewport.height) - 92.0).clamp(32.0, 281.0);
            let left = (viewport_width * 0.5 + if dense { 42.0 } else { 89.0 } - width * 0.5)
                .clamp(8.0, (viewport_width - width - 8.0).max(8.0));
            let (name, title) = match kind {
                Menu::Frames => ("order_menu", Key::EditorEdgelessPresentFrameOrder),
                Menu::Settings => ("settings_menu", Key::EditorEdgelessPresentPlaybackSettings),
            };
            let content = div()
                .absolute()
                .left(px(left))
                .bottom(px(BOTTOM + 40.0 + 12.0))
                .w(px(width))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(palette.panel)
                .shadow(self.theme.shadows("--affine-menu-shadow").into())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .snapshot(
                    ui::snap_id!("chrome.edgeless_toolbar.presentation.{name}"),
                    Some(ui::snap_id!("chrome.edgeless_toolbar.presentation")),
                )
                .child(
                    div()
                        .h(px(26.0))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(title.t(locale)),
                );
            match kind {
                Menu::Frames => content.child(self.presentation_frame_rows(height, palette, cx)),
                Menu::Settings => content
                    .child(setting(
                        "black",
                        Key::EditorEdgelessPresentBlackBackground.t(locale),
                        state.black_background,
                        palette,
                        cx,
                        |this, cx| {
                            this.edgeless_presentation.black_background =
                                !this.edgeless_presentation.black_background;
                            cx.notify();
                        },
                    ))
                    .child(setting(
                        "hide",
                        Key::EditorEdgelessPresentHideToolbar.t(locale),
                        state.hide_toolbar,
                        palette,
                        cx,
                        |this, cx| {
                            this.edgeless_presentation.hide_toolbar = true;
                            this.close_presentation_menu(cx);
                        },
                    ))
                    .when(dense, |content| {
                        content
                            .child(
                                div()
                                    .w_full()
                                    .h(px(9.0))
                                    .flex()
                                    .items_center()
                                    .child(div().w_full().h(px(1.0)).bg(palette.border)),
                            )
                            .child(
                                action(
                                    "order",
                                    Key::EditorEdgelessPresentFrameOrder.t(locale),
                                    palette,
                                    cx,
                                    |this, cx| {
                                        this.toggle_presentation_menu(Menu::Frames, cx);
                                    },
                                )
                                .w_full()
                                .h(px(32.0))
                                .px(px(8.0))
                                .text_size(px(14.0))
                                .child(Key::EditorEdgelessPresentFrameOrder.t(locale))
                                .child(div().flex_1()),
                            )
                    }),
            }
        });

        let frames_menu_open =
            state.menu == Some(Menu::Frames) && !self.is_edgeless_write_readonly();
        div()
            .absolute()
            .inset_0()
            .when(frames_menu_open, |root| {
                root.on_mouse_move(cx.listener(|this, event: &ui::MouseMoveEvent, _, cx| {
                    this.update_presentation_frame_drag(
                        f32::from(event.position.x),
                        f32::from(event.position.y),
                        cx,
                    );
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, event: &ui::MouseUpEvent, _, cx| {
                        this.finish_presentation_frame_drag(
                            Some((f32::from(event.position.x), f32::from(event.position.y))),
                            cx,
                        );
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.finish_presentation_frame_drag(None, cx);
                    }),
                )
            })
            .child(
                div()
                    .absolute()
                    .left_0()
                    .bottom(px(BOTTOM))
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(strip),
            )
            .children(menu)
            .into_any_element()
    }

    fn presentation_frame_rows(
        &self,
        max_height: f32,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const ROW_HEIGHT: f32 = FRAME_ORDER_ROW_HEIGHT;
        let state = &self.edgeless_presentation;
        let readonly = self.is_edgeless_write_readonly();
        let content_height = state.frames.len() as f32 * ROW_HEIGHT;
        let height = content_height.min(max_height);
        let max_scroll = content_height - height;
        let scroll_y = state.frame_scroll_y.clamp(0.0, max_scroll);
        let hover = palette.hover;
        let locale = self.locale;
        let indicator_idle = self
            .theme
            .css_var("--affine-placeholder-color")
            .unwrap_or(palette.text_secondary)
            .opacity(0.45);
        let active_drag = state.frame_drag.as_ref().filter(|drag| drag.active);
        let drop_indicator_y = active_drag.and_then(|drag| {
            let slot = drag.target_slot?;
            let source_index = state
                .frames
                .iter()
                .position(|frame| frame.id == drag.source_id)?;
            (slot != source_index && slot != source_index + 1)
                .then(|| (slot as f32 * ROW_HEIGHT - scroll_y).clamp(0.0, (height - 2.0).max(0.0)))
        });
        let rows = state.frames.iter().enumerate().map(|(index, frame)| {
            let id = frame.id.clone();
            let drag_id = id.clone();
            let label = if frame.title.is_empty() {
                i18n::editor_edgeless_present_frame_number(locale, &(index + 1))
            } else {
                frame.title.clone()
            };
            let is_dragged = active_drag.is_some_and(|drag| drag.source_id == frame.id);
            let indicator_color = if is_dragged {
                palette.brand
            } else {
                indicator_idle
            };
            div()
                .id(("presentation-frame", index))
                .h(px(ROW_HEIGHT))
                .w_full()
                .flex_shrink(0.0)
                .px(px(4.0))
                .gap(px(4.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .hover(move |style| style.bg(hover))
                .tab_index(0)
                .when(readonly, |el| el.cursor_pointer())
                .when(!readonly, |el| {
                    el.cursor_grab().on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &ui::MouseDownEvent, _, _| {
                            this.start_presentation_frame_drag(
                                &drag_id,
                                f32::from(event.position.x),
                                f32::from(event.position.y),
                            );
                        }),
                    )
                })
                .when(index == state.index || is_dragged, |el| el.bg(hover))
                .snapshot(
                    ui::snap_id!("chrome.edgeless_toolbar.presentation.order_menu.frame.{index}"),
                    Some(ui::snap_id!(
                        "chrome.edgeless_toolbar.presentation.order_menu"
                    )),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if std::mem::take(&mut this.edgeless_presentation.suppress_frame_click)
                        || this
                            .edgeless_presentation
                            .frame_drag
                            .as_ref()
                            .is_some_and(|drag| drag.active)
                    {
                        return;
                    }
                    this.editor_focus.focus(window, cx);
                    this.select_presentation_frame(&id, cx);
                }))
                .when(!readonly, |el| {
                    el.child(
                        div()
                            .w(px(4.0))
                            .h(px(12.0))
                            .mr(px(2.0))
                            .flex_shrink(0.0)
                            .rounded(px(1.0))
                            .bg(indicator_color)
                            .snapshot(
                                ui::snap_id!(
                                    "chrome.edgeless_toolbar.presentation.order_menu.frame.{index}.drag_indicator"
                                ),
                                Some(ui::snap_id!(
                                    "chrome.edgeless_toolbar.presentation.order_menu.frame.{index}"
                                )),
                            ),
                    )
                })
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(14.0))
                        .child(label),
                )
        });
        let list_bounds = state.frame_list_bounds.clone();
        div()
            .relative()
            .h(px(height))
            .overflow_hidden()
            .child(
                ui::canvas(
                    move |bounds, _, _| {
                        list_bounds.set(Some((
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                        )));
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
                let (_, delta) = wheel_delta(event, height);
                let mut axis =
                    ScrollAxis::new(this.edgeless_presentation.frame_scroll_y, max_scroll);
                if axis.apply(delta) {
                    this.edgeless_presentation.frame_scroll_y = axis.offset;
                    this.refresh_presentation_frame_drag_on_scroll();
                    cx.notify();
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right(px(0.0))
                    .top(px(-scroll_y))
                    .flex()
                    .flex_col()
                    .children(rows),
            )
            .when_some(drop_indicator_y, |el, top| {
                el.child(
                    div()
                        .absolute()
                        .left(px(4.0))
                        .right(px(4.0))
                        .top(px(top))
                        .h(px(2.0))
                        .rounded(px(1.0))
                        .bg(palette.brand)
                        .snapshot(
                            ui::snap_id!(
                                "chrome.edgeless_toolbar.presentation.order_menu.drop_indicator"
                            ),
                            Some(ui::snap_id!(
                                "chrome.edgeless_toolbar.presentation.order_menu"
                            )),
                        ),
                )
            })
    }

    fn toggle_presentation_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        let state = &mut self.edgeless_presentation;
        state.menu = (state.menu != Some(menu)).then_some(menu);
        state.frame_scroll_y = 0.0;
        state.frame_drag = None;
        state.suppress_frame_click = false;
        cx.notify();
    }
}

fn divider(palette: &Palette) -> impl IntoElement {
    ui_kit::hairline_v(palette.border).length(px(24.0))
}

fn icon(data: &'static [u8], color: Hsla) -> impl IntoElement {
    svg().data(data).size(px(24.0)).text_color(color)
}

fn icon_def(def: &'static IconDef, color: Hsla) -> impl IntoElement {
    ui::canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            IconPaint::from_def(def).paint(bounds, color, window, cx);
        },
    )
    .size(px(24.0))
}

fn action(
    name: &'static str,
    label: &'static str,
    palette: &Palette,
    cx: &mut Context<PlaygroundView>,
    activate: impl Fn(&mut PlaygroundView, &mut Context<PlaygroundView>) + 'static,
) -> Stateful<ui::Div> {
    let hover = palette.hover;
    let mut button = div()
        .id(name)
        .snapshot(
            ui::snap_id!("chrome.edgeless_toolbar.presentation.{name}"),
            Some(ui::snap_id!("chrome.edgeless_toolbar.presentation")),
        )
        .size(px(24.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .tab_index(0)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .focus_visible(move |style| style.bg(hover))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.editor_focus.focus(window, cx);
            activate(this, cx);
        }));
    let (bg, fg) = toolbar_tooltip_colors(palette);
    button
        .interactivity()
        .tooltip(ui_kit::static_tooltip(move |_, _| {
            ui_kit::tooltip_bubble(label, bg, fg)
        }));
    button
}

fn setting(
    name: &'static str,
    label: &'static str,
    checked: bool,
    palette: &Palette,
    cx: &mut Context<PlaygroundView>,
    activate: impl Fn(&mut PlaygroundView, &mut Context<PlaygroundView>) + 'static,
) -> impl IntoElement {
    action(name, label, palette, cx, activate)
        .w_full()
        .h(px(32.0))
        .px(px(8.0))
        .text_size(px(14.0))
        .child(label)
        .child(div().flex_1())
        .child(
            div()
                .w(px(28.0))
                .h(px(16.0))
                .px(px(2.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .bg(if checked {
                    palette.brand
                } else {
                    palette.border
                })
                .children(checked.then(|| div().flex_1()))
                .child(div().size(px(12.0)).rounded(px(6.0)).bg(ui::white())),
        )
}

#[cfg(test)]
pub(super) mod tests {
    use ui::{AppContext, DevicePixels, HeadlessPlatform, SvgRenderer, SvgSize, size};

    use super::super::edgeless_toolbar_tests::{build_edgeless_toolbar_test_doc, maybe_save_png};
    use crate::{PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView, theme::icons};

    pub(in crate::edgeless) fn rasterize_alpha_mask(
        renderer: &SvgRenderer,
        svg_bytes: &[u8],
        px_size: i32,
    ) -> Vec<u8> {
        let parsed = renderer.parse_svg(svg_bytes).expect("parse icon svg");
        let image = renderer
            .render_parsed(
                &parsed,
                SvgSize::ExactSize(size(DevicePixels(px_size), DevicePixels(px_size))),
            )
            .expect("rasterize icon svg");
        image
            .as_bytes(0)
            .expect("rendered frame bytes")
            .chunks_exact(4)
            .map(|bgra| bgra[3])
            .collect()
    }

    #[track_caller]
    pub(in crate::edgeless) fn assert_alpha_mask_close(
        name: &str,
        actual: &[u8],
        legacy: &[u8],
        max_delta: u8,
        max_differing_pixels: usize,
        max_total_delta: usize,
    ) {
        assert_eq!(actual.len(), legacy.len(), "{name}: mask lengths differ");
        assert!(
            actual.iter().any(|&alpha| alpha > 0) && legacy.iter().any(|&alpha| alpha > 0),
            "{name}: empty alpha mask"
        );
        let mut differing_pixels = 0;
        let mut total_delta = 0;
        for (index, (&actual_alpha, &legacy_alpha)) in actual.iter().zip(legacy).enumerate() {
            let delta = actual_alpha.abs_diff(legacy_alpha);
            assert!(
                delta <= max_delta,
                "{name}: pixel {index} delta {delta} exceeds {max_delta}"
            );
            differing_pixels += usize::from(delta > 0);
            total_delta += usize::from(delta);
        }
        assert!(
            differing_pixels <= max_differing_pixels,
            "{name}: {differing_pixels} differing pixels exceed {max_differing_pixels}"
        );
        // A fixed mask size makes the total delta an exact bound on the mean.
        assert!(
            total_delta <= max_total_delta,
            "{name}: total alpha delta {total_delta} exceeds {max_total_delta}"
        );
    }

    #[test]
    fn presentation_toolbar_production_code_has_no_inline_svg() {
        let source = include_str!("present_toolbar.rs");
        let (production, _) = source
            .split_once("\n#[cfg(test)]\n")
            .expect("present_toolbar.rs must contain #[cfg(test)] module");
        assert!(
            !production.contains("<svg"),
            "production code in present_toolbar.rs must not contain inline <svg"
        );
    }

    #[test]
    fn presentation_toolbar_token_icons_match_rasterized_masks() {
        const SIZE: i32 = 48;
        const LEGACY_PREVIOUS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"> <path fill="currentColor" fill-rule="evenodd" d="M7.53 7.47a.75.75 0 0 1 0 1.06l-2.72 2.72H21a.75.75 0 0 1 0 1.5H4.81l2.72 2.72a.75.75 0 1 1-1.06 1.06l-4-4a.75.75 0 0 1 0-1.06l4-4a.75.75 0 0 1 1.06 0" clip-rule="evenodd"/> </svg>"#;
        const LEGACY_NEXT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"> <path fill="currentColor" fill-rule="evenodd" d="M16.47 7.47a.75.75 0 0 1 1.06 0l4 4a.75.75 0 0 1 0 1.06l-4 4a.75.75 0 1 1-1.06-1.06l2.72-2.72H3a.75.75 0 0 1 0-1.5h16.19l-2.72-2.72a.75.75 0 0 1 0-1.06" clip-rule="evenodd"/> </svg>"#;
        const LEGACY_ORDER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"> <path fill="currentColor" fill-rule="evenodd" d="M11.754 3.802a.75.75 0 0 1 .631-.01l7.92 3.523a.75.75 0 0 1 .021 1.36l-8.08 3.904a.75.75 0 0 1-.632.01L3.696 9.067a.75.75 0 0 1-.021-1.36zm.34 1.502-6.312 3.05 6.124 2.723 6.312-3.049zm8.581 6.56a.75.75 0 0 1-.349 1.002l-8.08 3.904a.75.75 0 0 1-.632.01l-7.919-3.523a.75.75 0 0 1 .61-1.37l7.601 3.38 7.768-3.752a.75.75 0 0 1 1.001.35m0 4.31a.75.75 0 0 1-.349 1.001l-8.08 3.904a.75.75 0 0 1-.632.01l-7.919-3.522a.75.75 0 0 1 .61-1.371l7.601 3.381 7.768-3.752a.75.75 0 0 1 1.001.349" clip-rule="evenodd"/> </svg>"#;
        const LEGACY_STOP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path fill="currentColor" fill-rule="evenodd" d="M20.5 12a8.5 8.5 0 1 1-17 0 8.5 8.5 0 0 1 17 0m1.5 0c0 5.523-4.477 10-10 10S2 17.523 2 12 6.477 2 12 2s10 4.477 10 10M10 8a2 2 0 0 0-2 2v4a2 2 0 0 0 2 2h4a2 2 0 0 0 2-2v-4a2 2 0 0 0-2-2z" clip-rule="evenodd"/></svg>"#;

        let platform = HeadlessPlatform::new(64, 64, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|_| {});
        let renderer = app.update(|cx| cx.svg_renderer());

        // Use the measured limits for the peak, pixel count, and total alpha delta.
        for (def, legacy_svg, max_delta, max_pixels, max_total) in [
            (&icons::START_POINT_ARROW, LEGACY_PREVIOUS, 0, 0, 0),
            (&icons::END_POINT_ARROW, LEGACY_NEXT, 0, 0, 0),
            (&icons::LAYER, LEGACY_ORDER, 32, 51, 976),
            (&icons::STOP_AI, LEGACY_STOP, 16, 1, 16),
        ] {
            let token_mask = rasterize_alpha_mask(&renderer, def.svg.as_bytes(), SIZE);
            let legacy_mask = rasterize_alpha_mask(&renderer, legacy_svg, SIZE);
            assert_alpha_mask_close(
                def.name,
                &token_mask,
                &legacy_mask,
                max_delta,
                max_pixels,
                max_total,
            );
        }

        let expand_close_mask =
            rasterize_alpha_mask(&renderer, icons::EXPAND_CLOSE.svg.as_bytes(), SIZE);
        assert!(
            expand_close_mask.iter().any(|&alpha| alpha > 0),
            "EXPAND_CLOSE must rasterize non-empty pixels"
        );
        let side = SIZE as usize;
        for i in 0..side {
            assert_eq!(expand_close_mask[i], 0, "EXPAND_CLOSE clipped on top edge");
            assert_eq!(
                expand_close_mask[(side - 1) * side + i],
                0,
                "EXPAND_CLOSE clipped on bottom edge"
            );
            assert_eq!(
                expand_close_mask[i * side],
                0,
                "EXPAND_CLOSE clipped on left edge"
            );
            assert_eq!(
                expand_close_mask[i * side + (side - 1)],
                0,
                "EXPAND_CLOSE clipped on right edge"
            );
        }
    }

    #[test]
    fn presentation_toolbar_fullscreen_renders_in_light_and_dark() {
        for (theme, label) in [
            (PlaygroundTheme::Light, "light"),
            (PlaygroundTheme::Dark, "dark"),
        ] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|cx| {
                            let mut view = PlaygroundView::with_options(
                                PlaygroundOptions {
                                    theme,
                                    mode: PlaygroundMode::Edgeless,
                                    ..Default::default()
                                },
                                cx,
                            );
                            view.set_document(build_edgeless_toolbar_test_doc(), cx);
                            view.set_edgeless_camera(-20.0, -40.0, 1.0, cx);
                            view
                        })
                    })
                })
                .unwrap();
            let hw = platform.windows().into_iter().next().unwrap();
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.toggle_presentation(window, cx);
                    view.set_presentation_fullscreen(true, cx);
                })
            })
            .unwrap();
            hw.request_frame();

            let snap = app
                .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
                .unwrap();
            assert!(
                snap.elements
                    .contains_key("chrome.edgeless_toolbar.presentation.fullscreen")
            );
            maybe_save_png(&app, win, &format!("present-toolbar-{label}.png"));
        }
    }

    #[test]
    fn presentation_counter_keeps_full_width_beside_a_long_title() {
        use blocksuite_playground_doc::schema::BlockSpec;

        let (_, app, win, hw) = super::super::edgeless_toolbar_tests::start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.edit_document(cx, |doc| {
                    doc.workspace
                        .page_mut(crate::HOME_PAGE_ID)
                        .unwrap()
                        .add_block(
                            "deck",
                            BlockSpec::Frame {
                                title: "A".into(),
                                xywh: Some("[3000,0,600,400]".into()),
                                presentation_index: Some("a9".into()),
                            },
                            Some("surf"),
                            None,
                            100,
                        )
                        .unwrap();
                });
                view.edgeless_set_selection(["deck".to_string()], cx);
                view.toggle_presentation(window, cx);
            })
        })
        .unwrap();
        let mut count_widths = Vec::new();
        for title in ["A", "Workspace Overview Workspace Overview"] {
            if title != "A" {
                app.update(|cx| {
                    win.update(cx, |view, _, cx| {
                        let commit = view
                            .page_mut()
                            .unwrap()
                            .splice_block_title_text("deck", 0, 1, title, 200)
                            .unwrap()
                            .unwrap();
                        view.did_edgeless_doc_commit(commit, cx);
                    })
                })
                .unwrap();
            }
            hw.request_frame();
            let snap = app
                .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
                .unwrap();
            let bounds = |key: &str| {
                let b = &snap.elements[key].bounds;
                (b.x, b.x + b.width, b.width)
            };
            let current = bounds("chrome.edgeless_toolbar.presentation.current");
            let shown = bounds("chrome.edgeless_toolbar.presentation.current.title");
            let count = bounds("chrome.edgeless_toolbar.presentation.current.count");
            assert_eq!(current.2, 140.0, "{title}");
            assert!(shown.1 <= count.0, "{title}: {shown:?} {count:?}");
            assert!(count.1 <= current.1, "{title}: {count:?} {current:?}");
            count_widths.push(count.2);
        }
        assert!(count_widths[0] > 0.0);
        assert_eq!(count_widths[0], count_widths[1]);
    }

    #[test]
    fn presentation_settings_menu_has_only_two_toggles_and_dense_order_after_hide() {
        const STRIP: &str = "chrome.edgeless_toolbar.presentation";
        for (theme, label) in [
            (PlaygroundTheme::Light, "light"),
            (PlaygroundTheme::Dark, "dark"),
        ] {
            for (width, dense) in [(1280, false), (520, true)] {
                let platform = HeadlessPlatform::new(width, 420, 1.0);
                let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                    crate::register_bundled_fonts(cx).unwrap();
                });
                let win = app
                    .update(|cx| {
                        cx.open_window(ui::WindowOptions::default(), |_, cx| {
                            cx.new(|cx| {
                                let mut view = PlaygroundView::with_options(
                                    PlaygroundOptions {
                                        theme,
                                        mode: PlaygroundMode::Edgeless,
                                        ..Default::default()
                                    },
                                    cx,
                                );
                                view.set_document(build_edgeless_toolbar_test_doc(), cx);
                                view.set_edgeless_camera(-20.0, -40.0, 1.0, cx);
                                view
                            })
                        })
                    })
                    .unwrap();
                let hw = platform.windows().into_iter().next().unwrap();
                hw.request_frame();
                app.update(|cx| {
                    win.update(cx, |view, window, cx| {
                        view.toggle_presentation(window, cx);
                        view.toggle_presentation_menu(super::Menu::Settings, cx);
                    })
                })
                .unwrap();
                hw.request_frame();

                let snap = app
                    .update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
                    .unwrap();
                assert!(
                    snap.elements
                        .contains_key(&format!("{STRIP}.settings_menu"))
                );
                assert!(snap.elements.contains_key(&format!("{STRIP}.black")));
                assert!(snap.elements.contains_key(&format!("{STRIP}.hide")));
                assert!(
                    !snap.elements.contains_key(&format!("{STRIP}.size")),
                    "Playback Settings must omit Fill screen ({label}, dense={dense})"
                );
                let black_y = snap.elements[&format!("{STRIP}.black")].bounds.y;
                let hide_y = snap.elements[&format!("{STRIP}.hide")].bounds.y;
                assert!(
                    black_y < hide_y,
                    "Black background must precede Hide toolbar"
                );
                if dense {
                    let order_y = snap.elements[&format!("{STRIP}.order")].bounds.y;
                    assert!(
                        hide_y < order_y,
                        "Dense Frame Order ({order_y}) must appear after Hide toolbar ({hide_y})"
                    );
                }
            }
        }
    }

    #[test]
    fn presentation_frame_order_drag_reorders_undoes_redoes_and_guards_edge_cases() {
        use blocksuite_playground_doc::schema::BlockSpec;
        use ui::{
            KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
            MouseUpEvent, PlatformInput, point, px,
        };

        const ORDER: &str = "chrome.edgeless_toolbar.presentation.order_menu";
        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let platform = HeadlessPlatform::new(640, 420, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|cx| {
                            let mut view = PlaygroundView::with_options(
                                PlaygroundOptions {
                                    theme,
                                    mode: PlaygroundMode::Edgeless,
                                    ..Default::default()
                                },
                                cx,
                            );
                            view.set_document(build_edgeless_toolbar_test_doc(), cx);
                            view.edit_document(cx, |doc| {
                                let page = doc.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
                                for id in ["frame-outer", "frame-empty"] {
                                    page.delete_block_subtree("surf", id, 100).unwrap();
                                }
                                for (id, title, index, xywh) in [
                                    ("f-intro", "Intro", "a0", "[0,0,500,320]"),
                                    ("f-arch", "Architecture", "a1", "[600,0,500,320]"),
                                    ("f-sum", "Summary", "a2", "[1200,0,500,320]"),
                                ] {
                                    page.add_block(
                                        id,
                                        BlockSpec::Frame {
                                            title: title.into(),
                                            xywh: Some(xywh.into()),
                                            presentation_index: Some(index.into()),
                                        },
                                        Some("surf"),
                                        None,
                                        101,
                                    )
                                    .unwrap();
                                }
                            });
                            view.set_edgeless_camera(-20.0, -40.0, 1.0, cx);
                            view
                        })
                    })
                })
                .unwrap();
            let hw = platform.windows().into_iter().next().unwrap();
            hw.request_frame();
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.toggle_presentation(window, cx);
                    view.toggle_presentation_menu(super::Menu::Frames, cx);
                })
            })
            .unwrap();
            hw.request_frame();

            let snap = || {
                app.update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
                    .unwrap()
            };
            let order_state = || {
                app.update(|cx| {
                    win.update(cx, |view, _, _| {
                        let ids: Vec<String> = view
                            .edgeless_presentation
                            .frames
                            .iter()
                            .map(|f| f.id.clone())
                            .collect();
                        (
                            ids,
                            view.edgeless_presentation.index,
                            view.edgeless_presentation.menu,
                            view.doc_rev,
                        )
                    })
                })
                .unwrap()
            };

            let before_snap = snap();
            for i in 0..3 {
                assert!(
                    before_snap
                        .elements
                        .contains_key(&format!("{ORDER}.frame.{i}.drag_indicator")),
                    "writable row {i} must show drag indicator"
                );
            }

            // Drag row 2 ("Summary") to slot 0 (above "Intro").
            let r0 = before_snap.elements[&format!("{ORDER}.frame.0")].bounds;
            let r2 = before_snap.elements[&format!("{ORDER}.frame.2")].bounds;
            let start = point(px(r2.x + 20.0), px(r2.y + r2.height * 0.5));
            let top_slot = point(px(r0.x + 20.0), px(r0.y + 4.0));
            hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: top_slot,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
            platform.run_until_parked();
            hw.request_frame();
            assert!(
                snap()
                    .elements
                    .contains_key(&format!("{ORDER}.drop_indicator")),
                "active drag must paint drop insertion indicator"
            );
            hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: top_slot,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            platform.run_until_parked();
            hw.request_frame();

            let (ids, current_idx, menu_after_drag, rev_after_drag) = order_state();
            assert_eq!(ids, ["f-sum", "f-intro", "f-arch"]);
            assert_eq!(current_idx, 1, "active frame Intro tracks its new index");
            assert!(menu_after_drag == Some(super::Menu::Frames));

            if theme == PlaygroundTheme::Dark {
                continue;
            }

            // Undo & Redo round-trip in 1 step.
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let commit = view.page_mut().unwrap().undo().unwrap().unwrap();
                    view.did_edgeless_doc_commit(commit, cx);
                    view.update_presentation_camera(size(px(640.0), px(420.0)));
                })
            })
            .unwrap();
            assert_eq!(order_state().0, ["f-intro", "f-arch", "f-sum"]);
            assert_eq!(order_state().1, 0);

            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let commit = view.page_mut().unwrap().redo().unwrap().unwrap();
                    view.did_edgeless_doc_commit(commit, cx);
                    view.update_presentation_camera(size(px(640.0), px(420.0)));
                })
            })
            .unwrap();
            assert_eq!(order_state().0, ["f-sum", "f-intro", "f-arch"]);
            assert_eq!(order_state().1, 1);

            // Escape cancels an active drag without closing the menu or writing to the doc.
            let rev_before_esc = order_state().3;
            hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: top_slot,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
            hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse("escape").unwrap(),
                is_held: false,
                prefer_character_input: false,
            }));
            hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: top_slot,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            platform.run_until_parked();
            hw.request_frame();
            assert_eq!(order_state().0, ["f-sum", "f-intro", "f-arch"]);
            assert_eq!(order_state().2, Some(super::Menu::Frames));
            assert_eq!(order_state().3, rev_before_esc);

            // Dropping outside container or onto same slot produces 0 writes.
            let outside = point(px(10.0), px(10.0));
            hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: outside,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }));
            hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: outside,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
            platform.run_until_parked();
            assert_eq!(order_state().3, rev_before_esc);

            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    assert!(!view.reorder_presentation_frame("f-sum", 0, cx));
                    assert!(!view.reorder_presentation_frame("f-sum", 1, cx));
                    assert!(!view.reorder_presentation_frame("f-sum", 99, cx));
                })
            })
            .unwrap();
            assert_eq!(order_state().3, rev_before_esc);

            // Short click still jumps to frame and closes menu with 0 writes.
            let row2_center = point(px(r2.x + r2.width * 0.5), px(r2.y + r2.height * 0.5));
            hw.simulate_click(row2_center);
            platform.run_until_parked();
            hw.request_frame();
            assert_eq!(order_state().1, 2);
            assert_eq!(order_state().2, None);
            assert_eq!(order_state().3, rev_before_esc);
            assert!(rev_after_drag > 0);

            // Read-only mode hides drag indicators and rejects reorder while keeping click jump.
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.set_edgeless_readonly(true, window, cx);
                    view.toggle_presentation(window, cx);
                    view.toggle_presentation_menu(super::Menu::Frames, cx);
                })
            })
            .unwrap();
            hw.request_frame();
            let ro_snap = snap();
            assert!(
                !ro_snap
                    .elements
                    .contains_key(&format!("{ORDER}.frame.0.drag_indicator"))
            );
            let ro_rev = order_state().3;
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    assert!(!view.reorder_presentation_frame("f-arch", 0, cx));
                })
            })
            .unwrap();
            assert_eq!(order_state().3, ro_rev);
            let ro_r0 = ro_snap.elements[&format!("{ORDER}.frame.0")].bounds;
            hw.simulate_click(point(
                px(ro_r0.x + ro_r0.width * 0.5),
                px(ro_r0.y + ro_r0.height * 0.5),
            ));
            platform.run_until_parked();
            hw.request_frame();
            assert_eq!(order_state().1, 0, "readonly short click still jumps");
            assert_eq!(order_state().3, ro_rev);

            // Legacy / duplicate presentationIndex values normalize cleanly in 1 transaction.
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.set_edgeless_readonly(false, window, cx);
                    view.edit_document(cx, |doc| {
                        let page = doc.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
                        for id in ["f-sum", "f-intro", "f-arch"] {
                            page.set_block_prop(
                                id,
                                "prop:presentationIndex",
                                y_octo::SessionValue::Any(y_octo::Any::String("dup".into())),
                                200,
                            )
                            .unwrap();
                        }
                    });
                    if view.edgeless.authoring.tool != super::super::EdgelessTool::Present {
                        view.toggle_presentation(window, cx);
                    }
                    assert!(view.reorder_presentation_frame("f-arch", 0, cx));
                    assert_eq!(view.edgeless_presentation.frames[0].id, "f-arch");
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn presentation_frame_order_drag_scroll_release_non_ascii_and_escape() {
        use blocksuite_playground_doc::schema::BlockSpec;
        use ui::{
            KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
            MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point,
            px,
        };

        const ORDER: &str = "chrome.edgeless_toolbar.presentation.order_menu";
        let platform = HeadlessPlatform::new(640, 420, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::with_options(
                            PlaygroundOptions {
                                theme: PlaygroundTheme::Light,
                                mode: PlaygroundMode::Edgeless,
                                ..Default::default()
                            },
                            cx,
                        );
                        view.set_document(build_edgeless_toolbar_test_doc(), cx);
                        view.edit_document(cx, |doc| {
                            let page = doc.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
                            for id in ["frame-outer", "frame-empty"] {
                                page.delete_block_subtree("surf", id, 100).unwrap();
                            }
                            for i in 0..20 {
                                page.add_block(
                                    &format!("f-{i:02}"),
                                    BlockSpec::Frame {
                                        title: format!("Frame {i:02}"),
                                        xywh: Some(format!("[{},0,400,260]", i * 440)),
                                        presentation_index: Some(format!("a{i:02}")),
                                    },
                                    Some("surf"),
                                    None,
                                    101 + i as u64,
                                )
                                .unwrap();
                            }
                        });
                        view.set_edgeless_camera(-20.0, -40.0, 1.0, cx);
                        view
                    })
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.toggle_presentation(window, cx);
                view.toggle_presentation_menu(super::Menu::Frames, cx);
            })
        })
        .unwrap();
        hw.request_frame();

        let snap = || {
            app.update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
                .unwrap()
        };
        let frame_ids = || {
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    view.edgeless_presentation
                        .frames
                        .iter()
                        .map(|f| f.id.clone())
                        .collect::<Vec<_>>()
                })
            })
            .unwrap()
        };

        // 1. Scroll 90px down during an active drag and release in place -> drops into scrolled slot.
        let s0 = snap();
        let r0 = s0.elements[&format!("{ORDER}.frame.0")].bounds;
        let r1 = s0.elements[&format!("{ORDER}.frame.1")].bounds;
        let p0 = point(px(r0.x + 20.0), px(r0.y + r0.height * 0.5));
        let p_active = point(px(r1.x + 20.0), px(r1.y + r1.height * 0.5));
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: p0,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: p_active,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }));
        hw.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: p_active,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-90.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        }));
        platform.run_until_parked();
        hw.request_frame();
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: p_active,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
        hw.request_frame();

        let ids_after_scroll_drop = frame_ids();
        let new_pos = ids_after_scroll_drop
            .iter()
            .position(|id| id == "f-00")
            .unwrap();
        assert!(
            new_pos >= 3,
            "scrolling 90px down during drag must advance drop slot (got pos={new_pos})"
        );

        // 2. Last Move inside list, MouseUp outside list -> cancels with 0 writes.
        let rev_before_out = app
            .update(|cx| win.update(cx, |view, _, _| view.doc_rev))
            .unwrap();
        let s1 = snap();
        let first_visible = s1.elements[&format!("{ORDER}.frame.3")].bounds;
        let next_visible = s1.elements[&format!("{ORDER}.frame.4")].bounds;
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(
                px(first_visible.x + 20.0),
                px(first_visible.y + first_visible.height * 0.5),
            ),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(
                px(next_visible.x + 20.0),
                px(next_visible.y + next_visible.height * 0.5),
            ),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(12.0), px(12.0)),
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
        assert_eq!(
            app.update(|cx| win.update(cx, |view, _, _| view.doc_rev))
                .unwrap(),
            rev_before_out,
            "MouseUp outside list bounds must not commit stale target_slot"
        );

        // 3. Sub-threshold (<4px) move + Escape + same-row MouseUp must not jump or close menu;
        //    cross-row Escape + MouseUp must clear suppress_frame_click.
        let (idx_before_esc, _) = app
            .update(|cx| {
                win.update(cx, |view, _, _| {
                    (
                        view.edgeless_presentation.index,
                        view.edgeless_presentation.menu,
                    )
                })
            })
            .unwrap();
        let row_target = s1.elements[&format!("{ORDER}.frame.5")].bounds;
        let row_down = point(
            px(row_target.x + 20.0),
            px(row_target.y + row_target.height * 0.5),
        );
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: row_down,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(row_down.x, row_down.y + px(2.0)),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }));
        hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse("escape").unwrap(),
            is_held: false,
            prefer_character_input: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: row_down,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert_eq!(
                    view.edgeless_presentation.index, idx_before_esc,
                    "sub-threshold Escape + same-row release must not jump frame"
                );
                assert_eq!(view.edgeless_presentation.menu, Some(super::Menu::Frames));
                assert!(!view.edgeless_presentation.suppress_frame_click);
            })
        })
        .unwrap();

        // Cross-row Escape + release on another row must clear suppress_frame_click.
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: row_down,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse("escape").unwrap(),
            is_held: false,
            prefer_character_input: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(
                px(first_visible.x + 20.0),
                px(first_visible.y + first_visible.height * 0.5),
            ),
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert!(
                    !view.edgeless_presentation.suppress_frame_click,
                    "cross-row Escape release must clear suppress_frame_click"
                );
            })
        })
        .unwrap();

        // 4. Non-ASCII legacy presentationIndex ("a中", "b00") normalizes without panic and undoes in 1 step.
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.edit_document(cx, |doc| {
                    let page = doc.workspace.page_mut(crate::HOME_PAGE_ID).unwrap();
                    for i in 0..20 {
                        page.delete_block_subtree("surf", &format!("f-{i:02}"), 300)
                            .unwrap();
                    }
                    for (id, title, index, x) in [
                        ("f-zh", "First", "a中", 0),
                        ("f-ascii", "Second", "b00", 500),
                    ] {
                        page.add_block(
                            id,
                            BlockSpec::Frame {
                                title: title.into(),
                                xywh: Some(format!("[{x},0,400,260]")),
                                presentation_index: Some(index.into()),
                            },
                            Some("surf"),
                            None,
                            301,
                        )
                        .unwrap();
                    }
                });
                if view.edgeless.authoring.tool != super::super::EdgelessTool::Present {
                    view.toggle_presentation(window, cx);
                }
                assert!(view.reorder_presentation_frame("f-ascii", 0, cx));
                let reordered: Vec<&str> = view
                    .edgeless_presentation
                    .frames
                    .iter()
                    .map(|f| f.id.as_str())
                    .collect();
                assert_eq!(reordered, ["f-ascii", "f-zh"]);
                let commit = view.page_mut().unwrap().undo().unwrap().unwrap();
                view.did_edgeless_doc_commit(commit, cx);
                view.update_presentation_camera(size(px(640.0), px(420.0)));
                let restored: Vec<&str> = view
                    .edgeless_presentation
                    .frames
                    .iter()
                    .map(|f| f.id.as_str())
                    .collect();
                assert_eq!(restored, ["f-zh", "f-ascii"]);
            })
        })
        .unwrap();
    }
}
