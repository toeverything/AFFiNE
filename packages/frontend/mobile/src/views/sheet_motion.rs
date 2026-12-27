//! Bottom sheet frame, scroll viewport, and drag handle.

use std::{cell::Cell, rc::Rc};

use affine_i18n::Key;
use ui::{
    Context, Direction, FocusHandle, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, canvas, div, prelude::FluentBuilder, px, svg,
};
use ui_i18n::Locale;
use ui_kit::{LogicalStyled, SwipeDialogState};
use ui_tokens::icons;

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    cloud_sheets::REAUTH_BANNER_H, page::PAGE_HEADER_H, row_dir,
};
use crate::{
    contributions::ContributedPresentation,
    state::{MobileAppState, MobileSheet, SheetScrollExtent},
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_fullscreen_overlay(
    view: Option<ui::AnyElement>,
    safe: ui_kit::LogicalEdges<ui::Pixels>,
    accepts_input: bool,
    contrib_focus: &FocusHandle,
    bg: Hsla,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let mut container = div()
        .id("mobile.sheet.fullscreen")
        .snapshot(
            ui::snap_id!("mobile.sheet.fullscreen"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .track_focus(contrib_focus)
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

pub(super) fn render_bottom_dock(
    view: Option<ui::AnyElement>,
    progress: f32,
    accepts_input: bool,
    captures_input: bool,
    contrib_focus: &FocusHandle,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let p = progress.clamp(0.0, 1.0);
    let mut panel = div()
        .id("mobile.sheet.dock_panel")
        .snapshot(
            ui::snap_id!("mobile.sheet.dock_panel"),
            Some(ui::snap_id!("mobile.sheet.dock")),
        )
        .track_focus(contrib_focus)
        .relative()
        .w_full()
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
        .snapshot(
            ui::snap_id!("mobile.sheet.dock"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .relative()
        .w_full()
        .flex_shrink(0.0)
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
    safe_top: f32,
    bottom_inset: f32,
    keyboard_shown: bool,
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

    let has_header = sheet_kind != MobileSheet::DocActions;
    let header_row = if !has_header {
        None
    } else if sheet_kind == MobileSheet::WorkspaceSelector {
        let mut actions = row_dir(dir).flex_shrink(0.0).gap(px(4.0));
        if state.cloud.can_add_self_hosted() {
            let mut add_srv = div()
                .id("mobile.sheet.ws.add_server_btn")
                .snapshot(
                    ui::snap_id!("mobile.sheet.ws.add_server_btn"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
                )
                .relative()
                .w(px(44.0))
                .h(px(44.0))
                .flex()
                .items_center()
                .justify_center()
                .child(a11y_bounds_probe(
                    "mobile.sheet.ws.add_server_btn",
                    a11y_bounds.clone(),
                ))
                .child(
                    svg()
                        .data(icons::SELFHOST.svg.as_bytes())
                        .size(px(24.0))
                        .text_color(palette.icon_primary),
                );
            if accepts_input {
                add_srv = add_srv.on_click(cx.listener(|this, _, window, cx| {
                    let t = this.now_ms(cx);
                    if this
                        .state
                        .open_add_server_sheet(Some("mobile.sheet.ws.add_server_btn"), t)
                    {
                        window.focus(&this.search_focus, cx);
                    }
                    cx.notify();
                }));
            }
            actions = actions.child(add_srv);
        }
        let mut close_btn = div()
            .id("mobile.sheet.done_btn")
            .snapshot(
                ui::snap_id!("mobile.sheet.done_btn"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .w(px(44.0))
            .h(px(44.0))
            .flex()
            .items_center()
            .justify_center()
            .child(a11y_bounds_probe(
                "mobile.sheet.done_btn",
                a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(icons::CLOSE.svg.as_bytes())
                    .size(px(24.0))
                    .text_color(palette.icon_primary),
            );
        if accepts_input {
            close_btn = close_btn.on_click(cx.listener(|this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.close_sheet(t);
                cx.notify();
            }));
        }
        actions = actions.child(close_btn);
        Some(
            row_dir(dir)
                .relative()
                .w_full()
                .h(px(44.0))
                .justify_between()
                .gap(px(4.0))
                .pb(px(4.0))
                .border_b(px(1.0))
                .border_color(palette.border)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(17.0))
                        .font_weight(ui::FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .child(title),
                )
                .child(actions)
                .into_any_element(),
        )
    } else {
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
                .snapshot(
                    ui::snap_id!("mobile.sheet.done_btn"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
                )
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
        Some(header_row.into_any_element())
    };

    let sheet_scroll_y = state.sheet_scroll_y;
    // The field and the submit button of a sign-in step end its content, so while the keyboard
    // shows, a new layout of the panel scrolls to the end to keep both above the keyboard.
    let keep_end =
        keyboard_shown && matches!(sheet_kind, MobileSheet::SignIn | MobileSheet::AddServer);
    // The field of `Doc Info` sits in its scrolled list, so a new layout while the keyboard
    // shows scrolls only as far as it must to keep the row of the field in view.
    let keep_field =
        (keyboard_shown && sheet_kind == MobileSheet::DocInfo && state.doc_property_field_shown())
            .then(|| state.page_session.property_field_span.get())
            .flatten();
    let reveal_definition = state.page_session.doc_info.as_ref().filter(|info| {
        accepts_input && sheet_kind == MobileSheet::DocInfo && info.reveal_definition
    });
    let definition_span = reveal_definition.and_then(|info| info.definition_span.get());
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
                    let new_layout = state.sheet_extent != extent;
                    let offset = match definition_span.or(keep_field.filter(|_| new_layout)) {
                        _ if keep_end && new_layout => extent.max_scroll(),
                        Some((top, bottom)) => state
                            .sheet_scroll_y
                            .max(bottom - extent.viewport)
                            .min(top)
                            .clamp(0.0, extent.max_scroll()),
                        _ => state.sheet_scroll_y.clamp(0.0, extent.max_scroll()),
                    };
                    let viewport_changed = matches!(
                        sheet_kind,
                        MobileSheet::Toc
                            | MobileSheet::DocInfo
                            | MobileSheet::JournalActivity
                            | MobileSheet::LanguagePicker
                    ) && state.sheet_extent.viewport != extent.viewport;
                    let changed = offset != state.sheet_scroll_y || viewport_changed;
                    state.sheet_extent = extent;
                    state.sheet_scroll_y = offset;
                    if definition_span.is_some()
                        && let Some(info) = state.page_session.doc_info.as_mut()
                    {
                        info.reveal_definition = false;
                    }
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
        .snapshot(
            ui::snap_id!("mobile.sheet.scroll_viewport"),
            Some(ui::snap_id!("mobile.sheet.panel")),
        )
        .relative()
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .when_some(
            sheet_scroll_max_height(sheet_kind, viewport_h),
            |el, max_h| el.max_h(px(max_h)),
        )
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
    let sheet_claim = sheet_handle.clone();
    let measure_handle = canvas(
        move |area, window, app| {
            let _ = sheet_handle.update(app, |shell, _| {
                if accepts_input && shell.state.active_sheet == sheet_kind {
                    shell.sheet_gesture.handle = Some((sheet_kind, area));
                }
            });
            window.insert_hitbox(area, ui::HitboxBehavior::Normal).id
        },
        move |_, box_id, window, _| {
            super::touch_strokes::claim_touch_stroke_on_hitbox(
                box_id,
                sheet_claim.clone(),
                |state| {
                    state.active_sheet != MobileSheet::None
                        && !(state.active_sheet == MobileSheet::Contributed
                            && state.contrib_sheet_presentation
                                != ContributedPresentation::BottomSheet)
                },
                |shell, stroke| shell.sheet_gesture.strokes.claim(stroke),
                window,
            );
        },
    )
    .absolute()
    .top(px(0.0))
    .w_full()
    .h(px(match (has_header, compact) {
        (true, true) => 61.0,
        (true, false) => 65.0,
        (false, true) => 20.0,
        (false, false) => 24.0,
    }));

    let padding_bottom = if compact { 12.0 } else { 16.0 } + bottom_inset;
    let mut panel = div()
        .id("mobile.sheet.panel")
        .snapshot(
            ui::snap_id!("mobile.sheet.panel"),
            Some(ui::snap_id!("mobile.sheet.backdrop")),
        )
        .relative()
        .w_full()
        .max_h(px(sheet_panel_max_height(
            sheet_kind,
            viewport_h,
            safe_top,
            page_banner_h(state),
        )))
        .pt(px(6.0))
        .pb(px(padding_bottom))
        .px(px(sheet_content_padding(viewport_h)))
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
                .snapshot(
                    ui::snap_id!("mobile.sheet.grabber"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
                )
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
        .children(header_row)
        .child(scroll_content);
    panel.style().corner_radii.top_left = Some(px(38.0).into());
    panel.style().corner_radii.top_right = Some(px(38.0).into());
    if accepts_input {
        panel = panel.on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()));
    }

    let mut backdrop = div()
        .id("mobile.sheet.backdrop")
        .snapshot(
            ui::snap_id!("mobile.sheet.backdrop"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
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

pub(super) fn sheet_content_padding(viewport_h: f32) -> f32 {
    if viewport_h < 460.0 { 12.0 } else { 16.0 }
}

/// Height of the banner above the shell body that pushes the page header down: the banner that
/// asks for a new sign-in, else `0`.
pub(super) fn page_banner_h(state: &MobileAppState) -> f32 {
    if state.cloud.first_reauth_account().is_some() {
        REAUTH_BANNER_H
    } else {
        0.0
    }
}

/// Tallest panel of `sheet_kind` in a viewport `viewport_h` tall whose top safe area is
/// `safe_top` tall. No panel enters the top safe area, and the sheets that `DocActions` opens over
/// a page stop below its header row, which sits `banner_h` below the safe area.
pub(super) fn sheet_panel_max_height(
    sheet_kind: MobileSheet,
    viewport_h: f32,
    safe_top: f32,
    banner_h: f32,
) -> f32 {
    let top_gap = match sheet_kind {
        MobileSheet::Toc | MobileSheet::DocInfo => banner_h + PAGE_HEADER_H,
        _ => 24.0,
    };
    (viewport_h - safe_top - top_gap).max(180.0)
}

/// Tallest scroll viewport of `sheet_kind`: `0.27.5` caps the outline panel and language menu at
/// `60vh`/`60dvh` and the page info submenu at `80dvh`.
fn sheet_scroll_max_height(sheet_kind: MobileSheet, viewport_h: f32) -> Option<f32> {
    match sheet_kind {
        MobileSheet::Toc | MobileSheet::LanguagePicker => Some(viewport_h * 0.6),
        MobileSheet::DocInfo => Some(viewport_h * 0.8),
        _ => None,
    }
}

/// Height of the scroll viewport of a full `sheet_kind` panel, before the frame measures it: the
/// tallest panel without its grabber, header, paddings, and top border, at most the scroll cap.
pub(super) fn sheet_scroll_viewport_estimate(
    sheet_kind: MobileSheet,
    viewport_h: f32,
    safe_top: f32,
    banner_h: f32,
) -> f32 {
    let chrome = if viewport_h < 460.0 { 84.0 } else { 96.0 };
    let viewport = sheet_panel_max_height(sheet_kind, viewport_h, safe_top, banner_h) - chrome;
    sheet_scroll_max_height(sheet_kind, viewport_h).map_or(viewport, |cap| viewport.min(cap))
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
    pub(super) strokes: super::touch_strokes::TouchStrokeClaims,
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
            self.strokes.clear();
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
        let gestures = self.strokes.take_claimed(window);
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

#[cfg(test)]
mod tests {
    use affine_client::{DirectKind, Origin};
    use ui::{Application, Edges, HeadlessPlatform, WindowInsets, WindowOptions, prelude::*, px};
    use ui_tokens::ThemeMode;

    use crate::{Locale, MobileSheet, MobileShellView, seed_showcase_state};

    #[test]
    fn sheet_panels_clear_the_safe_area_and_page_sheets_clear_the_header_and_reauth_banner() {
        const SAFE_TOP: f32 = 47.0;
        for (sheet, width, height, reauth) in [
            (MobileSheet::Toc, 390, 844, false),
            (MobileSheet::DocInfo, 390, 844, false),
            (MobileSheet::DocInfo, 375, 667, false),
            (MobileSheet::DocInfo, 320, 568, false),
            (MobileSheet::Toc, 320, 568, false),
            (MobileSheet::DocActions, 320, 568, false),
            (MobileSheet::DocInfo, 390, 844, true),
            (MobileSheet::DocInfo, 320, 568, true),
            (MobileSheet::Toc, 320, 568, true),
            (MobileSheet::DocActions, 320, 568, true),
        ] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            if reauth {
                let origin =
                    affine_store::CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap();
                let scope = affine_store::AccountScope {
                    origin,
                    user_id: "alice".to_string(),
                };
                state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
                state.mark_account_reauth_required(&scope);
            }
            state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
            state.open_sheet(sheet, 0.0);
            state.settle_animations(1_000.0);
            let platform = HeadlessPlatform::new(width, height, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|cx| {
                crate::register_mobile_fonts(cx).unwrap();
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(state, cx);
                        shell.set_insets_override(Some(WindowInsets {
                            safe_area: Edges {
                                top: px(SAFE_TOP),
                                bottom: px(34.0),
                                ..Edges::default()
                            },
                            ..WindowInsets::default()
                        }));
                        shell
                    })
                })
                .unwrap()
            });
            for _ in 0..3 {
                platform.windows()[0].request_frame();
                platform.run_until_parked();
            }
            let (panel, header, banner, measured, estimate) = app.update(|cx| {
                shell
                    .update(cx, |shell, window, _| {
                        let elements = &window.frame_snapshot().elements;
                        let estimate = super::sheet_scroll_viewport_estimate(
                            sheet,
                            height as f32,
                            shell.state.sheet_safe_top,
                            super::page_banner_h(&shell.state),
                        );
                        (
                            elements["mobile.sheet.panel"].bounds,
                            elements["mobile.page.header"].bounds,
                            elements.get("mobile.banner.reauth").map(|e| e.bounds),
                            shell.state.sheet_extent.viewport,
                            estimate,
                        )
                    })
                    .unwrap()
            });
            let case = format!("{sheet:?} at {width}x{height}, reauth banner {reauth}");
            assert_eq!(banner.is_some(), reauth, "{case}");
            if let Some(banner) = banner {
                assert_eq!(banner.height, super::REAUTH_BANNER_H, "{case}");
                assert_eq!(header.y, banner.y + banner.height, "{case}");
            } else {
                assert_eq!(header.y, SAFE_TOP, "{case}");
            }
            assert!(panel.y >= SAFE_TOP, "{case}: panel top {}", panel.y);
            assert!(
                (panel.y + panel.height - height as f32).abs() < 0.5,
                "{case}: panel bottom {}",
                panel.y + panel.height
            );
            if sheet != MobileSheet::DocActions {
                assert!(
                    panel.y >= header.y + header.height - 0.5,
                    "{case}: panel top {} overlaps the header ending at {}",
                    panel.y,
                    header.y + header.height
                );
            }
            if sheet == MobileSheet::DocInfo && height == 568 {
                // The long Doc Info content fills the tallest panel, so its top is the header
                // bottom and the first-frame scroll estimate is the measured viewport.
                assert!(
                    (panel.y - (header.y + header.height)).abs() < 0.5,
                    "{case}: panel top {} is not the header bottom {}",
                    panel.y,
                    header.y + header.height
                );
                assert!(
                    (estimate - measured).abs() < 0.5,
                    "{case}: estimate {estimate} != measured {measured}"
                );
            }
        }
    }

    #[test]
    fn sheet_handle_drag_claims_only_handle_and_cancels_on_multitouch() {
        use ui::{PlatformInput, TouchEvent, TouchId, TouchPhase, point};

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        state.open_sheet(MobileSheet::DocInfo, 0.0);
        state.settle_animations(1_000.0);
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            crate::register_mobile_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| MobileShellView::new(state, cx))
            })
            .unwrap()
        });
        let win = platform.windows()[0].clone();
        win.request_frame();
        platform.run_until_parked();

        let (handle_x, handle_y, content_y) = app.update(|cx| {
            shell
                .read_with(cx, |view, _| {
                    let (_, rect) = view.sheet_gesture.handle.expect("sheet handle bounds");
                    (
                        f32::from(rect.origin.x + rect.size.width * 0.5),
                        f32::from(rect.origin.y + rect.size.height * 0.5),
                        f32::from(rect.origin.y + rect.size.height) + 120.0,
                    )
                })
                .unwrap()
        });

        let send = |id: u64, phase: TouchPhase, x: f32, y: f32| {
            win.dispatch_input(PlatformInput::Touch(TouchEvent {
                id: TouchId(id),
                phase,
                position: point(px(x), px(y)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
            platform.run_until_parked();
        };

        // 1. Touch gesture in sheet content area (below handle) is NOT swallowed.
        send(1, TouchPhase::Started, handle_x, content_y);
        send(1, TouchPhase::Moved, handle_x, content_y + 80.0);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.sheet_gesture.update(&mut view.state, window, 1_100.0);
                    assert!(view.sheet_gesture.drag.is_none());
                    assert!(
                        !window.take_touch_gestures().is_empty(),
                        "non-handle sheet content gesture must not be swallowed"
                    );
                })
                .unwrap();
        });
        send(1, TouchPhase::Ended, handle_x, content_y + 80.0);
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    window.take_touch_gestures();
                })
                .unwrap();
        });

        // 2. Touch drag starting on the handle enters Dragging and consumes the stroke.
        send(2, TouchPhase::Started, handle_x, handle_y);
        send(2, TouchPhase::Moved, handle_x, handle_y + 60.0);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.sheet_gesture.update(&mut view.state, window, 1_200.0);
                    assert!(view.sheet_gesture.drag.is_some());
                    assert!(window.take_touch_gestures().is_empty());
                })
                .unwrap();
        });

        // 3. A second contact cancels the active drag and reopens the sheet.
        send(3, TouchPhase::Started, handle_x + 40.0, content_y);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.sheet_gesture.update(&mut view.state, window, 1_250.0);
                    assert!(
                        view.sheet_gesture.drag.is_none(),
                        "second finger must cancel active sheet handle drag"
                    );
                    assert_eq!(view.state.active_sheet, MobileSheet::DocInfo);
                })
                .unwrap();
        });
        send(2, TouchPhase::Ended, handle_x, handle_y + 60.0);
        send(3, TouchPhase::Ended, handle_x + 40.0, content_y);
    }
}
