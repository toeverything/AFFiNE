use std::{cell::Cell, rc::Rc};

use blocksuite_editor::scroll::{ScrollAxis, wheel_delta};
use ui::{
    App, Bounds, Div, ElementId, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    Pixels, RenderOnce, Stateful, Styled, Window, canvas, div, px,
};

use super::PropertyFocusStop;

#[derive(Default, Clone)]
struct MenuScroll {
    axis: Rc<Cell<ScrollAxis>>,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    focused: Rc<Cell<Option<FocusHandle>>>,
}

pub(crate) struct PageHeaderMenuScroll {
    pub(crate) id: ElementId,
    pub(crate) content: Stateful<Div>,
    pub(crate) width: Pixels,
    pub(crate) max_height: Pixels,
}

impl RenderOnce for PageHeaderMenuScroll {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        scroll_menu(
            self.id,
            self.content,
            Vec::new(),
            (self.width, self.max_height),
            window,
            app,
        )
    }
}

/// `content` in a viewport `width` wide and at most `max_height` tall (less in a short window)
/// that the wheel scrolls and that keeps the focused stop in view.
pub(super) fn scroll_menu(
    id: ElementId,
    content: impl IntoElement + InteractiveElement,
    stops: Vec<PropertyFocusStop>,
    (width, max_height): (Pixels, Pixels),
    window: &mut Window,
    app: &mut App,
) -> Div {
    let region = window
        .use_keyed_state(id, app, |_, _| MenuScroll::default())
        .read(app)
        .clone();
    let focused = stops.iter().find(|stop| stop.handle.is_focused(window));
    let previous = region
        .focused
        .replace(focused.map(|stop| stop.handle.clone()));
    if let Some(stop) = focused.filter(|stop| previous.as_ref() != Some(&stop.handle))
        && let Some(item) = stop.bounds.get()
    {
        let viewport = region.viewport.get();
        if viewport.size.height > px(0.0) {
            let delta = if item.bottom() > viewport.bottom() {
                item.bottom() - viewport.bottom()
            } else {
                (item.top() - viewport.top()).min(px(0.0))
            };
            let axis = region.axis.get();
            region
                .axis
                .set(ScrollAxis::new(axis.offset + f32::from(delta), axis.max));
        }
    }
    let limit = (window.viewport_size().height - px(16.0)).clamp(px(0.0), max_height);
    let axis = region.axis.clone();
    let measured = region.clone();
    let offset = region.axis.get().offset;
    let mut viewport = div();
    viewport.style().max_size.height = Some(limit.into());
    viewport
        .flex()
        .flex_col()
        .w(width)
        .overflow_hidden()
        .on_key_down(move |event, window, app| {
            let direction = match event.keystroke.key.as_str() {
                "up" => -1,
                "down" => 1,
                _ => return,
            };
            if let Some(index) = stops.iter().position(|stop| stop.handle.is_focused(window))
                && let Some(next) = stops
                    .get((index as isize + direction).rem_euclid(stops.len() as isize) as usize)
            {
                next.handle.focus(window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
        .child(
            div()
                .flex_shrink(0.0)
                .relative()
                .top(px(-offset))
                .child(content.on_scroll(move |event, window, app| {
                    let mut scroll = axis.get();
                    let (_, dy) = wheel_delta(event, 0.0);
                    if scroll.apply(dy) {
                        axis.set(scroll);
                        window.refresh();
                    }
                    app.stop_propagation();
                }))
                .child(
                    canvas(
                        move |bounds, window, app| {
                            let viewport = window.content_mask().bounds;
                            let max = f32::from(bounds.size.height - viewport.size.height).max(0.0);
                            let axis = ScrollAxis::new(offset, max);
                            measured.viewport.set(viewport);
                            measured.axis.set(axis);
                            if axis.offset != offset {
                                window.defer(app, |window, _| window.refresh());
                            }
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                ),
        )
}
