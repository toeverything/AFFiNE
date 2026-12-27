//! Mobile bottom table action bar (`overlay.table_toolbar`) for touch viewports.

use std::{cell::Cell, rc::Rc};

use blocksuite_editor::i18n::Key;
use ui::{
    AnyElement, Bounds, Context, FontWeight, InertialDecay, MouseButton, Pixels, ScrollSource,
    TouchGesture, Window, div, prelude::*, px,
};

use crate::{
    PlaygroundMode, PlaygroundView, TouchStrokeOwner,
    overlays::{MENU_PADDING, TOOLBAR_CHROME_BORDER, TableAxisMenu},
    theme::Palette,
    touch_interaction::{FLING_FRICTION, FLING_MIN_VELOCITY},
};

use super::PageViewport;

#[derive(Default)]
pub(crate) struct TouchTableAxisScroll {
    viewport: Rc<Cell<Bounds<Pixels>>>,
    pub(super) toolbar: Rc<Cell<Bounds<Pixels>>>,
    pub(super) bg_submenu_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    limit: Rc<Cell<f32>>,
    drag_axis: Option<TableAxisMenu>,
    fling: Option<(TableAxisMenu, InertialDecay)>,
}

impl PlaygroundView {
    fn touch_table_axis_menu(&self) -> Option<TableAxisMenu> {
        let cell = self.table_cell.as_ref()?;
        let axis = cell.axis_menu?;
        self.page_snapshot()?.block(&cell.block_id)?;
        let width = self.window_size.0;
        let visible = match self.mode {
            PlaygroundMode::Page => {
                self.uses_touch_table_bar(width)
                    && self.flow_layout().is_some_and(|layout| {
                        let scroll_y = blocksuite_editor::scroll::snap_device_pixel(
                            self.scroll_y,
                            self.last_scale_factor,
                        );
                        let height = f32::from(self.canvas_rect_cached().1.height);
                        self.page_touch_table_bar_visible(&layout, scroll_y, height)
                    })
            }
            PlaygroundMode::Edgeless => self.active_note_touch_table_bar(width),
        };
        visible.then_some(axis)
    }

    /// Raw pans also produce wheel events. The touch recognizer drives the menu from the
    /// stroke origin, so those wheel events must not scroll either surface.
    pub(crate) fn capture_table_axis_touch_scroll(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active_touch_owner == TouchStrokeOwner::ModalOverlay
            || (self.active_touch_owner != TouchStrokeOwner::TableAxisMenu
                && self.touch_table_axis_menu().is_none())
            || self.has_live_modal_touch_overlay(window, cx)
        {
            return false;
        }
        self.active_touch_owner = TouchStrokeOwner::TableAxisMenu;
        true
    }

    pub(super) fn capture_table_axis_touch_click(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        window.last_input_was_touch() && self.capture_table_axis_touch_scroll(window, cx)
    }

    pub(crate) fn step_table_axis_fling(&mut self, now_ms: f64, window: &mut Window) {
        let axis = self.touch_table_axis_menu();
        let own_touch_active =
            window.active_touch_count() > 0 && self.touch_strokes.owns(window.touch_stroke());
        let scroll = &mut self.touch_table_axis_scroll;
        if let Some((target, fling)) = scroll.fling.take()
            && axis == Some(target)
            && !own_touch_active
        {
            let next = fling.value_at(now_ms) as f32;
            let limit = scroll.limit.get();
            self.overlays.table_axis_scroll.set(next.clamp(0.0, limit));
            let vel = fling.velocity_at(now_ms);
            if vel.abs() > fling.stop_velocity
                && !(next <= 0.0 && vel <= 0.0)
                && !(next >= limit && vel >= 0.0)
            {
                scroll.fling = Some((target, fling));
                window.request_animation_frame();
            }
        }
    }

    pub(crate) fn handle_touch_table_axis_menu(
        &mut self,
        gestures: &[(crate::TouchStart, TouchGesture)],
        now_ms: f64,
        own_touch_active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut axis = self.touch_table_axis_menu();
        let scroll = &mut self.touch_table_axis_scroll;
        if axis.is_none() && self.active_touch_owner != TouchStrokeOwner::TableAxisMenu {
            return false;
        }
        if own_touch_active {
            self.active_touch_owner = TouchStrokeOwner::TableAxisMenu;
        }

        self.page_scroll_fling = None;
        self.code_scroll_fling = None;
        self.edgeless_pan_fling = None;
        let offset = &self.overlays.table_axis_scroll;
        for &(_, gesture) in gestures {
            match gesture {
                TouchGesture::PanStart { origin, .. }
                | TouchGesture::LongPress { position: origin }
                    if axis.is_some()
                        && !scroll.viewport.get().contains(&origin)
                        && !scroll.toolbar.get().contains(&origin) =>
                {
                    self.active_touch_owner = TouchStrokeOwner::TableAxisMenu;
                    if let Some(cell) = self.table_cell.as_mut() {
                        cell.close_axis_menu();
                    }
                    axis = None;
                    scroll.drag_axis = None;
                    cx.notify();
                }
                TouchGesture::PanStart { origin, .. } => {
                    self.active_touch_owner = TouchStrokeOwner::TableAxisMenu;
                    scroll.drag_axis = axis.filter(|_| scroll.viewport.get().contains(&origin));
                }
                TouchGesture::PanUpdate { delta, .. }
                    if scroll.drag_axis.is_some() && scroll.drag_axis == axis =>
                {
                    let next = (offset.get() - f32::from(delta.y)).clamp(0.0, scroll.limit.get());
                    if next != offset.replace(next) {
                        cx.notify();
                    }
                }
                TouchGesture::PanEnd {
                    velocity,
                    cancelled,
                    ..
                } => {
                    let vy = f32::from(velocity.y);
                    if let Some(target) = scroll.drag_axis.take()
                        && axis == Some(target)
                        && !cancelled
                        && vy.abs() >= FLING_MIN_VELOCITY
                        && scroll.limit.get() > 0.0
                    {
                        scroll.fling = Some((
                            target,
                            InertialDecay::new(
                                f64::from(offset.get()),
                                -f64::from(vy),
                                FLING_FRICTION,
                                now_ms,
                            ),
                        ));
                        window.request_animation_frame();
                    }
                }
                _ => {}
            }
        }
        if !own_touch_active {
            scroll.drag_axis = None;
            self.active_touch_owner = TouchStrokeOwner::None;
        }
        true
    }

    /// The docked bar for the focused table cell of an Active Note.
    pub(crate) fn active_note_touch_table_toolbar(
        &self,
        width: f32,
        height: f32,
        palette: &Palette,
        cx: &mut ui::Context<Self>,
    ) -> Option<AnyElement> {
        let viewport = PageViewport {
            column_x: 0.0,
            height,
            scroll_y: 0.0,
        };
        self.active_note_touch_table_bar(width)
            .then(|| self.build_touch_table_toolbar(viewport, width, palette, cx))
    }

    pub(super) fn build_touch_table_toolbar(
        &self,
        v: PageViewport,
        viewport_width: f32,
        palette: &Palette,
        cx: &mut ui::Context<Self>,
    ) -> AnyElement {
        let hover = palette.hover;
        let locale = self.locale;
        let slot_h = super::KEYBOARD_TOOLBAR_HEIGHT;
        let bar_w = viewport_width.max(1.0).floor();
        let screen_y = (v.height - self.ime_insets.last_bottom - slot_h)
            .max(8.0)
            .floor();
        let btn =
            |id: &'static str,
             snap_suffix: &'static str,
             label: &'static str,
             on_click: fn(&mut Self, &mut Window, &mut ui::Context<Self>) -> bool| {
                div()
                    .id(id)
                    .flex_none()
                    .w(px(52.0))
                    .h(px(44.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, win, cx| {
                        let _ = on_click(this, win, cx);
                    }))
                    .snapshot(
                        ui::snap_id!("overlay.table_toolbar.{snap_suffix}"),
                        Some(ui::snap_id!("overlay.table_toolbar")),
                    )
                    .snapshot_text(label)
                    .child(label)
            };
        let axis = self.table_cell.as_ref().and_then(|cell| cell.axis_menu);
        let mut row = div().flex().items_center().justify_center().gap(px(4.0));
        if axis.is_some() {
            for (id, label, kind) in [
                ("row", Key::EditorTableToolbarRow, TableAxisMenu::Row),
                (
                    "column",
                    Key::EditorTableToolbarColumn,
                    TableAxisMenu::Column,
                ),
            ] {
                let label = label.t(locale);
                row = row.child(
                    div()
                        .id(id)
                        .flex_none()
                        .w(px(70.0))
                        .h(px(44.0))
                        .flex()
                        .justify_center()
                        .items_center()
                        .when(axis == Some(kind), |el| el.text_color(palette.brand))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(cell) = this.table_cell.as_mut() {
                                cell.axis_menu = Some(kind);
                                cell.axis_menu_bg_open = false;
                                this.overlays.table_axis_scroll.set(0.0);
                                this.touch_table_axis_scroll.drag_axis = None;
                                this.touch_table_axis_scroll.fling = None;
                                cx.notify();
                            }
                        }))
                        .snapshot(
                            ui::snap_id!("overlay.table_toolbar.{id}"),
                            Some(ui::snap_id!("overlay.table_toolbar")),
                        )
                        .snapshot_text(label)
                        .child(label),
                );
            }
        } else {
            row = row
                .child(btn(
                    "tbl-add-row",
                    "add_row",
                    Key::EditorTableToolbarAddRow.t(locale),
                    Self::table_insert_row_after,
                ))
                .child(btn(
                    "tbl-del-row",
                    "del_row",
                    Key::EditorTableToolbarDeleteRow.t(locale),
                    Self::table_delete_focused_row,
                ))
                .child(btn(
                    "tbl-add-col",
                    "add_col",
                    Key::EditorTableToolbarAddColumn.t(locale),
                    Self::table_insert_column_after,
                ))
                .child(btn(
                    "tbl-del-col",
                    "del_col",
                    Key::EditorTableToolbarDeleteColumn.t(locale),
                    Self::table_delete_focused_column,
                ));
        }
        row = row.child(
            div()
                .id("tbl-more")
                .flex_none()
                .w(px(44.0))
                .h(px(44.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, win, cx| {
                    this.capture_table_axis_touch_click(win, cx);
                    let _ = this.table_cell_edit(win, cx, |cell| cell.input.unmark());
                    if let Some(cell) = this.table_cell.as_mut() {
                        this.overlays.table_axis_scroll.set(0.0);
                        this.touch_table_axis_scroll.drag_axis = None;
                        this.touch_table_axis_scroll.fling = None;
                        cell.area = None;
                        cell.axis_menu_bg_open = false;
                        cell.axis_menu = if cell.axis_menu.is_some() {
                            None
                        } else {
                            Some(TableAxisMenu::Row)
                        };
                    }
                    cx.notify();
                }))
                .snapshot(
                    ui::snap_id!("overlay.table_toolbar.more"),
                    Some(ui::snap_id!("overlay.table_toolbar")),
                )
                .snapshot_text(Key::EditorCommonMore.t(locale))
                .child({
                    let ink = palette.text_secondary;
                    ui::canvas(
                        |_, _, _| (),
                        move |bounds, (), window, cx| {
                            crate::theme::IconPaint::from_def(
                                &crate::theme::icons::MORE_HORIZONTAL,
                            )
                            .paint(bounds, ink, window, cx);
                        },
                    )
                    .w(px(16.0))
                    .h(px(16.0))
                }),
        );
        let content_width = if axis.is_some() {
            2.0 * 70.0 + 44.0 + 2.0 * 4.0
        } else {
            4.0 * 52.0 + 44.0 + 4.0 * 4.0
        };
        let toolbar = self.touch_table_axis_scroll.toolbar.clone();
        let bar = div()
            .id("table-toolbar")
            .absolute()
            .left(px(0.0))
            .top(px(screen_y))
            .w(px(bar_w))
            .h(px(slot_h))
            .px(px(8.0))
            .flex()
            .items_center()
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .block_mouse_except_scroll()
            .on_scroll(|ev, _, cx| {
                if ev.source != ui::ScrollSource::Touch {
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .snapshot(
                ui::snap_id!("overlay.table_toolbar"),
                Some(ui::snap_id!("root.canvas")),
            )
            .when(axis.is_some(), |el| {
                el.child(
                    ui::canvas(move |bounds, _, _| toolbar.set(bounds), |_, (), _, _| {})
                        .absolute()
                        .inset_0(),
                )
            })
            .child(self.overlays.scroll_toolbar(
                "table",
                ((bar_w - 18.0).max(1.0), 44.0),
                content_width,
                false,
                row,
                cx,
            ));
        let mut layer = div().absolute().inset_0().child(bar);
        if let Some(axis) = axis {
            let mut menu = self.build_table_axis_menu(
                axis,
                viewport_width,
                screen_y,
                screen_y,
                viewport_width,
                palette,
                cx,
            );
            let available = (screen_y - 16.0).max(0.0);
            let edge = (MENU_PADDING + TOOLBAR_CHROME_BORDER.ceil()).min(available * 0.5);
            let visible = (available - 2.0 * edge).max(0.0);
            let viewport = self.touch_table_axis_scroll.viewport.clone();
            let viewport_snap = ui::snap_id!("overlay.table_toolbar.axis_menu.viewport");
            let mut frame = div()
                .absolute()
                .right(px(8.0))
                .bottom(px(v.height - screen_y + 8.0))
                .snapshot(viewport_snap.clone(), Some(ui::snap_id!("root.canvas")))
                .children(ui_kit::snapshot_meta(&viewport_snap, || {
                    ui_kit::SnapshotMeta {
                        fit: None,
                        states: vec![("menu_item", ui_kit::SnapshotState::Flag(false))],
                    }
                }));
            if let Some(panel) = menu.downcast_mut::<ui::Stateful<ui::Div>>() {
                // Keep the frame stationary while its shared menu content scrolls.
                let content = panel.style();
                let shell = frame.style();
                shell.size.width = content.size.width.take();
                shell.padding = std::mem::take(&mut content.padding);
                shell.border_widths = std::mem::take(&mut content.border_widths);
                shell.border_color = content.border_color.take();
                shell.background = content.background.take();
                shell.corner_radii = std::mem::take(&mut content.corner_radii);
                shell.box_shadow = content.box_shadow.take();
                content.position = Some(ui::Position::Relative);
                content.inset.left = None;
                let offset = self.overlays.table_axis_scroll.clone();
                content.inset.top = Some(px(-offset.get()).into());
                content.flex_shrink = Some(0.0);
                let measured = self.touch_table_axis_scroll.limit.clone();
                panel.extend([ui::canvas(
                    move |bounds, window, _| {
                        let max = (f32::from(bounds.size.height) - visible).max(0.0);
                        measured.set(max);
                        if offset.get() > max {
                            offset.set(max);
                            window.refresh();
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0()
                .into_any_element()]);
                panel.interactivity().on_scroll(cx.listener(
                    move |this, event: &ui::ScrollEvent, win, cx| {
                        if event.source == ScrollSource::Touch {
                            if this.capture_table_axis_touch_scroll(win, cx) {
                                cx.stop_propagation();
                            }
                            return;
                        }
                        cx.stop_propagation();
                        this.touch_table_axis_scroll.fling = None;
                        let dy = blocksuite_editor::scroll::wheel_delta(event, visible).1;
                        let offset = &this.overlays.table_axis_scroll;
                        let next = (offset.get() - dy)
                            .clamp(0.0, this.touch_table_axis_scroll.limit.get());
                        if next != offset.replace(next) {
                            cx.notify();
                        }
                    },
                ));
            }
            let mut clip = div().overflow_hidden().child(menu);
            clip.style().max_size.height = Some(px(visible).into());
            layer = layer.child(
                frame.child(clip).child(
                    ui::canvas(move |bounds, _, _| viewport.set(bounds), |_, (), _, _| {})
                        .absolute()
                        .inset_0(),
                ),
            );
        }
        layer.into_any_element()
    }
}
