//! The scroll viewport, focus stops, and keyboard handling of the Display menu and its
//! submenus.

use std::{cell::Cell, ops::Range, rc::Rc};

use affine_store::workspace_db::DocCustomPropertyInfoRow;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, Bounds, Div, Entity, FocusHandle, InteractiveElement, ParentElement, Pixels, Stateful,
    Styled, Window, canvas, div, px,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    Controls, DisplayMenuState, DisplaySubmenu, SUBMENU_ROOT, StopSlot, render_grouping_list,
    render_ordering_list, render_quick_actions_list, supported_custom_property_defs,
};
use crate::{
    DesktopPalette,
    doc_store::{DisplayPreference, ExplorerRouteScope},
    widgets::menu_item::{
        MENU_GAP, MENU_MIN_WIDTH, MENU_PADDING, MENU_ROW_HEIGHT, MENU_SEPARATOR_HEIGHT,
        menu_surface_base,
    },
};

#[derive(Default)]
pub(super) struct MenuScrollState {
    offset: f32,
    max: Rc<Cell<f32>>,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    focused: Rc<Cell<Option<FocusHandle>>>,
    stops: Vec<StopSlot>,
    pub(super) focus_first: bool,
}

impl MenuScrollState {
    pub(super) fn reset(&mut self, focus_first: bool) {
        self.offset = 0.0;
        self.focused.set(None);
        self.focus_first = focus_first;
    }

    fn ensure_stops(&mut self, visible: Range<usize>, app: &mut App) -> Vec<StopSlot> {
        while self.stops.len() < visible.end {
            self.stops
                .push((app.focus_handle(), Rc::new(Cell::new(None))));
        }
        self.stops[visible].to_vec()
    }
}

pub(super) fn prepare_menu_stops(
    menu_entity: &Entity<DisplayMenuState>,
    select: fn(&mut DisplayMenuState) -> &mut MenuScrollState,
    read_select: fn(&DisplayMenuState) -> &MenuScrollState,
    visible: Range<usize>,
    window: &mut Window,
    app: &mut App,
) -> (Vec<StopSlot>, f32, Rc<Cell<f32>>, Rc<Cell<Bounds<Pixels>>>) {
    let (stops, offset, focus_first) = menu_entity.update(app, |m, cx| {
        let s = select(m);
        let focus_first = s.focus_first
            || s.stops
                .iter()
                .take(visible.start)
                .any(|(handle, _)| handle.is_focused(window));
        s.focus_first = false;
        let stops = s.ensure_stops(visible, cx);
        (stops, s.offset, focus_first)
    });
    if focus_first && let Some((first, _)) = stops.first() {
        window.focus(first, app);
    }
    let (max_cell, vp_cell, focused_cell) = {
        let s = read_select(menu_entity.read(app));
        (
            Rc::clone(&s.max),
            Rc::clone(&s.viewport),
            Rc::clone(&s.focused),
        )
    };
    let focused_stop = stops.iter().find(|(handle, _)| handle.is_focused(window));
    let prev_focus = focused_cell.replace(focused_stop.map(|(h, _)| h.clone()));
    if let Some((handle, bounds_cell)) = focused_stop
        && prev_focus.as_ref() != Some(handle)
        && let Some(item_bounds) = bounds_cell.get()
    {
        let vp = vp_cell.get();
        if vp.size.height > px(0.0) {
            let delta = if item_bounds.bottom() > vp.bottom() {
                f32::from(item_bounds.bottom() - vp.bottom()) + 4.0
            } else if item_bounds.top() < vp.top() {
                f32::from(item_bounds.top() - vp.top()) - 4.0
            } else {
                0.0
            };
            if delta != 0.0 {
                let axis = ScrollAxis::new(offset + delta, max_cell.get());
                menu_entity.update(app, |m, cx| {
                    select(m).offset = axis.offset;
                    cx.notify();
                });
            }
        }
    }
    (stops, offset, max_cell, vp_cell)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_menu_panel(
    (panel_id, snapshot): (&'static str, ui::SnapshotId),
    scroll_id: &'static str,
    width: f32,
    content: Div,
    (scroll_offset, scroll_max_cell, viewport_cell): (f32, Rc<Cell<f32>>, Rc<Cell<Bounds<Pixels>>>),
    handles: Vec<FocusHandle>,
    (palette, theme): (DesktopPalette, ThemeMode),
    menu_entity: &Entity<DisplayMenuState>,
    select: fn(&mut DisplayMenuState) -> &mut MenuScrollState,
    controls: &Controls,
    left_focus: impl Fn(DisplaySubmenu) -> FocusHandle + 'static,
) -> Stateful<Div> {
    let m_scroll = menu_entity.clone();
    let m_wheel = menu_entity.clone();
    let wheel_max = scroll_max_cell.clone();
    let scroll_viewport = div()
        .id(scroll_id)
        .min_h(px(0.0))
        .flex_shrink(1.0)
        .flex()
        .flex_col()
        .w_full()
        .overflow_hidden()
        .snapshot_scroll_range(
            ui::point(px(0.0), px(scroll_offset)),
            ui::point(px(0.0), px(scroll_max_cell.get())),
        )
        .on_scroll(move |event, _, app| {
            let (_, dy) = wheel_delta(event, 0.0);
            m_wheel.update(app, |m, cx| {
                let s = select(m);
                let mut axis = ScrollAxis::new(s.offset, wheel_max.get());
                if axis.apply(dy) {
                    s.offset = axis.offset;
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        })
        .child(
            div()
                .relative()
                .top(px(-scroll_offset))
                .flex_shrink(0.0)
                .w_full()
                .child(content)
                .child(
                    canvas(
                        move |bounds, window, app| {
                            let vp = window.content_mask().bounds;
                            viewport_cell.set(vp);
                            let limit = f32::from(bounds.size.height - vp.size.height).max(0.0);
                            let moved = (scroll_max_cell.replace(limit) - limit).abs() > 0.5;
                            if scroll_offset > limit || moved {
                                let m = m_scroll.clone();
                                window.defer(app, move |_, app| {
                                    m.update(app, |state, cx| {
                                        let s = select(state);
                                        if s.offset > limit {
                                            s.offset = limit;
                                        }
                                        cx.notify();
                                    });
                                });
                            }
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                ),
        );

    let m_keys = menu_entity.clone();
    let state_close = controls.state.clone();
    let return_focus = controls.focus.clone();
    menu_surface_base(panel_id, theme)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench")))
        .w(px(width))
        .text_size(px(14.0))
        .line_height(px(22.0))
        .text_color(palette.text_primary)
        .on_key_down(move |event, window, app| {
            let key = event.keystroke.key.as_str();
            if key == "escape" {
                m_keys.update(app, |m, _| {
                    m.active_submenu = None;
                    m.set_focus_submenu_first(false);
                });
                state_close.update(app, |s, cx| {
                    s.popup = None;
                    cx.notify();
                });
                window.focus(&return_focus, app);
                window.prevent_default();
                app.stop_propagation();
                return;
            }
            if key == "left"
                && let Some(open_kind) = m_keys.read(app).active_submenu
            {
                m_keys.update(app, |m, cx| {
                    m.active_submenu = None;
                    m.set_focus_submenu_first(false);
                    cx.notify();
                });
                let focus_target = left_focus(open_kind);
                window.focus(&focus_target, app);
                window.prevent_default();
                app.stop_propagation();
                return;
            }
            let dir = match key {
                "down" => Some(1_isize),
                "up" => Some(-1_isize),
                "tab" if event.keystroke.modifiers.shift => Some(-1_isize),
                "tab" => Some(1_isize),
                _ => None,
            };
            if let Some(dir) = dir
                && !handles.is_empty()
            {
                let cur = handles.iter().position(|h| h.is_focused(window));
                let next_idx = match cur {
                    Some(i) => (i as isize + dir).rem_euclid(handles.len() as isize) as usize,
                    None if dir > 0 => 0,
                    None => handles.len() - 1,
                };
                window.focus(&handles[next_idx], app);
                m_keys.update(app, |_, cx| cx.notify());
                window.prevent_default();
                app.stop_propagation();
            }
        })
        .child(scroll_viewport)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_submenu_panel(
    kind: DisplaySubmenu,
    prefs: &DisplayPreference,
    custom_defs: &[DocCustomPropertyInfoRow],
    scope: ExplorerRouteScope,
    controls: &Controls,
    (palette, theme, writable, can_split): (DesktopPalette, ThemeMode, bool, bool),
    locale: Locale,
    menu_entity: &Entity<DisplayMenuState>,
    parent_trigger_focus: FocusHandle,
    window: &mut Window,
    app: &mut App,
) -> Stateful<Div> {
    let vp_w: f32 = window.viewport_size().width.into();
    let submenu_w = (vp_w - 16.0).clamp(MENU_MIN_WIDTH, 220.0);
    let custom_count = supported_custom_property_defs(custom_defs).len();
    let stop_count = match kind {
        DisplaySubmenu::Grouping => 12 + custom_count,
        DisplaySubmenu::Ordering => 11 + custom_count,
        DisplaySubmenu::QuickActions => 2 + usize::from(can_split) + 2 * usize::from(writable),
    };
    let vp_h: f32 = window.viewport_size().height.into();
    let est_h = 2.0 * MENU_PADDING
        + stop_count as f32 * MENU_ROW_HEIGHT
        + stop_count.saturating_sub(1) as f32 * MENU_GAP
        + if kind == DisplaySubmenu::Grouping {
            MENU_SEPARATOR_HEIGHT + MENU_GAP
        } else {
            0.0
        };
    let est_max = (est_h - (vp_h - 16.0).max(0.0)).max(0.0);
    menu_entity.update(app, |m, _| {
        if m.submenu_scroll_for != Some(kind) {
            m.submenu_scroll_for = Some(kind);
            m.submenu.offset = 0.0;
            m.submenu.max.set(est_max);
            m.submenu.focused.set(None);
        }
    });
    let (stops, scroll_offset, scroll_max_cell, viewport_cell) = prepare_menu_stops(
        menu_entity,
        |m| &mut m.submenu,
        |m| &m.submenu,
        0..stop_count,
        window,
        app,
    );
    let mut cursor = 0usize;
    let mut next_stop = || -> StopSlot {
        let pair = stops[cursor].clone();
        cursor += 1;
        pair
    };
    let list = match kind {
        DisplaySubmenu::Grouping => render_grouping_list(
            prefs,
            custom_defs,
            scope,
            controls,
            locale,
            palette,
            &mut next_stop,
        ),
        DisplaySubmenu::Ordering => render_ordering_list(
            prefs,
            custom_defs,
            scope,
            controls,
            locale,
            palette,
            &mut next_stop,
        ),
        DisplaySubmenu::QuickActions => render_quick_actions_list(
            prefs,
            (writable, can_split),
            scope,
            controls,
            locale,
            palette,
            &mut next_stop,
        ),
    };
    let handles: Vec<FocusHandle> = stops.into_iter().take(cursor).map(|(h, _)| h).collect();
    build_menu_panel(
        (SUBMENU_ROOT, ui::snap_id!("{SUBMENU_ROOT}")),
        "desktop.explorer.display.submenu_scroll",
        submenu_w,
        list,
        (scroll_offset, scroll_max_cell, viewport_cell),
        handles,
        (palette, theme),
        menu_entity,
        |m| &mut m.submenu,
        controls,
        move |_| parent_trigger_focus.clone(),
    )
}
