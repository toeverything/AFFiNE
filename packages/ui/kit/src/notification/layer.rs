//! Read-only overlay layer that paints a [`DesktopNotificationState`] stack.
//!
//! This element never mutates notification state or fires close callbacks during `render`. The
//! host advances state at the start of its own `render` and handles [`DesktopNotificationEvent`]
//! callbacks emitted by user interaction.

use std::rc::Rc;

use ui::{
    AnyElement, App, Bounds, Direction, DispatchPhase, Element, ElementId, GlobalElementId,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, RenderOnce, ScaledPixels, Styled, TransformationMatrix,
    ViewElement, Window, canvas, div, point, px,
};

use crate::{LogicalStyled, MotionPolicy, TransformOpacityLayer};

use super::{
    DESKTOP_CARD_WIDTH_PX, DESKTOP_EDGE_OFFSET_PX, DesktopNotificationCardLayout,
    DesktopNotificationState, Notification, NotificationId, NotificationPalette,
    card::{CardRenderParams, EventHandler, render_desktop_card},
};

/// Interaction event emitted by [`DesktopNotificationLayer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DesktopNotificationEvent {
    Hover(bool),
    Dismiss(NotificationId),
    Action(NotificationId, &'static str),
    ToggleCheck(NotificationId),
    SwipeStart(NotificationId, (f32, f32)),
    SwipeMove((f32, f32)),
    SwipeEnd((f32, f32)),
    MeasureHeight(NotificationId, f32),
}

struct RenderedCard {
    id: NotificationId,
    #[cfg(any(test, feature = "harness"))]
    key: Option<&'static str>,
    #[cfg(any(test, feature = "harness"))]
    active_index: Option<usize>,
    notification: Notification,
    layout: DesktopNotificationCardLayout,
}

/// Overlay layer rendering the desktop notification stack at bottom / inline-end.
pub struct DesktopNotificationLayer {
    cards: Vec<RenderedCard>,
    palette: NotificationPalette,
    direction: Direction,
    #[cfg(any(test, feature = "harness"))]
    snapshot_prefix: Option<ui::SnapshotId>,
    #[cfg(any(test, feature = "harness"))]
    snapshot_parent: Option<ui::SnapshotId>,
    on_event: Option<EventHandler>,
}

impl DesktopNotificationLayer {
    pub fn new(
        state: &DesktopNotificationState,
        palette: NotificationPalette,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> Self {
        #[cfg(any(test, feature = "harness"))]
        let mut active_slot = 0usize;
        let mut cards = Vec::new();
        for entry in state.entries(now_ms, policy) {
            #[cfg(any(test, feature = "harness"))]
            let active_index = if entry.layout.accepts_input {
                let idx = active_slot;
                active_slot += 1;
                Some(idx)
            } else {
                None
            };
            if entry.layout.visible {
                cards.push(RenderedCard {
                    id: entry.id,
                    #[cfg(any(test, feature = "harness"))]
                    key: entry.key,
                    #[cfg(any(test, feature = "harness"))]
                    active_index,
                    notification: entry.notification.clone(),
                    layout: entry.layout,
                });
            }
        }
        Self {
            cards,
            palette,
            direction: Direction::Ltr,
            #[cfg(any(test, feature = "harness"))]
            snapshot_prefix: None,
            #[cfg(any(test, feature = "harness"))]
            snapshot_parent: None,
            on_event: None,
        }
    }

    pub fn direction(mut self, direction: Direction) -> Self {
        self.direction = direction;
        self
    }

    /// Prefix for harness snapshot IDs (for example `"desktop.notify.card."`).
    ///
    /// Only active (`accepts_input`) cards register a snapshot ID, appending their static key
    /// (when keyed) or active stack index (`0`, `1`, `2`). Exiting cards omit snapshot IDs so
    /// re-emitted keys or replacement cards never collide during the 200 ms exit window.
    /// Compiles to a no-op outside `test` and `harness` builds so snapshot prefixes are stripped
    /// from production Wasm binaries.
    #[cfg(any(test, feature = "harness"))]
    pub fn snapshot_prefix(
        mut self,
        prefix: ui::SnapshotId,
        parent: Option<ui::SnapshotId>,
    ) -> Self {
        self.snapshot_prefix = Some(prefix);
        self.snapshot_parent = parent;
        self
    }

    /// No-op outside `test` and `harness` builds so snapshot prefixes are stripped from
    /// production binaries.
    #[cfg(not(any(test, feature = "harness")))]
    #[inline(always)]
    pub fn snapshot_prefix(self, _prefix: ui::SnapshotId, _parent: Option<ui::SnapshotId>) -> Self {
        self
    }

    pub fn on_event(
        mut self,
        handler: impl Fn(DesktopNotificationEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_event = Some(Rc::new(handler));
        self
    }
}

impl IntoElement for DesktopNotificationLayer {
    type Element = AnyElement;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self).into_any_element()
    }
}

impl RenderOnce for DesktopNotificationLayer {
    fn render(self, _window: &mut Window, _app: &mut App) -> impl IntoElement {
        if self.cards.is_empty() {
            return div().into_any_element();
        }

        let direction = self.direction;
        let on_event = self.on_event;

        let stack_height = self
            .cards
            .iter()
            .map(|c| c.layout.bottom_offset_px + c.layout.height_px)
            .fold(0.0_f32, f32::max);

        let mut stack = div()
            .id("desktop-notification-stack")
            .absolute()
            .bottom(px(DESKTOP_EDGE_OFFSET_PX))
            .inset_e(px(DESKTOP_EDGE_OFFSET_PX), direction)
            .w(px(DESKTOP_CARD_WIDTH_PX))
            .h(px(stack_height));

        if let Some(handler) = on_event.clone() {
            stack
                .interactivity()
                .on_hover(move |&hovered, window, app| {
                    handler(DesktopNotificationEvent::Hover(hovered), window, app);
                });
        }

        // Paint back-to-front so stack index 0 (newest) renders on top.
        for entry in self.cards.into_iter().rev() {
            #[cfg(any(test, feature = "harness"))]
            let (snapshot_id, snapshot_parent) = (
                self.snapshot_prefix.as_ref().zip(entry.active_index).map(
                    |(prefix, active_idx)| {
                        let prefix: ui::SharedString = prefix.clone().into();
                        match entry.key {
                            Some(key) => ui::snap_id!("{prefix}{key}"),
                            None => ui::snap_id!("{prefix}{active_idx}"),
                        }
                    },
                ),
                self.snapshot_parent.clone(),
            );
            #[cfg(not(any(test, feature = "harness")))]
            let (snapshot_id, snapshot_parent) = (None, None);
            let card = render_desktop_card(CardRenderParams {
                id: entry.id,
                notification: &entry.notification,
                palette: &self.palette,
                direction,
                accepts_input: entry.layout.accepts_input,
                snapshot_id,
                snapshot_parent,
                on_event: on_event.clone(),
            });
            let slot_child = if let Some(h) = entry.layout.collapsed_height_px {
                div()
                    .w_full()
                    .h(px(h))
                    .rounded(px(8.0))
                    .overflow_hidden()
                    .child(card)
                    .into_any_element()
            } else {
                card.into_any_element()
            };
            let slot = NotificationCardSlot {
                id: entry.id,
                layout: entry.layout,
                child: slot_child,
                on_event: on_event.clone(),
            };
            let positioned = div()
                .absolute()
                .bottom(px(entry.layout.bottom_offset_px - entry.layout.translate_y))
                .inset_s(px(0.0), direction)
                .w_full()
                .child(slot);
            stack = stack.child(positioned);
        }

        // Mount pointer capture whenever any card is rendered so same-frame down+up pairs never
        // miss MouseUp before a re-render.
        let swipe_capture = on_event.map(|handler| {
            let move_handler = handler.clone();
            let up_handler = handler;
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    let on_move = move_handler.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, app| {
                        if phase == DispatchPhase::Capture
                            && event.pressed_button == Some(MouseButton::Left)
                        {
                            on_move(
                                DesktopNotificationEvent::SwipeMove((
                                    event.position.x.into(),
                                    event.position.y.into(),
                                )),
                                window,
                                app,
                            );
                        }
                    });
                    let on_up = up_handler.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, app| {
                        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                            on_up(
                                DesktopNotificationEvent::SwipeEnd((
                                    event.position.x.into(),
                                    event.position.y.into(),
                                )),
                                window,
                                app,
                            );
                        }
                    });
                },
            )
            .absolute()
        });

        div()
            .absolute()
            .inset_0()
            .children(swipe_capture)
            .child(stack)
            .into_any_element()
    }
}

struct NotificationCardSlot {
    id: NotificationId,
    layout: DesktopNotificationCardLayout,
    child: AnyElement,
    on_event: Option<EventHandler>,
}

impl Element for NotificationCardSlot {
    type RequestLayoutState = ();
    type PrepaintState = ();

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
        (self.child.request_layout(window, app), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.child.prepaint(window, app);
        let height: f32 = bounds.size.height.into();
        if self.layout.collapsed_height_px.is_none()
            && height > 0.0
            && let Some(handler) = self.on_event.as_ref()
        {
            handler(
                DesktopNotificationEvent::MeasureHeight(self.id, height),
                window,
                app,
            );
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        let center_x: f32 = bounds.center().x.into();
        let bottom_y: f32 = (bounds.origin.y + bounds.size.height).into();
        let scale = self.layout.scale;
        let tx = self.layout.translate_x;

        let transform = if (scale - 1.0).abs() > 1e-4 {
            TransformationMatrix::unit()
                .translate(point(ScaledPixels(center_x + tx), ScaledPixels(bottom_y)))
                .scale(size_scale(scale))
                .translate(point(ScaledPixels(-center_x), ScaledPixels(-bottom_y)))
        } else if tx.abs() > 1e-4 {
            TransformationMatrix::unit().translate(point(ScaledPixels(tx), ScaledPixels(0.0)))
        } else {
            TransformationMatrix::unit()
        };

        let layer = TransformOpacityLayer {
            transform,
            opacity: self.layout.opacity,
            is_active: self.layout.opacity < 1.0 || transform != TransformationMatrix::unit(),
        };
        layer.paint(window, |window| self.child.paint(window, app));
    }
}

fn size_scale(scale: f32) -> ui::Size<f32> {
    ui::size(scale, scale)
}
