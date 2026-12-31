//! Shared drag-to-reorder helper for workspace property rows in the page header and properties
//! sidebar.

use std::{cell::RefCell, rc::Rc};

use ui::{
    App, AppContext as _, Bounds, DispatchPhase, Div, DragMoveEvent, FocusHandle, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseUpEvent, ParentElement, Pixels, Point,
    SharedString, SnapshotId, Stateful, Styled, Window, canvas, div, prelude::FluentBuilder as _,
    px,
};
use ui_kit::LogicalStyled as _;

#[derive(Clone, Debug, PartialEq, Eq)]
struct DragState {
    source: SharedString,
    hover: Option<(SharedString, bool)>,
}

/// Drag-reorder controller shared by a property table's rows.
#[derive(Clone)]
pub(crate) struct PropertyReorderList {
    focus: FocusHandle,
    state: Rc<RefCell<Option<DragState>>>,
    previous_focus: Rc<RefCell<Option<FocusHandle>>>,
}

struct PropertyReorderDrag {
    source: SharedString,
    label: SharedString,
    list: PropertyReorderList,
}

impl ui::Render for PropertyReorderDrag {
    fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
        if self.list.state.borrow().is_none() {
            return div();
        }
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .opacity(0.85)
            .text_size(px(13.0))
            .child(self.label.clone())
    }
}

impl PropertyReorderList {
    pub(crate) fn new(app: &App) -> Self {
        Self {
            focus: app.focus_handle(),
            state: Rc::default(),
            previous_focus: Rc::default(),
        }
    }

    pub(crate) fn stop(&self, window: &mut Window, app: &mut App) -> bool {
        if self.state.borrow_mut().take().is_none() {
            return false;
        }
        let previous = self.previous_focus.borrow_mut().take();
        if self.focus.is_focused(window) {
            if let Some(previous) = previous {
                previous.focus(window, app);
            } else {
                window.blur(app);
            }
        }
        window.refresh();
        true
    }

    fn update_hover(&self, id: &SharedString, bounds: Bounds<Pixels>, at: Point<Pixels>) -> bool {
        if !bounds.contains(&at) {
            return false;
        }
        let mut state = self.state.borrow_mut();
        let Some(active) = state.as_mut() else {
            return false;
        };
        let next = (active.source != *id).then(|| (id.clone(), at.y >= bounds.center().y));
        if active.hover == next {
            return false;
        }
        active.hover = next;
        true
    }

    /// Keep the last row as the drop target across gaps within the list.
    pub(crate) fn container(
        &self,
        element: Div,
        on_drop_row: impl Fn(&str, &str, bool, &mut App) + 'static,
    ) -> Div {
        let escape = self.clone();
        let outside = self.clone();
        let move_list = self.clone();
        let drop_list = self.clone();
        let focus = div()
            .absolute()
            .size(px(0.0))
            .track_focus(&self.focus)
            .on_key_down(move |event, window, app| {
                if event.keystroke.key == "escape"
                    && app.has_active_drag()
                    && escape.stop(window, app)
                {
                    app.stop_propagation();
                    window.prevent_default();
                }
            });
        element
            .child(focus)
            .on_drag_move(
                move |event: &DragMoveEvent<PropertyReorderDrag>, window, app| {
                    let drag = event.drag(app);
                    if Rc::ptr_eq(&move_list.state, &drag.list.state)
                        && !event.bounds.contains(&event.event.position)
                        && move_list
                            .state
                            .borrow_mut()
                            .as_mut()
                            .and_then(|active| active.hover.take())
                            .is_some()
                    {
                        window.refresh();
                    }
                },
            )
            .on_mouse_up_out(MouseButton::Left, move |_, window, app| {
                outside.stop(window, app);
            })
            .on_drop(move |drag: &PropertyReorderDrag, window, app| {
                if !Rc::ptr_eq(&drop_list.state, &drag.list.state) {
                    return;
                }
                let target = drop_list
                    .state
                    .borrow_mut()
                    .as_mut()
                    .and_then(|active| active.hover.take());
                if drop_list.stop(window, app)
                    && let Some((target, after)) = target
                {
                    on_drop_row(&drag.source, &target, after, app);
                }
            })
    }

    /// Make one property row draggable and a drop target with a top/bottom drop indicator.
    pub(crate) fn row(
        &self,
        element: Stateful<Div>,
        id: &str,
        label: SharedString,
        color: Hsla,
        direction: ui::Direction,
        indicator_snapshot: SnapshotId,
    ) -> Stateful<Div> {
        let indicator_edge = self
            .state
            .borrow()
            .as_ref()
            .and_then(|active| active.hover.as_ref())
            .filter(|(target, _)| target.as_str() == id)
            .map(|(_, after)| *after);

        let mut element = element.relative();

        if let Some(after) = indicator_edge {
            let indicator = div()
                .snapshot(indicator_snapshot, None)
                .absolute()
                .inset_s(px(3.0), direction)
                .inset_e(px(0.0), direction)
                .h(px(2.0))
                .bg(color)
                .when(!after, |el| el.top(px(-1.0)))
                .when(after, |el| el.bottom(px(-1.0)))
                .child(
                    div()
                        .absolute()
                        .inset_s(px(-6.0), direction)
                        .top(px(-5.0))
                        .size(px(12.0))
                        .rounded(px(6.0))
                        .bg(color),
                );
            element = element.child(indicator);
        }

        let id = SharedString::from(id);
        element.interactivity().on_drag(
            PropertyReorderDrag {
                source: id.clone(),
                label,
                list: self.clone(),
            },
            |drag, _, window, app| {
                drag.list.state.borrow_mut().replace(DragState {
                    source: drag.source.clone(),
                    hover: None,
                });
                *drag.list.previous_focus.borrow_mut() = window.focused(app);
                drag.list.focus.focus(window, app);
                window.refresh();
                app.new(|_| PropertyReorderDrag {
                    source: drag.source.clone(),
                    label: drag.label.clone(),
                    list: drag.list.clone(),
                })
            },
        );

        let release_list = self.clone();
        let release_id = id.clone();
        // Resolve a release in a row before the list consumes the drop. A release in a gap leaves
        // the last row edge in place.
        let release = canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let clip = window.content_mask().bounds;
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, app| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && app.has_active_drag()
                        && clip.contains(&event.position)
                    {
                        release_list.update_hover(&release_id, bounds, event.position);
                    }
                });
            },
        )
        .absolute()
        .inset_0();
        let move_list = self.clone();
        element.child(release).on_drag_move(
            move |event: &DragMoveEvent<PropertyReorderDrag>, window, app| {
                if Rc::ptr_eq(&move_list.state, &event.drag(app).list.state)
                    && move_list.update_hover(&id, event.bounds, event.event.position)
                {
                    window.refresh();
                }
            },
        )
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use ui::{
        Application, Bounds, Direction, HeadlessPlatform, Render, Window, WindowBounds,
        WindowOptions, div, point, px, size,
    };

    use super::*;

    struct ReorderHarness {
        list: PropertyReorderList,
    }

    impl Render for ReorderHarness {
        fn render(&mut self, window: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            let dir = window.layout_direction();
            let row = self.list.row(
                div()
                    .id("prop-row-a")
                    .snapshot(ui::snap_id!("test.reorder.row"), None)
                    .w(px(200.0))
                    .h(px(30.0)),
                "prop-a",
                SharedString::from("Prop A"),
                ui::black(),
                dir,
                ui::snap_id!("test.reorder.indicator"),
            );
            div().size_full().child(row)
        }
    }

    #[test]
    fn property_reorder_drop_indicator_mirrors_in_rtl() {
        let platform = HeadlessPlatform::new(300, 100, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let list = app.update(|cx| PropertyReorderList::new(cx));
        list.state.borrow_mut().replace(DragState {
            source: SharedString::from("prop-b"),
            hover: Some((SharedString::from("prop-a"), false)),
        });

        let window = app
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(300.0), px(100.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|_| ReorderHarness { list: list.clone() }),
                )
            })
            .unwrap();

        let measure = |dir: Direction| {
            app.update(|cx| {
                window
                    .update(cx, |_, window, cx| {
                        window.set_root_layout_direction(dir);
                        cx.notify();
                    })
                    .unwrap()
            });
            platform.windows()[0].request_frame();
            app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let snap = window.frame_snapshot();
                        (
                            snap.elements["test.reorder.row"].bounds,
                            snap.elements["test.reorder.indicator"].bounds,
                        )
                    })
                    .unwrap()
            })
        };

        let (ltr_row, ltr_ind) = measure(Direction::Ltr);
        let (rtl_row, rtl_ind) = measure(Direction::Rtl);
        assert!(
            (ltr_ind.width - 197.0).abs() < 0.5,
            "LTR indicator width should be 197 px: {ltr_ind:?}"
        );
        assert!(
            (rtl_ind.width - 197.0).abs() < 0.5,
            "RTL indicator width should be 197 px: {rtl_ind:?}"
        );
        assert!(
            (ltr_ind.x - (ltr_row.x + 3.0)).abs() < 0.5,
            "LTR indicator starts 3 px from row left edge: row={ltr_row:?} ind={ltr_ind:?}"
        );
        assert!(
            (rtl_ind.right() - (rtl_row.right() - 3.0)).abs() < 0.5,
            "RTL indicator ends 3 px from row right edge: row={rtl_row:?} ind={rtl_ind:?}"
        );
    }
}
