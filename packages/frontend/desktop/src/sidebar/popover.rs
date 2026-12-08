use std::rc::Rc;

use ui::{
    App, Div, FocusHandle, InteractiveElement, IntoElement, Stateful, Styled, Window, canvas,
};

use crate::motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds};

pub(crate) fn measure_trigger(bounds: TriggerBounds) -> impl IntoElement {
    canvas(move |area, _, _| bounds.set(Some(area)), |_, (), _, _| {})
        .absolute()
        .inset_0()
}

pub(crate) fn menu_popover(
    bounds: TriggerBounds,
    placement: OverlayPlacement,
    panel: Stateful<Div>,
    focus: FocusHandle,
    close: impl Fn(&mut Window, &mut App) + 'static,
) -> AnchoredOverlay {
    let close = Rc::new(close);
    let escape = close.clone();
    AnchoredOverlay::for_trigger(
        bounds,
        placement,
        menu_panel(panel, focus, move |window, app| escape(window, app)),
    )
    .on_dismiss(move |window, app| close(window, app))
}

pub(crate) fn menu_panel(
    panel: Stateful<Div>,
    focus: FocusHandle,
    escape: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    panel
        .track_focus(&focus)
        .occlude()
        .on_key_down(move |event, window, app| {
            if event.keystroke.key == "escape" {
                escape(window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
}
