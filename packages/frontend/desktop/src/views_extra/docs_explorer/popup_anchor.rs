use std::{cell::Cell, rc::Rc};

use ui::{
    AnyElement, App, AvailableSpace, Bounds, ClickEvent, Div, Element, ElementId, Entity,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, Point, Position, Size,
    Stateful, Style, Styled, Window, point, px, size,
};

use super::ExplorerState;

const GAP: Pixels = px(8.0);
const MARGIN: Pixels = px(8.0);

pub(super) type TriggerBounds = Rc<Cell<Option<Bounds<Pixels>>>>;

pub(super) enum MenuPlacement {
    Start,
    End,
    ScrollableEnd,
}

#[derive(Clone)]
pub(super) struct MenuAnchor {
    position: Point<Pixels>,
    trigger: Option<TriggerBounds>,
}

impl MenuAnchor {
    pub(super) fn new(event: &ClickEvent, trigger: Option<TriggerBounds>) -> Self {
        Self {
            position: event.position(),
            trigger,
        }
    }

    pub(super) fn tracks_trigger(&self) -> bool {
        self.trigger.is_some()
    }

    pub(super) fn available_height(viewport: Size<Pixels>) -> Pixels {
        viewport.height.max(px(0.0))
    }

    fn trigger(&self) -> Option<Bounds<Pixels>> {
        self.trigger.as_ref().and_then(|bounds| bounds.get())
    }

    fn scrollable_height(&self, viewport: Size<Pixels>) -> Pixels {
        let minimum = px(180.0);
        let max_height = (viewport.height - MARGIN * 2.0).max(px(0.0));
        let (above, below) = self.trigger().map_or_else(
            || (px(0.0), viewport.height - self.position.y - MARGIN),
            |trigger| side_heights(trigger, viewport.height, MARGIN),
        );
        let height = if below >= minimum {
            below
        } else {
            above.max(below)
        };
        height.max(minimum).min(max_height)
    }

    fn origin(&self, size: Size<Pixels>, viewport: Size<Pixels>, align_end: bool) -> Point<Pixels> {
        let height = size.height.min(Self::available_height(viewport));
        let vertical_margin = if height + MARGIN * 2.0 <= viewport.height {
            MARGIN
        } else {
            px(0.0)
        };
        let mut origin = self.position;
        if let Some(trigger) = self.trigger() {
            let (above, below) = side_heights(trigger, viewport.height, vertical_margin);
            origin.x = if align_end {
                trigger.right() - size.width
            } else {
                trigger.left()
            };
            origin.y = if height > below && above > below {
                trigger.top() - height - GAP
            } else {
                trigger.bottom() + GAP
            };
        }
        point(
            origin
                .x
                .clamp(MARGIN, (viewport.width - size.width - MARGIN).max(MARGIN)),
            origin.y.clamp(
                vertical_margin,
                (viewport.height - height - vertical_margin).max(vertical_margin),
            ),
        )
    }

    pub(super) fn place(
        self,
        menu: Stateful<Div>,
        placement: MenuPlacement,
        state: &Entity<ExplorerState>,
    ) -> impl IntoElement {
        // The trigger writes its bounds in the regular prepaint pass.
        ui::deferred(PlacedMenu {
            anchor: self,
            placement,
            menu: Some(menu),
            state: state.clone(),
        })
    }
}

fn side_heights(
    trigger: Bounds<Pixels>,
    viewport_height: Pixels,
    margin: Pixels,
) -> (Pixels, Pixels) {
    (
        trigger.top() - GAP - margin,
        viewport_height - margin - trigger.bottom() - GAP,
    )
}

struct PlacedMenu {
    anchor: MenuAnchor,
    placement: MenuPlacement,
    menu: Option<Stateful<Div>>,
    state: Entity<ExplorerState>,
}

impl Element for PlacedMenu {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        app: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        (window.request_layout(style, [], app), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) -> Option<AnyElement> {
        if self.anchor.tracks_trigger() && self.anchor.trigger().is_none() {
            self.state.update(app, |state, cx| {
                state.popup = None;
                cx.notify();
            });
            return None;
        }
        let mut menu = self.menu.take()?;
        let viewport = window.viewport_size();
        menu.style().max_size.width = Some((viewport.width - MARGIN * 2.0).max(px(0.0)).into());
        if matches!(self.placement, MenuPlacement::ScrollableEnd) {
            menu.style().max_size.height = Some(self.anchor.scrollable_height(viewport).into());
        }
        let mut menu = menu.into_any_element();
        let available = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
        let measured = menu.layout_as_root(available, window, app);
        let origin = self.anchor.origin(
            measured,
            viewport,
            !matches!(self.placement, MenuPlacement::Start),
        );
        menu.prepaint_at(origin, window, app);
        Some(menu)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        menu: &mut Option<AnyElement>,
        window: &mut Window,
        app: &mut App,
    ) {
        if let Some(menu) = menu {
            menu.paint(window, app);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_shifts_inside_a_short_viewport_when_neither_side_fits() {
        let viewport = ui::size(px(640.0), px(204.0));
        let trigger = Bounds::new(point(px(600.0), px(130.0)), ui::size(px(28.0), px(28.0)));
        let anchor = MenuAnchor {
            position: trigger.center(),
            trigger: Some(Rc::new(Cell::new(Some(trigger)))),
        };
        assert_eq!(MenuAnchor::available_height(viewport), px(204.0));
        for (menu_height, margin) in [(140.0, 8.0), (199.0, 0.0)] {
            let menu = ui::size(px(240.0), px(menu_height));
            let origin = anchor.origin(menu, viewport, true);
            assert_eq!(origin, point(px(388.0), px(margin)));
            let bounds = Bounds::new(origin, menu);
            assert!(bounds.top() >= px(margin) && bounds.bottom() <= px(204.0 - margin));
        }
    }
}
