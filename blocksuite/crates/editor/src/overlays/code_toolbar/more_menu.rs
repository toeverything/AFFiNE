//! Code block `⋮` More menu popover (`overlay.code_more_menu`).

use std::{cell::Cell, rc::Rc};

use blocksuite_playground_doc::read::BlockContent;
use ui::{
    AnyElement, App, Bounds, ClickEvent, Context, ElementId, MouseButton, MouseDownEvent, Overflow,
    SharedString, Window, div, point, prelude::*, px, size,
};
use ui_kit::{
    LogicalStyled as _,
    menu::{MENU_PADDING, menu_label},
};

use crate::{
    block_flow::{FlowRect, FormFactor, resolve_code_line_number_default},
    i18n::Key,
    theme::Palette,
};

use super::{
    CODE_MORE_MENU_MIN_WIDTH, CodeMoreActionKind, CodeMoreMenuState, MeasuredOverlayRect,
    OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_EDGE_MARGIN, POPOVER_GAP, Placement,
    TOOLBAR_CHROME_RADIUS, TriggerKey, desktop_code_more_trigger_world, effective_min_width, icon,
    measured_popover, place_popover, rect_intersects,
};

#[derive(Clone)]
enum MoreTriggerSource {
    Static(FlowRect),
    Live(Rc<Cell<Option<FlowRect>>>),
}

impl MoreTriggerSource {
    fn current(&self) -> Option<FlowRect> {
        match self {
            Self::Static(rect) => Some(*rect),
            Self::Live(cell) => cell.get(),
        }
    }
}

/// Document identity from the frame that created the listener.
#[derive(Clone)]
pub(super) struct CodeToolbarTarget {
    block_id: SharedString,
    doc_id: SharedString,
    generation: u64,
    menu_open_seq: Option<u64>,
}

impl CodeToolbarTarget {
    pub(super) fn new(overlays: &Overlays, scene: &OverlayScene<'_>, block_id: &str) -> Self {
        Self {
            block_id: block_id.to_owned().into(),
            doc_id: scene.snapshot.doc_id.clone().into(),
            generation: overlays.reset_generation,
            menu_open_seq: None,
        }
    }

    pub(super) fn element_id(&self, name: &'static str) -> ElementId {
        (
            ElementId::from((name, self.generation)),
            self.block_id.clone(),
        )
            .into()
    }

    pub(super) fn on_click<V: OverlayHost>(
        &self,
        cx: &Context<V>,
        event: OverlayEvent,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let target = self.clone();
        cx.listener(move |view, _: &ClickEvent, window, cx| {
            let current = match target.menu_open_seq {
                Some(open_seq) => view.code_menu_target_is_current(
                    target.generation,
                    &target.doc_id,
                    &target.block_id,
                    open_seq,
                ),
                None => view.code_toolbar_target_is_current(
                    target.generation,
                    &target.doc_id,
                    &target.block_id,
                ),
            };
            if current {
                view.dispatch_overlay(OverlayEvent::SetToolbarTooltip(None), window, cx);
                view.dispatch_overlay(event.clone(), window, cx);
            }
        })
    }
}

fn toggle_switch(
    suffix: &'static str,
    on: bool,
    direction: ui::Direction,
    palette: &Palette,
) -> AnyElement {
    let track_bg = if on { palette.brand } else { palette.border };
    let knob_x = if on { 14.0 } else { 2.0 };
    div()
        .flex_none()
        .w(px(28.0))
        .h(px(16.0))
        .snapshot(
            ui::snap_id!("overlay.code_more_menu.{suffix}.toggle"),
            Some(ui::snap_id!("overlay.code_more_menu")),
        )
        .snapshot_focused(on)
        .child(
            div()
                .relative()
                .size_full()
                .rounded(px(8.0))
                .bg(track_bg)
                .child(
                    div()
                        .absolute()
                        .inset_s(px(knob_x), direction)
                        .top(px(2.0))
                        .w(px(12.0))
                        .h(px(12.0))
                        .rounded(px(6.0))
                        .bg(palette.on_accent),
                ),
        )
        .into_any_element()
}

const DANGER_ROW_GROUP: &str = "code-more-danger";

#[allow(clippy::too_many_arguments)]
fn build_menu_row_shell(
    suffix: &'static str,
    open_seq: u64,
    leading: AnyElement,
    label: &'static str,
    toggle: Option<bool>,
    row_h: f32,
    direction: ui::Direction,
    palette: &Palette,
) -> ui::Stateful<ui::Div> {
    let mut row = div()
        .id((suffix, open_seq))
        .h(px(row_h))
        .px(px(8.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_size(px(13.0))
        .whitespace_nowrap()
        .text_color(palette.text_primary)
        .child(leading)
        .child(menu_label(label))
        .snapshot(
            ui::snap_id!("overlay.code_more_menu.{suffix}"),
            Some(ui::snap_id!("overlay.code_more_menu")),
        )
        .snapshot_text(label);
    if let Some(on) = toggle {
        row = row
            .child(toggle_switch(suffix, on, direction, palette))
            .snapshot_focused(on);
    }
    row
}

impl Overlays {
    fn dismiss_code_more_menu_immediately(&mut self) {
        if let Some(menu) = self.code_more_menu.take() {
            menu.clear_measured_hidden();
        }
    }

    pub(crate) fn render_code_more_menu<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        _window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        // Consume frame-scoped trigger anchors unconditionally so closed frames never leak
        // stale cells into later frames.
        let touch_anchor = self.touch_code_more_anchor.take();

        if self
            .code_more_menu
            .as_ref()
            .is_some_and(CodeMoreMenuState::is_hidden)
        {
            self.dismiss_code_more_menu_immediately();
            return None;
        }

        let (block_id, open_seq, interactive, progress, measured_cell) = {
            let menu = self.code_more_menu.as_mut()?;
            // Invalidate the previous frame's measured rect before resolving this frame.
            menu.reset_measured_pending();
            let progress = menu.presence.progress(now_ms);
            if menu.presence.closing && progress <= 0.0 {
                return None;
            }
            let interactive = !menu.presence.closing;
            let progress = if interactive {
                progress.max(0.01)
            } else {
                progress
            };
            (
                menu.block_id.clone(),
                menu.open_seq,
                interactive,
                progress,
                menu.measured_state_cell(),
            )
        };
        let active_note_anchor = self
            .trigger_bounds
            .take(&TriggerKey::ActiveNoteCodeMore(block_id.clone()));

        let Some(node) = scene.snapshot.block(&block_id) else {
            self.dismiss_code_more_menu_immediately();
            return None;
        };
        let (code_wrap, code_line_number) = match &node.content {
            BlockContent::Code { wrap, .. } => (
                *wrap,
                node.props
                    .get("prop:lineNumber")
                    .and_then(|v| v.as_bool())
                    .unwrap_or_else(|| {
                        resolve_code_line_number_default(
                            scene.default_code_line_numbers,
                            scene.form_factor,
                        )
                    }),
            ),
            _ => {
                self.dismiss_code_more_menu_immediately();
                return None;
            }
        };
        let Some(flow_block) = scene.layout.block(&block_id) else {
            self.dismiss_code_more_menu_immediately();
            return None;
        };

        let touch = scene.is_touch || scene.form_factor != FormFactor::Desktop;
        let vp = scene.popover_viewport();
        let trigger_source = if touch {
            match touch_anchor {
                Some((bid, rect)) if bid == block_id && rect_intersects(rect, vp) => {
                    MoreTriggerSource::Static(rect)
                }
                _ => {
                    self.dismiss_code_more_menu_immediately();
                    return None;
                }
            }
        } else if scene.screen_transform.is_some() {
            // Active Note: `push_active_note_code_toolbar` runs before `render_code_more_menu`
            // and wraps the rendered `⋮` button in `Overlays::probe_trigger_bounds` so the exact
            // laid-out, toolbar- and viewport-clipped pane-local rectangle is written into
            // `anchor_cell` before `MeasuredPopover::prepaint` executes in the same frame.
            match active_note_anchor {
                Some(anchor_cell) => MoreTriggerSource::Live(anchor_cell),
                None => {
                    self.dismiss_code_more_menu_immediately();
                    return None;
                }
            }
        } else {
            let more_world = desktop_code_more_trigger_world(flow_block.rect());
            let more_pane = scene.world_to_screen(&more_world);
            if !rect_intersects(more_pane, vp) {
                self.dismiss_code_more_menu_immediately();
                return None;
            }
            MoreTriggerSource::Static(more_pane)
        };

        let desktop_edits = !touch && !scene.page_readonly;
        let row_h = if touch { 44.0 } else { 30.0 };
        let max_w = (vp.w - 2.0 * POPOVER_EDGE_MARGIN).max(0.0);
        let max_h = (vp.h - 2.0 * POPOVER_EDGE_MARGIN).max(0.0);
        let effective_min_w = effective_min_width(CODE_MORE_MENU_MIN_WIDTH, max_w);

        let mut target = CodeToolbarTarget::new(self, scene, &block_id);
        target.menu_open_seq = Some(open_seq);
        let hover_bg = palette.hover;
        let err_bg = palette.error_background;
        let err_fg = palette.error;
        let make_row = |suffix: &'static str,
                        glyph: &'static str,
                        label: &'static str,
                        toggle: Option<bool>,
                        action: CodeMoreActionKind,
                        cx: &mut Context<V>| {
            let event = OverlayEvent::CodeMoreAction {
                block_id: block_id.clone(),
                action,
            };
            let danger_hover = interactive && suffix == "delete";
            let leading = if danger_hover {
                ui_kit::menu::menu_row_icon(
                    ui_tokens::icons::DELETE.svg.as_bytes(),
                    16.0,
                    palette.icon,
                    DANGER_ROW_GROUP,
                    true,
                    palette,
                )
                .into_any_element()
            } else {
                icon(glyph, 16.0, palette.icon).into_any_element()
            };
            let mut row = build_menu_row_shell(
                suffix,
                open_seq,
                leading,
                label,
                toggle,
                row_h,
                scene.direction,
                palette,
            );
            if interactive {
                row = row
                    .cursor_pointer()
                    .when(danger_hover, |row| row.group(DANGER_ROW_GROUP))
                    .hover(move |style| {
                        if danger_hover {
                            style.bg(err_bg).text_color(err_fg)
                        } else {
                            style.bg(hover_bg)
                        }
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(target.on_click(cx, event));
            }
            row
        };

        let mut root = div()
            .id(("code-more-menu", target.generation))
            .min_w(px(effective_min_w))
            .flex()
            .flex_col()
            .p(px(MENU_PADDING))
            .rounded(px(TOOLBAR_CHROME_RADIUS))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
            .opacity(progress)
            .snapshot(
                ui::snap_id!("overlay.code_more_menu"),
                Some(ui::snap_id!("root.canvas")),
            )
            .snapshot_focused(interactive);
        root.style().direction = Some(scene.direction.into());
        root.style().max_size.width = Some(px(max_w).into());
        root.style().max_size.height = Some(px(max_h).into());
        root.style().overflow.x = Some(Overflow::Hidden);
        root.style().overflow.y = Some(Overflow::Scroll);

        let divider = || div().h(px(1.0)).my(px(4.0)).bg(palette.divider);
        if desktop_edits {
            let wrap_icon = if code_wrap {
                "CancelWrapIcon"
            } else {
                "WrapIcon"
            };
            root = root
                .child(make_row(
                    "wrap",
                    wrap_icon,
                    if code_wrap {
                        Key::EditorCodeToolbarCancelWrap
                    } else {
                        Key::EditorCodeToolbarWrap
                    }
                    .t(scene.locale),
                    Some(code_wrap),
                    CodeMoreActionKind::Wrap,
                    cx,
                ))
                .child(make_row(
                    "line_number",
                    "NumberedListIcon",
                    if code_line_number {
                        Key::EditorCodeToolbarCancelLineNumber
                    } else {
                        Key::EditorCodeToolbarLineNumber
                    }
                    .t(scene.locale),
                    Some(code_line_number),
                    CodeMoreActionKind::LineNumber,
                    cx,
                ))
                .child(divider());
        }

        let generation = target.generation;
        let doc_id = &scene.snapshot.doc_id;
        root = root
            .child(make_row(
                "copy_markdown",
                ui_tokens::icons::EXPORT_TO_MARKDOWN.name,
                Key::EditorCommonCopyAsMarkdown.t(scene.locale),
                None,
                CodeMoreActionKind::CopyMarkdown {
                    generation,
                    doc_id: doc_id.clone(),
                },
                cx,
            ))
            .child(make_row(
                "copy_block_link",
                "LinkIcon",
                Key::EditorCommonCopyLinkToBlock.t(scene.locale),
                None,
                CodeMoreActionKind::CopyLink {
                    generation,
                    doc_id: doc_id.clone(),
                },
                cx,
            ));

        if !scene.page_readonly {
            root = root.child(make_row(
                "duplicate",
                "DuplicateIcon",
                Key::EditorCommonDuplicate.t(scene.locale),
                None,
                CodeMoreActionKind::Duplicate,
                cx,
            ));
        }
        if desktop_edits {
            root = root.child(divider()).child(make_row(
                "delete",
                "DeleteIcon",
                Key::EditorCommonDelete.t(scene.locale),
                None,
                CodeMoreActionKind::Delete,
                cx,
            ));
        }

        if interactive {
            let trigger_for_out = trigger_source.clone();
            let pane_origin = scene.pane_origin;
            root = root.occlude().on_mouse_down_out(cx.listener(
                move |view, event: &MouseDownEvent, window, cx| {
                    let x = event.position.x.into();
                    let y = event.position.y.into();
                    let on_trigger = trigger_for_out.current().is_some_and(|trigger| {
                        OverlayScene::rect_to_window(trigger, pane_origin).contains(x, y)
                    });
                    if !on_trigger {
                        view.dispatch_overlay(OverlayEvent::CloseCodeMoreMenu, window, cx);
                    }
                },
            ));
        }

        let preferred = if touch {
            Placement::AboveStart
        } else {
            Placement::BelowStart
        };
        let popover = measured_popover(root, move |measured_size| {
            let trigger = trigger_source
                .current()
                .filter(|rect| rect_intersects(*rect, vp))?;
            let width = f32::from(measured_size.width);
            let height = f32::from(measured_size.height);
            // Align the menu's right edge with the trigger button's right edge.
            let mut anchor = trigger;
            anchor.x = trigger.right() - width;
            let placed = place_popover(
                anchor,
                (width, height),
                vp,
                preferred,
                POPOVER_GAP,
                POPOVER_EDGE_MARGIN,
            );
            Some(Bounds::new(
                point(px(placed.rect.x), px(placed.rect.y)),
                size(px(placed.rect.w), px(placed.rect.h)),
            ))
        })
        .min_width(px(CODE_MORE_MENU_MIN_WIDTH))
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
        });

        Some(popover.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use ui::{
        AppContext, Application, Bounds, Context, HeadlessPlatform, Overflow, Render, Window,
        WindowBounds, WindowOptions, div, point, prelude::*, px, size,
    };

    use crate::theme::PlaygroundTheme;

    use super::{
        CODE_MORE_MENU_MIN_WIDTH, MENU_PADDING, TOOLBAR_CHROME_RADIUS, build_menu_row_shell,
        effective_min_width, icon, measured_popover,
    };

    struct LocalizedMenuHost {
        pane_w: f32,
        label: &'static str,
    }

    impl Render for LocalizedMenuHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let palette = PlaygroundTheme::Light.palette();
            let max_w = (self.pane_w - 16.0).max(0.0);
            let effective_min_w = effective_min_width(CODE_MORE_MENU_MIN_WIDTH, max_w);
            let mut panel = div()
                .min_w(px(effective_min_w))
                .p(px(MENU_PADDING))
                .rounded(px(TOOLBAR_CHROME_RADIUS))
                .bg(palette.panel)
                .border_1()
                .border_color(palette.border)
                .flex()
                .flex_col()
                .snapshot(ui::snap_id!("overlay.code_more_menu"), None)
                .child(build_menu_row_shell(
                    "line_number",
                    1,
                    icon("NumberedListIcon", 16.0, palette.icon).into_any_element(),
                    self.label,
                    Some(true),
                    30.0,
                    ui::Direction::Ltr,
                    &palette,
                ));
            panel.style().max_size.width = Some(px(max_w).into());
            panel.style().overflow.x = Some(Overflow::Hidden);

            let pane_w = self.pane_w;
            let popover = measured_popover(panel, move |measured| {
                let w = f32::from(measured.width);
                let h = f32::from(measured.height);
                let x = (pane_w - 8.0 - w).max(8.0).round();
                Some(Bounds::new(point(px(x), px(32.0)), size(px(w), px(h))))
            })
            .min_width(px(CODE_MORE_MENU_MIN_WIDTH))
            .max_width(px(max_w));

            div().relative().size_full().child(popover)
        }
    }

    #[test]
    fn code_more_menu_row_fits_english_and_long_german_labels_without_toggle_overflow() {
        for (name, pane_w, label) in [
            ("english_wide", 960.0, "Cancel line number"),
            ("german_wide", 960.0, "Zeilennummerierung abbrechen"),
            ("narrow_below_min_width", 180.0, "Cancel line number"),
            ("narrow_200px", 200.0, "Zeilennummerierung abbrechen"),
        ] {
            let platform = HeadlessPlatform::new(pane_w as u32, 300, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::theme::register_bundled_fonts(cx).expect("register fonts");
            });
            let win = app
                .update(|cx| {
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(pane_w), px(300.0)),
                            ))),
                            ..Default::default()
                        },
                        |_, cx| cx.new(|_| LocalizedMenuHost { pane_w, label }),
                    )
                })
                .expect("open window");
            let hw = platform.windows().into_iter().next().expect("window");
            platform.run_until_parked();
            hw.request_frame();
            platform.run_until_parked();

            let (menu, row, toggle) = app.update(|cx| {
                win.update(cx, |_, w, _| {
                    let snap = w.frame_snapshot();
                    (
                        snap.elements["overlay.code_more_menu"].bounds,
                        snap.elements["overlay.code_more_menu.line_number"].bounds,
                        snap.elements["overlay.code_more_menu.line_number.toggle"].bounds,
                    )
                })
                .expect("snapshot")
            });
            let max_w = pane_w - 16.0;
            assert!(
                menu.width <= max_w + 0.5,
                "{name}: menu width {} exceeded max_w {max_w}",
                menu.width,
            );
            assert!(
                menu.x >= 7.5 && menu.x + menu.width <= pane_w - 7.5,
                "{name}: menu {menu:?} overflowed pane width {pane_w}",
            );
            assert_eq!(row.height, 30.0, "{name}: row must stay single-line 30px");
            assert!(
                toggle.width >= 27.5 && toggle.width <= 28.5,
                "{name}: toggle must keep full 28px width, got {}",
                toggle.width,
            );
            let inner_right = menu.x + menu.width - MENU_PADDING - 1.0;
            assert!(
                toggle.x + toggle.width <= inner_right + 0.5,
                "{name}: toggle right {} overflowed inner menu right {inner_right}",
                toggle.x + toggle.width,
            );
            if pane_w >= 900.0 {
                // Wide viewports must expand to fit the full label + icon + toggle + chrome.
                assert!(
                    menu.width >= CODE_MORE_MENU_MIN_WIDTH,
                    "{name}: wide menu width {} fell below min {}",
                    menu.width,
                    CODE_MORE_MENU_MIN_WIDTH,
                );
                if name == "german_wide" {
                    assert!(
                        menu.width > 240.0,
                        "{name}: German label should expand menu past 240px, got {}",
                        menu.width,
                    );
                }
            }
        }
    }

    struct SwitchDirectionHost {
        direction: ui::Direction,
    }

    impl Render for SwitchDirectionHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let palette = PlaygroundTheme::Light.palette();
            let mut panel = div()
                .w(px(236.0))
                .p(px(MENU_PADDING))
                .rounded(px(TOOLBAR_CHROME_RADIUS))
                .bg(palette.panel)
                .border_1()
                .border_color(palette.border)
                .flex()
                .flex_col()
                .snapshot(ui::snap_id!("overlay.code_more_menu"), None)
                .child(build_menu_row_shell(
                    "wrap",
                    1,
                    icon("WrapIcon", 16.0, palette.icon).into_any_element(),
                    "Wrap",
                    Some(false),
                    30.0,
                    self.direction,
                    &palette,
                ))
                .child(build_menu_row_shell(
                    "line_number",
                    1,
                    icon("NumberedListIcon", 16.0, palette.icon).into_any_element(),
                    "Cancel line number",
                    Some(true),
                    30.0,
                    self.direction,
                    &palette,
                ));
            panel.style().direction = Some(self.direction.into());
            div()
                .size_full()
                .p(px(12.0))
                .bg(palette.background)
                .child(panel)
        }
    }

    #[test]
    fn code_more_menu_toggle_switch_mirrors_knob_in_rtl() {
        for (name, window_dir, scene_dir, expected_off_x, expected_on_x) in [
            (
                "ltr",
                ui::Direction::Ltr,
                ui::Direction::Ltr,
                2.0_f32,
                14.0_f32,
            ),
            (
                "rtl",
                ui::Direction::Rtl,
                ui::Direction::Rtl,
                14.0_f32,
                2.0_f32,
            ),
            (
                "ltr_root_rtl_scene",
                ui::Direction::Ltr,
                ui::Direction::Rtl,
                14.0_f32,
                2.0_f32,
            ),
        ] {
            let platform = HeadlessPlatform::new(260, 104, 2.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::theme::register_bundled_fonts(cx).expect("register fonts");
            });
            let win = app
                .update(|cx| {
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(260.0), px(104.0)),
                            ))),
                            ..Default::default()
                        },
                        |window, cx| {
                            window.set_root_layout_direction(window_dir);
                            cx.new(|_| SwitchDirectionHost {
                                direction: scene_dir,
                            })
                        },
                    )
                })
                .expect("open window");
            let hw = platform.windows().into_iter().next().expect("window");
            platform.run_until_parked();
            hw.request_frame();
            platform.run_until_parked();

            let (off_x, on_x) = app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let scene = window.rendered_scene();
                    let scale = window.scale_factor();
                    let find_knob_x = |id: &str| {
                        let track = snap.elements[id].bounds;
                        let knob = scene
                            .quads
                            .iter()
                            .find(|q| {
                                (q.bounds.size.width.0 / scale - 12.0).abs() <= 0.5
                                    && (q.bounds.size.height.0 / scale - 12.0).abs() <= 0.5
                                    && (q.bounds.origin.y.0 / scale - (track.y + 2.0)).abs() <= 0.5
                            })
                            .unwrap_or_else(|| panic!("{name}: missing knob quad for {id}"));
                        knob.bounds.origin.x.0 / scale - track.x
                    };
                    (
                        find_knob_x("overlay.code_more_menu.wrap.toggle"),
                        find_knob_x("overlay.code_more_menu.line_number.toggle"),
                    )
                })
                .expect("inspect")
            });
            assert!(
                (off_x - expected_off_x).abs() <= 0.5,
                "{name}: expected off knob x={expected_off_x}, got {off_x}",
            );
            assert!(
                (on_x - expected_on_x).abs() <= 0.5,
                "{name}: expected on knob x={expected_on_x}, got {on_x}",
            );
        }
    }
}
