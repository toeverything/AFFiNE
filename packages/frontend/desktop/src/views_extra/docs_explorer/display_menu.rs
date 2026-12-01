//! `ExplorerDisplayMenuButton` popover: View toggle, Grouping, Ordering, Display Properties,
//! List/Card view options (`Icon` / `Body`), and Quick actions, with viewport clamping and
//! wheel + keyboard (`Tab`/`↑`/`↓`/`Enter`/`Space`/`Esc`) navigation.

use std::{cell::Cell, rc::Rc};

use affine_store::workspace_db::DocCustomPropertyInfoRow;
use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, Bounds, Div, Entity, FocusHandle, InteractiveElement, ParentElement, Pixels, Point,
    SharedString, Stateful, Styled, Window, canvas, div, px,
};
use ui_tokens::ThemeMode;

use super::{
    Controls,
    display_sections::{
        StopSlot, accordion_header, menu_divider, property_pill, render_grouping_list,
        render_ordering_list, render_quick_actions_list, render_view_row, section_label,
        toggle_section_handler,
    },
};
use crate::{
    DesktopPalette,
    doc_store::{ExplorerOrder, ExplorerRouteScope, ExplorerViewMode},
};

#[derive(Default)]
pub(super) struct DisplayMenuState {
    pub(super) grouping_open: bool,
    pub(super) ordering_open: bool,
    pub(super) quick_actions_open: bool,
    scroll_offset: f32,
    scroll_max: Rc<Cell<f32>>,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    focused: Rc<Cell<Option<FocusHandle>>>,
    stops: Vec<StopSlot>,
    focus_first_next_frame: bool,
}

impl DisplayMenuState {
    pub(super) fn trigger_bounds_cell(&self) -> Rc<Cell<Option<Bounds<Pixels>>>> {
        Rc::clone(&self.trigger_bounds)
    }

    pub(super) fn reset_on_open(&mut self) {
        self.scroll_offset = 0.0;
        self.focused.set(None);
        self.focus_first_next_frame = true;
    }

    fn ensure_stops(&mut self, count: usize, app: &mut App) -> Vec<StopSlot> {
        while self.stops.len() < count {
            self.stops
                .push((app.focus_handle(), Rc::new(Cell::new(None))));
        }
        self.stops[..count].to_vec()
    }
}

pub(super) fn clamp_popup_position(
    position: Point<Pixels>,
    menu_w: f32,
    min_h: f32,
    max_cap_h: f32,
    viewport: ui::Size<Pixels>,
) -> (Point<Pixels>, f32) {
    let vp_w: f32 = viewport.width.into();
    let vp_h: f32 = viewport.height.into();
    let margin = 16.0_f32;
    let left = f32::from(position.x)
        .min((vp_w - menu_w - 8.0).max(8.0))
        .max(8.0);
    let mut top = f32::from(position.y).max(8.0);
    let total_avail = (vp_h - 24.0).max(120.0);
    if vp_h - top - margin < min_h.min(total_avail) {
        top = (vp_h - min_h.min(total_avail) - margin).max(8.0);
    }
    let max_h = (vp_h - top - margin).clamp(120.0_f32.min(total_avail), max_cap_h.min(total_avail));
    (ui::point(px(left), px(top)), max_h)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_display_menu(
    position: Point<Pixels>,
    controls: &Controls,
    scope: ExplorerRouteScope,
    (palette, theme, writable, can_split): (DesktopPalette, ThemeMode, bool, bool),
    custom_defs: &[DocCustomPropertyInfoRow],
    menu_entity: &Entity<DisplayMenuState>,
    window: &mut Window,
    app: &mut App,
) -> (Point<Pixels>, Stateful<Div>) {
    let viewport_size = window.viewport_size();
    let vp_w: f32 = viewport_size.width.into();
    let vp_h: f32 = viewport_size.height.into();
    let menu_w = (vp_w - 16.0).clamp(220.0, 288.0);
    // Align `side: bottom`, `align: end`, `sideOffset: 8` against the Display button bounds so
    // the popover never covers the header controls row.
    let anchor_pos = match menu_entity.read(app).trigger_bounds.get() {
        Some(btn) if btn.size.width > px(0.0) && btn.size.height > px(0.0) => {
            ui::point(btn.right() - px(menu_w), btn.bottom() + px(8.0))
        }
        _ => position,
    };
    let max_cap_h = (vp_h - 32.0).max(180.0);
    let (clamped_pos, max_h) =
        clamp_popup_position(anchor_pos, menu_w, 180.0, max_cap_h, viewport_size);

    let (view, prefs) = controls.read_prefs(scope, app);
    let (grouping_open, ordering_open, quick_open, scroll_offset, should_focus_first) = {
        let m = menu_entity.read(app);
        (
            m.grouping_open,
            m.ordering_open,
            m.quick_actions_open,
            m.scroll_offset,
            m.focus_first_next_frame,
        )
    };

    let builtin_properties = [
        (
            "system:createdAt",
            "Created",
            ui::snap_id!("desktop.explorer.display.prop.system:createdAt"),
        ),
        (
            "system:updatedAt",
            "Updated",
            ui::snap_id!("desktop.explorer.display.prop.system:updatedAt"),
        ),
        (
            "system:tags",
            "Tags",
            ui::snap_id!("desktop.explorer.display.prop.system:tags"),
        ),
        (
            "system:docPrimaryMode",
            "Doc mode",
            ui::snap_id!("desktop.explorer.display.prop.system:docPrimaryMode"),
        ),
        (
            "system:pageWidth",
            "Page width",
            ui::snap_id!("desktop.explorer.display.prop.system:pageWidth"),
        ),
        (
            "system:journal",
            "Journal",
            ui::snap_id!("desktop.explorer.display.prop.system:journal"),
        ),
    ];
    let mut stop_count = 2 + 1 + 1 + builtin_properties.len() + custom_defs.len() + 1;
    stop_count += if view == ExplorerViewMode::List { 2 } else { 1 };
    if grouping_open {
        stop_count += 8 + custom_defs.len();
    }
    if ordering_open {
        stop_count += 3;
    }
    if quick_open {
        stop_count += 2 + usize::from(can_split) + 2 * usize::from(writable);
    }

    let stops = menu_entity.update(app, |m, cx| {
        m.focus_first_next_frame = false;
        m.ensure_stops(stop_count, cx)
    });
    if should_focus_first && let Some((first, _)) = stops.first() {
        window.focus(first, app);
    }

    let focused_stop = stops.iter().find(|(handle, _)| handle.is_focused(window));
    let (scroll_max_cell, viewport_cell, focused_cell) = {
        let m = menu_entity.read(app);
        (
            Rc::clone(&m.scroll_max),
            Rc::clone(&m.viewport),
            Rc::clone(&m.focused),
        )
    };
    let prev_focus = focused_cell.replace(focused_stop.map(|(h, _)| h.clone()));
    if let Some((handle, bounds_cell)) = focused_stop
        && prev_focus.as_ref() != Some(handle)
        && let Some(item_bounds) = bounds_cell.get()
    {
        let vp = viewport_cell.get();
        if vp.size.height > px(0.0) {
            let delta = if item_bounds.bottom() > vp.bottom() {
                f32::from(item_bounds.bottom() - vp.bottom()) + 4.0
            } else if item_bounds.top() < vp.top() {
                f32::from(item_bounds.top() - vp.top()) - 4.0
            } else {
                0.0
            };
            if delta != 0.0 {
                let axis = ScrollAxis::new(scroll_offset + delta, scroll_max_cell.get());
                menu_entity.update(app, |m, cx| {
                    m.scroll_offset = axis.offset;
                    cx.notify();
                });
            }
        }
    }

    let mut stop_cursor = 0usize;
    let mut next_stop = || -> StopSlot {
        let pair = stops[stop_cursor].clone();
        stop_cursor += 1;
        pair
    };

    let mut content = div().flex().flex_col().gap(px(2.0)).p(px(6.0)).w_full();
    content = content.child(render_view_row(
        view,
        scope,
        controls,
        palette,
        &mut next_stop,
    ));

    let group_label = prefs
        .group_by
        .as_ref()
        .map_or_else(|| "None".to_owned(), |g| g.label(custom_defs));
    content = content.child(accordion_header(
        "desktop.explorer.display.grouping",
        "Grouping",
        &group_label,
        grouping_open,
        palette,
        next_stop(),
        toggle_section_handler(menu_entity, |m| &mut m.grouping_open),
    ));
    if grouping_open {
        content = content.child(render_grouping_list(
            &prefs,
            custom_defs,
            scope,
            controls,
            palette,
            &mut next_stop,
        ));
    }

    let order_label = format!(
        "{} {}",
        match prefs.order {
            ExplorerOrder::Updated => "Updated",
            ExplorerOrder::Created => "Created",
            ExplorerOrder::Title => "Title",
        },
        if prefs.ascending { "↑" } else { "↓" }
    );
    content = content.child(accordion_header(
        "desktop.explorer.display.ordering",
        "Ordering",
        &order_label,
        ordering_open,
        palette,
        next_stop(),
        toggle_section_handler(menu_entity, |m| &mut m.ordering_open),
    ));
    if ordering_open {
        content = content.child(render_ordering_list(
            &prefs,
            scope,
            controls,
            palette,
            &mut next_stop,
        ));
    }

    content = content
        .child(menu_divider(palette))
        .child(section_label("Display Properties", palette));
    let mut prop_wrap = div()
        .flex()
        .flex_wrap()
        .gap(px(4.0))
        .px(px(6.0))
        .pb(px(4.0));
    for (index, (key, label, snapshot)) in builtin_properties.into_iter().enumerate() {
        let active = prefs.has_property(key);
        let controls = controls.clone();
        prop_wrap = prop_wrap.child(property_pill(
            (("explorer_display_prop", index).into(), snapshot),
            label.into(),
            active,
            palette,
            next_stop(),
            move |app| {
                controls.update_display_prefs(scope, app, move |p| p.toggle_property(key));
            },
        ));
    }
    content = content.child(prop_wrap);
    if !custom_defs.is_empty() {
        let mut custom_wrap = div()
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .px(px(6.0))
            .pb(px(4.0));
        for def in custom_defs {
            let label = def
                .name
                .as_deref()
                .filter(|n| !n.is_empty())
                .map(SharedString::from)
                .unwrap_or_else(|| "Property".into());
            let active = prefs.has_custom_property(&def.id);
            let id = SharedString::from(def.id.as_str());
            let controls = controls.clone();
            custom_wrap = custom_wrap.child(property_pill(
                (
                    ("explorer_display_custom", ui::hash(&id)).into(),
                    ui::snap_id!("desktop.explorer.display.prop.property:{id}"),
                ),
                label,
                active,
                palette,
                next_stop(),
                move |app| {
                    controls.update_display_prefs(scope, app, |p| p.toggle_custom_property(&id));
                },
            ));
        }
        content = content.child(custom_wrap);
    }

    content = content.child(menu_divider(palette));
    if view == ExplorerViewMode::List {
        content = content
            .child(section_label("List view options", palette))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.0))
                    .px(px(6.0))
                    .pb(px(4.0))
                    .child(property_pill(
                        (
                            "explorer_display_icon".into(),
                            ui::snap_id!("desktop.explorer.display.icon"),
                        ),
                        "Icon".into(),
                        prefs.show_doc_icon,
                        palette,
                        next_stop(),
                        {
                            let controls = controls.clone();
                            move |app| {
                                controls.update_display_prefs(scope, app, |p| {
                                    p.show_doc_icon = !p.show_doc_icon;
                                });
                            }
                        },
                    ))
                    .child(property_pill(
                        (
                            "explorer_display_body".into(),
                            ui::snap_id!("desktop.explorer.display.body"),
                        ),
                        "Body".into(),
                        prefs.show_doc_preview,
                        palette,
                        next_stop(),
                        {
                            let controls = controls.clone();
                            move |app| {
                                controls.update_display_prefs(scope, app, |p| {
                                    p.show_doc_preview = !p.show_doc_preview;
                                });
                            }
                        },
                    )),
            );
    } else {
        content = content
            .child(section_label("Card view options", palette))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.0))
                    .px(px(6.0))
                    .pb(px(4.0))
                    .child(property_pill(
                        (
                            "explorer_display_body".into(),
                            ui::snap_id!("desktop.explorer.display.body"),
                        ),
                        "Body".into(),
                        prefs.show_doc_preview,
                        palette,
                        next_stop(),
                        {
                            let controls = controls.clone();
                            move |app| {
                                controls.update_display_prefs(scope, app, |p| {
                                    p.show_doc_preview = !p.show_doc_preview;
                                });
                            }
                        },
                    )),
            );
    }

    content = content.child(menu_divider(palette));
    let qa_count = usize::from(prefs.quick_favorite)
        + usize::from(can_split && prefs.quick_split)
        + usize::from(prefs.quick_tab)
        + usize::from(writable && prefs.quick_trash)
        + usize::from(writable && prefs.quick_select);
    content = content.child(accordion_header(
        "desktop.explorer.display.quick_actions",
        "Quick actions",
        &format!("{qa_count} active"),
        quick_open,
        palette,
        next_stop(),
        toggle_section_handler(menu_entity, |m| &mut m.quick_actions_open),
    ));
    if quick_open {
        content = content.child(render_quick_actions_list(
            &prefs,
            (writable, can_split),
            scope,
            controls,
            palette,
            &mut next_stop,
        ));
    }

    let handles: Vec<FocusHandle> = stops
        .into_iter()
        .take(stop_cursor)
        .map(|(h, _)| h)
        .collect();
    let m_scroll = menu_entity.clone();
    let max_cell = scroll_max_cell.clone();
    let vp_cell = viewport_cell;
    let m_wheel = menu_entity.clone();
    let wheel_max = scroll_max_cell;
    let m_keys = menu_entity.clone();
    let state_close = controls.state.clone();
    let return_focus = controls.focus.clone();

    let mut scroll_viewport = div()
        .id("desktop.explorer.display.scroll")
        .flex()
        .flex_col()
        .w_full()
        .overflow_hidden()
        .on_scroll(move |event, _, app| {
            let (_, dy) = wheel_delta(event, 0.0);
            m_wheel.update(app, |m, cx| {
                let mut axis = ScrollAxis::new(m.scroll_offset, wheel_max.get());
                if axis.apply(dy) {
                    m.scroll_offset = axis.offset;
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
                            vp_cell.set(vp);
                            let limit = f32::from(bounds.size.height - vp.size.height).max(0.0);
                            max_cell.set(limit);
                            if scroll_offset > limit {
                                let m = m_scroll.clone();
                                window.defer(app, move |_, app| {
                                    m.update(app, |state, cx| {
                                        if state.scroll_offset > limit {
                                            state.scroll_offset = limit;
                                            cx.notify();
                                        }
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
    scroll_viewport.style().max_size.height = Some(px(max_h).into());

    let mut menu = div()
        .id("desktop.explorer.menu")
        .snapshot("desktop.explorer.menu", Some("desktop.workbench"))
        .occlude()
        .flex()
        .flex_col()
        .w(px(menu_w))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .text_color(palette.text_primary)
        .shadow(crate::theme_shadow(theme, "--affine-menu-shadow"))
        .on_key_down(move |event, window, app| {
            let key = event.keystroke.key.as_str();
            if key == "escape" {
                state_close.update(app, |s, cx| {
                    s.popup = None;
                    cx.notify();
                });
                window.focus(&return_focus, app);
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
        .child(scroll_viewport);

    let state_out = controls.state.clone();
    menu.interactivity().on_mouse_down_out(move |_, _, app| {
        state_out.update(app, |state, cx| {
            state.popup = None;
            cx.notify();
        });
    });

    (clamped_pos, menu)
}
