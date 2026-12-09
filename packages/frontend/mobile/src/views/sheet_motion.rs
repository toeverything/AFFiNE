//! Bottom sheet frame, scroll viewport, and drag handle.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use ui::{
    Context, Direction, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, canvas, div, px,
};
use ui_i18n::Locale;
use ui_kit::{LogicalStyled, SwipeDialogState};

use super::{A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe};
use crate::{
    contributions::ContributedPresentation,
    state::{MobileAppState, MobileSheet, SheetScrollExtent},
};

pub(super) fn render_fullscreen_overlay(
    view: Option<ui::AnyView>,
    safe: ui_kit::LogicalEdges<ui::Pixels>,
    accepts_input: bool,
    bg: Hsla,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let mut container = div()
        .id("mobile.sheet.fullscreen")
        .snapshot("mobile.sheet.fullscreen", Some("mobile.shell.root"))
        .absolute()
        .inset_0()
        .pt(safe.top)
        .pb(safe.bottom)
        .ps(safe.inline_start, dir)
        .pe(safe.inline_end, dir)
        .bg(bg)
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(a11y_bounds_probe("app.sheet.dialog", a11y_bounds.clone()));
    if let Some(view) = view {
        container = container.child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(view),
        );
    }
    if accepts_input {
        container = container
            .occlude()
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()));
    }
    container.into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_bottom_dock(
    view: Option<ui::AnyView>,
    safe: ui_kit::LogicalEdges<ui::Pixels>,
    progress: f32,
    accepts_input: bool,
    captures_input: bool,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let p = progress.clamp(0.0, 1.0);
    let mut panel = div()
        .id("mobile.sheet.dock_panel")
        .snapshot("mobile.sheet.dock_panel", Some("mobile.sheet.dock"))
        .relative()
        .w_full()
        .pb(safe.bottom)
        .ps(safe.inline_start, dir)
        .pe(safe.inline_end, dir)
        .flex()
        .flex_col()
        .child(a11y_bounds_probe("app.sheet.dialog", a11y_bounds.clone()));
    if let Some(view) = view {
        panel = panel.child(view);
    }
    if accepts_input {
        panel = panel
            .occlude()
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()));
    }
    let body = if captures_input {
        TranslatedPanel {
            body: panel.into_any_element(),
            progress: p,
        }
        .into_any_element()
    } else {
        panel.into_any_element()
    };
    div()
        .id("mobile.sheet.dock")
        .snapshot("mobile.sheet.dock", Some("mobile.shell.root"))
        .absolute()
        .bottom(px(0.0))
        .inset_s(px(0.0), dir)
        .inset_e(px(0.0), dir)
        .flex()
        .flex_col()
        .child(body)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_sheet_frame(
    state: &mut MobileAppState,
    sheet_kind: MobileSheet,
    title_override: Option<&'static str>,
    viewport_h: f32,
    bottom_inset: f32,
    progress: f32,
    accepts_input: bool,
    palette: MobilePalette,
    panel_bg: Hsla,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    content: ui::Div,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let p = progress.clamp(0.0, 1.0);
    let compact = viewport_h < 460.0;
    let title = title_override.unwrap_or_else(|| sheet_kind.title(locale));
    let scrim_bg = Hsla {
        a: palette.scrim.a * p,
        ..palette.scrim
    };

    let mut header_row = div()
        .relative()
        .w_full()
        .h(px(44.0))
        .flex()
        .items_center()
        .justify_center()
        .px(px(60.0))
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(16.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(title),
        );

    if !matches!(
        sheet_kind,
        MobileSheet::ConfirmDeleteDoc | MobileSheet::ConfirmTrashDoc | MobileSheet::AddServer
    ) {
        let done_label = if matches!(
            sheet_kind,
            MobileSheet::ConfirmSignOut | MobileSheet::Export
        ) {
            Key::MobileShellCancelLabel.t(locale)
        } else {
            Key::MobileShellCloseLabel.t(locale)
        };
        let mut done_btn = div()
            .id("mobile.sheet.done_btn")
            .snapshot("mobile.sheet.done_btn", Some("mobile.sheet.panel"))
            .absolute()
            .top(px(0.0))
            .inset_e(px(0.0), dir)
            .h(px(44.0))
            .min_w(px(44.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.0))
            .text_color(palette.accent)
            .child(a11y_bounds_probe(
                "mobile.sheet.done_btn",
                a11y_bounds.clone(),
            ))
            .child(done_label);
        if accepts_input {
            done_btn = done_btn.on_click(cx.listener(|this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.close_sheet(t);
                cx.notify();
            }));
        }
        header_row = header_row.child(done_btn);
    }

    let sheet_scroll_y = state.sheet_scroll_y;
    // Keep the last close frame so the editor can release the outline after the fade.
    let finishing_toc = sheet_kind == MobileSheet::Toc && !accepts_input && progress <= 1e-4;
    let shell = cx.entity().downgrade();
    let content_height = Rc::new(Cell::new(0.0));
    let measure_content = content_height.clone();
    let content_probe = canvas(
        move |bounds, _, _| measure_content.set(bounds.size.height.into()),
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();
    // The viewport probe runs after the content probe. Both heights come from this frame.
    let viewport_probe = canvas(
        move |bounds, window, cx| {
            let extent = SheetScrollExtent {
                viewport: bounds.size.height.into(),
                content: content_height.get(),
            };
            let redraw = shell
                .update(cx, |this, _| {
                    let state = &mut this.state;
                    let offset = state.sheet_scroll_y.clamp(0.0, extent.max_scroll());
                    let viewport_changed = matches!(
                        sheet_kind,
                        MobileSheet::Toc | MobileSheet::DocInfo | MobileSheet::JournalActivity
                    ) && state.sheet_extent.viewport != extent.viewport;
                    let changed = offset != state.sheet_scroll_y || viewport_changed;
                    state.sheet_extent = extent;
                    state.sheet_scroll_y = offset;
                    changed
                })
                .unwrap_or(false);
            if redraw || finishing_toc {
                window.request_animation_frame();
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();
    let scroll_content = div()
        .id("mobile.sheet.scroll_viewport")
        .snapshot("mobile.sheet.scroll_viewport", Some("mobile.sheet.panel"))
        .relative()
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
            let dy: f32 = event.delta.pixel_delta(px(24.0)).y.into();
            if dy.abs() > 0.01 {
                let max_scroll = this.state.sheet_extent.max_scroll();
                this.state.sheet_scroll_y = (this.state.sheet_scroll_y - dy).clamp(0.0, max_scroll);
                cx.notify();
            }
        }))
        .child(
            div()
                .relative()
                .w_full()
                .top(px(-sheet_scroll_y))
                .child(content)
                .child(content_probe),
        )
        .child(viewport_probe);

    let sheet_size = cx.entity().downgrade();
    let measure_panel = canvas(
        move |area, _, app| {
            let _ = sheet_size.update(app, |shell, _| {
                if accepts_input && shell.state.active_sheet == sheet_kind {
                    shell.sheet_gesture.panel_height = area.size.height.into();
                }
            });
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0();
    let sheet_handle = cx.entity().downgrade();
    let measure_handle = canvas(
        move |area, _, app| {
            let _ = sheet_handle.update(app, |shell, _| {
                if accepts_input && shell.state.active_sheet == sheet_kind {
                    shell.sheet_gesture.handle = Some((sheet_kind, area));
                }
            });
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top(px(0.0))
    .w_full()
    .h(px(if compact { 61.0 } else { 65.0 }));

    let padding_bottom = if compact { 12.0 } else { 16.0 } + bottom_inset;
    let mut panel = div()
        .id("mobile.sheet.panel")
        .snapshot("mobile.sheet.panel", Some("mobile.sheet.backdrop"))
        .relative()
        .w_full()
        .max_h(px((viewport_h - 24.0).max(180.0)))
        .pt(px(6.0))
        .pb(px(padding_bottom))
        .px(px(if compact { 12.0 } else { 16.0 }))
        .bg(panel_bg)
        .border_t(px(1.0))
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(if compact { 8.0 } else { 12.0 }))
        .overflow_hidden()
        .child(a11y_bounds_probe("app.sheet.dialog", a11y_bounds.clone()))
        .child(
            div()
                .id("mobile.sheet.grabber")
                .snapshot("mobile.sheet.grabber", Some("mobile.sheet.panel"))
                .relative()
                .w_full()
                .h(px(5.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(36.0))
                        .h(px(5.0))
                        .rounded(px(2.5))
                        .bg(palette.mobile_border),
                ),
        )
        .child(measure_panel)
        .child(measure_handle)
        .child(header_row)
        .child(scroll_content);
    panel.style().corner_radii.top_left = Some(px(38.0).into());
    panel.style().corner_radii.top_right = Some(px(38.0).into());
    if accepts_input {
        panel = panel.on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()));
    }

    let mut backdrop = div()
        .id("mobile.sheet.backdrop")
        .snapshot("mobile.sheet.backdrop", Some("mobile.shell.root"))
        .absolute()
        .inset_0()
        .bg(scrim_bg)
        .flex()
        .flex_col()
        .justify_end()
        .child(TranslatedPanel {
            body: panel.into_any_element(),
            progress: p,
        });
    if accepts_input {
        backdrop = backdrop.occlude().on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.close_sheet(t);
            cx.notify();
        }));
    }
    backdrop.into_any_element()
}

/// Apply the panel's vertical offset after layout so its height and scroll extent stay fixed.
struct TranslatedPanel {
    body: ui::AnyElement,
    progress: f32,
}

impl ui::Element for TranslatedPanel {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        window: &mut ui::Window,
        app: &mut ui::App,
    ) -> (ui::LayoutId, ()) {
        (self.body.request_layout(window, app), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        bounds: ui::Bounds<ui::Pixels>,
        _: &mut (),
        window: &mut ui::Window,
        app: &mut ui::App,
    ) {
        let offset = ui::point(px(0.0), bounds.size.height * (1.0 - self.progress));
        window.with_element_offset(offset, |window| {
            self.body.prepaint(window, app);
        });
    }

    fn paint(
        &mut self,
        _: Option<&ui::GlobalElementId>,
        _: Option<&ui::InspectorElementId>,
        _: ui::Bounds<ui::Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut ui::Window,
        app: &mut ui::App,
    ) {
        self.body.paint(window, app);
    }
}

#[derive(Default)]
pub(super) struct SheetGesture {
    panel_height: f64,
    handle: Option<(MobileSheet, ui::Bounds<ui::Pixels>)>,
    drag: Option<SheetDrag>,
}

struct SheetDrag {
    kind: MobileSheet,
    y: f64,
    progress: f64,
    height: f64,
}

impl SheetGesture {
    pub(super) fn update(&mut self, state: &mut MobileAppState, window: &mut ui::Window, now: f64) {
        use ui::TouchGesture::{PanEnd, PanStart, PanUpdate, PinchEnd, PinchStart};

        let active = state.active_sheet;
        if active == MobileSheet::None
            || (active == MobileSheet::Contributed
                && state.contrib_sheet_presentation != ContributedPresentation::BottomSheet)
        {
            self.drag = None;
            self.handle = None;
            self.panel_height = 0.0;
            return;
        }
        if self.drag.as_ref().is_some_and(|drag| drag.kind != active)
            || !matches!(
                state.sheet_motion.state(),
                SwipeDialogState::Dragging { .. }
            )
        {
            self.drag = None;
        }
        let gestures = window.take_touch_gestures();
        if window.active_touch_count() > 1
            || gestures
                .iter()
                .any(|gesture| matches!(gesture, PinchStart { .. } | PinchEnd { .. }))
        {
            if self.drag.take().is_some() {
                state.sheet_motion.open(now);
            }
            return;
        }
        for gesture in gestures {
            match gesture {
                PanStart { origin, axis }
                    if axis != Some(ui::ScrollAxis::Horizontal)
                        && self.handle.is_some_and(|(kind, rect)| {
                            kind == active && rect.contains(&origin)
                        })
                        && self.panel_height.is_finite()
                        && self.panel_height > 0.0 =>
                {
                    state.sheet_motion.begin_drag(now);
                    self.drag = Some(SheetDrag {
                        kind: active,
                        y: f64::from(origin.y),
                        progress: state.sheet_motion.progress_at(now),
                        height: self.panel_height,
                    });
                }
                PanUpdate { position, .. } => {
                    if let Some(drag) = &self.drag {
                        state.sheet_motion.drag_to(
                            drag.progress - (f64::from(position.y) - drag.y) / drag.height,
                        );
                    }
                }
                PanEnd {
                    position,
                    velocity,
                    cancelled,
                    ..
                } => {
                    if let Some(drag) = self.drag.take() {
                        let progress =
                            drag.progress - (f64::from(position.y) - drag.y) / drag.height;
                        state.sheet_motion.drag_to(progress);
                        if cancelled {
                            state.sheet_motion.open(now);
                        } else {
                            let speed = -f64::from(velocity.y) / drag.height;
                            state.sheet_motion.end_drag(speed, now);
                        }
                        if !cancelled && !state.sheet_motion.snapshot_at(now).accepts_input {
                            state.close_sheet(now);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}
