use ui::{ClickEvent, Div, Entity, Pixels, Point, Size, Stateful, px};

use super::ExplorerState;
use crate::motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement};

const GAP: Pixels = px(8.0);
const MARGIN: Pixels = px(8.0);

pub(super) type TriggerBounds = crate::motion::anchored_overlay::TriggerBounds;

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

    pub(super) fn place(
        self,
        menu: Stateful<Div>,
        placement: MenuPlacement,
        state: &Entity<ExplorerState>,
    ) -> AnchoredOverlay {
        let overlay_placement = match placement {
            MenuPlacement::Start => OverlayPlacement::Start,
            MenuPlacement::End => OverlayPlacement::End,
            MenuPlacement::ScrollableEnd => OverlayPlacement::ScrollableEnd,
        };
        let dismiss_state = state.clone();
        let overlay = match self.trigger {
            Some(trigger) => {
                let missing_state = state.clone();
                AnchoredOverlay::for_trigger(trigger, overlay_placement, menu).on_missing_trigger(
                    move |_, app| {
                        missing_state.update(app, |state, cx| {
                            state.popup = None;
                            cx.notify();
                        });
                    },
                )
            }
            None => AnchoredOverlay::at_point(self.position, menu),
        };
        overlay
            .gap(GAP)
            .margin(MARGIN)
            .enter_key("desktop.explorer.popup")
            .on_dismiss(move |_, app| {
                dismiss_state.update(app, |state, cx| {
                    state.popup = None;
                    cx.notify();
                });
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use ui::{Bounds, point};

    use super::*;
    use crate::motion::anchored_overlay::{OverlayAnchor, overlay_origin};

    #[test]
    fn menu_shifts_inside_a_short_viewport_when_neither_side_fits() {
        let viewport = ui::size(px(640.0), px(204.0));
        let trigger = Bounds::new(point(px(600.0), px(130.0)), ui::size(px(28.0), px(28.0)));
        let anchor = OverlayAnchor::Trigger(Rc::new(Cell::new(Some(trigger))));
        assert_eq!(MenuAnchor::available_height(viewport), px(204.0));
        for (menu_height, margin) in [(140.0, 8.0), (199.0, 0.0)] {
            let menu = ui::size(px(240.0), px(menu_height));
            let origin = overlay_origin(
                &anchor,
                OverlayPlacement::End,
                (GAP, MARGIN),
                menu,
                viewport,
                ui::Direction::Ltr,
            );
            assert_eq!(origin, point(px(388.0), px(margin)));
            let bounds = Bounds::new(origin, menu);
            assert!(bounds.top() >= px(margin) && bounds.bottom() <= px(204.0 - margin));
        }
    }
}
