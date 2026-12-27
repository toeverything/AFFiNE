use blocksuite_editor::{
    i18n::{self, Key},
    overlays::toolbar_tooltip_colors,
    scroll::{ScrollAxis, wheel_delta},
    theme::IconPaint,
};
use ui::{
    AnyElement, Context, Hsla, MouseButton, Pixels, Size, Stateful, div, prelude::*, px, svg,
};

use super::{EDGELESS_VIEWPORT_ID, NavigatorMode, PRESENTATION_ICON, present::Menu};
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
                        "size",
                        Key::EditorEdgelessPresentFillScreen.t(locale),
                        state.mode == NavigatorMode::Fill,
                        palette,
                        cx,
                        |this, cx| this.toggle_presentation_size(cx),
                    ))
                    .when(dense, |content| {
                        content.child(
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
                            .child(Key::EditorEdgelessPresentFrameOrder.t(locale)),
                        )
                    })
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
                    )),
            }
        });

        div()
            .absolute()
            .inset_0()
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
        const ROW_HEIGHT: f32 = 30.0;
        let state = &self.edgeless_presentation;
        let content_height = state.frames.len() as f32 * ROW_HEIGHT;
        let height = content_height.min(max_height);
        let max_scroll = content_height - height;
        let scroll_y = state.frame_scroll_y.clamp(0.0, max_scroll);
        let hover = palette.hover;
        let locale = self.locale;
        let rows = state.frames.iter().enumerate().map(|(index, frame)| {
            let id = frame.id.clone();
            let label = if frame.title.is_empty() {
                i18n::editor_edgeless_present_frame_number(locale, &(index + 1))
            } else {
                frame.title.clone()
            };
            div()
                .id(("presentation-frame", index))
                .h(px(ROW_HEIGHT))
                .w_full()
                .flex_shrink(0.0)
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .hover(move |style| style.bg(hover))
                .tab_index(0)
                .cursor_pointer()
                .when(index == state.index, |el| el.bg(hover))
                .snapshot(
                    ui::snap_id!("chrome.edgeless_toolbar.presentation.order_menu.frame.{index}"),
                    Some(ui::snap_id!(
                        "chrome.edgeless_toolbar.presentation.order_menu"
                    )),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.editor_focus.focus(window, cx);
                    this.select_presentation_frame(&id, cx);
                }))
                .child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(14.0))
                        .child(label),
                )
        });
        div()
            .relative()
            .h(px(height))
            .overflow_hidden()
            .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
                let (_, delta) = wheel_delta(event, height);
                let mut axis =
                    ScrollAxis::new(this.edgeless_presentation.frame_scroll_y, max_scroll);
                if axis.apply(delta) {
                    this.edgeless_presentation.frame_scroll_y = axis.offset;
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
    }

    fn toggle_presentation_size(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.edgeless_presentation;
        state.mode = state.mode.toggled();
        self.center_presentation_frame(self.canvas_rect_cached().1);
        cx.notify();
    }

    fn toggle_presentation_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        let state = &mut self.edgeless_presentation;
        state.menu = (state.menu != Some(menu)).then_some(menu);
        state.frame_scroll_y = 0.0;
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
}
