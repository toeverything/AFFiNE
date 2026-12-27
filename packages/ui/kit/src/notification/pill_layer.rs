//! Read-only overlay that paints a [`MobileNotificationState`]: the top pill and the detail
//! dialog.
//!
//! The layer never changes the state. The host steps the state at the start of its `render` and
//! handles the [`MobileNotificationEvent`] values that input sends.

use std::rc::Rc;

use ui::{
    AnyElement, App, Bounds, BoxShadow, CursorStyle, Direction, DispatchPhase, Element, ElementId,
    FontWeight, GlobalElementId, Hsla, InspectorElementId, InteractiveElement, IntoElement,
    LayoutId, MouseButton, MouseUpEvent, ParentElement, Pixels, RenderOnce,
    StatefulInteractiveElement, Styled, ViewElement, Window, div, px, svg,
};
use ui_tokens::icons::CLOSE;

use crate::{LogicalStyled, MotionPolicy};

use super::{
    MobileNotificationState, Notification, NotificationId, NotificationPalette,
    PILL_COLLAPSED_WIDTH_PX, PILL_TOP_OFFSET_PX, PressSource, card::tone_icon, slot::PaintSlot,
};

/// Height of the pill in pixels: one 22 px line, 10 px padding, and a 1 px border.
const PILL_HEIGHT_PX: f32 = 44.0;

/// Input sent by [`MobileNotificationLayer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MobileNotificationEvent {
    /// A press on the pill started.
    PressStart(PressSource),
    /// A mouse button went up anywhere (`Pointer`), or the touches ended (`Touch`).
    PressEnd(PressSource),
    OpenDetail(NotificationId),
    /// The close button or the mask of the detail dialog.
    CloseDetail,
    Action(NotificationId, &'static str),
}

/// Colors of the pill and its detail dialog.
#[derive(Clone, Debug)]
pub struct MobileNotificationPalette {
    /// Colors of the pill, shared with the desktop card.
    pub card: NotificationPalette,
    /// Surface of the detail dialog.
    pub panel: Hsla,
    pub panel_shadow: Vec<BoxShadow>,
    /// Backdrop behind the detail dialog.
    pub mask: Hsla,
    /// Surface and border of the action buttons of the detail dialog.
    pub button: Hsla,
    pub button_border: Hsla,
}

type EventHandler = Rc<dyn Fn(MobileNotificationEvent, &mut Window, &mut App)>;

struct PillPaint {
    id: NotificationId,
    notification: Notification,
    accepts_input: bool,
    opacity: f32,
    offset_fraction: f32,
    expand_progress: f32,
    scale: f32,
}

struct DetailPaint {
    id: NotificationId,
    notification: Notification,
    accepts_input: bool,
    progress: f32,
}

/// Overlay of the phone notification pill and its detail dialog.
pub struct MobileNotificationLayer {
    pills: Vec<PillPaint>,
    detail: Option<DetailPaint>,
    pressed_by: Option<PressSource>,
    palette: MobileNotificationPalette,
    direction: Direction,
    safe_top: f32,
    safe_bottom: f32,
    #[cfg(any(test, feature = "harness"))]
    snapshot: Option<(ui::SnapshotId, Option<ui::SnapshotId>)>,
    on_event: Option<EventHandler>,
}

impl MobileNotificationLayer {
    pub fn new(
        state: &MobileNotificationState,
        palette: MobileNotificationPalette,
        now_ms: f64,
        policy: MotionPolicy,
    ) -> Self {
        let pills = state
            .pills(now_ms, policy)
            .into_iter()
            .map(|pill| PillPaint {
                id: pill.id,
                notification: pill.notification.clone(),
                accepts_input: pill.accepts_input,
                opacity: pill.opacity,
                offset_fraction: pill.offset_fraction,
                expand_progress: pill.expand_progress,
                scale: pill.scale,
            })
            .collect();
        let detail = state.detail(now_ms).map(|detail| DetailPaint {
            id: detail.id,
            notification: detail.notification.clone(),
            accepts_input: detail.accepts_input,
            progress: detail.progress,
        });
        Self {
            pills,
            detail,
            pressed_by: state.pressed_by(),
            palette,
            direction: Direction::Ltr,
            safe_top: 0.0,
            safe_bottom: 0.0,
            #[cfg(any(test, feature = "harness"))]
            snapshot: None,
            on_event: None,
        }
    }

    pub fn direction(mut self, direction: Direction) -> Self {
        self.direction = direction;
        self
    }

    /// Top and bottom safe-area insets of the window in pixels.
    pub fn safe_area(mut self, top: f32, bottom: f32) -> Self {
        self.safe_top = top;
        self.safe_bottom = bottom;
        self
    }

    /// Prefix and parent of the harness snapshot IDs (for example `"shell.notify."`).
    ///
    /// Only the parts that take input register an ID: `<prefix>pill` for the front pill, and
    /// `<prefix>detail`, `<prefix>detail.close`, and `<prefix>detail.action.<key>` for an open
    /// dialog. A pill or a dialog that leaves registers none, so it never repeats the ID of the
    /// one that replaces it. Compiles to a no-op outside `test` and `harness` builds.
    #[cfg(any(test, feature = "harness"))]
    pub fn snapshot_prefix(
        mut self,
        prefix: ui::SnapshotId,
        parent: Option<ui::SnapshotId>,
    ) -> Self {
        self.snapshot = Some((prefix, parent));
        self
    }

    /// No-op outside `test` and `harness` builds so snapshot IDs stay out of shipping binaries.
    #[cfg(not(any(test, feature = "harness")))]
    #[inline(always)]
    pub fn snapshot_prefix(self, _prefix: ui::SnapshotId, _parent: Option<ui::SnapshotId>) -> Self {
        self
    }

    pub fn on_event(
        mut self,
        handler: impl Fn(MobileNotificationEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_event = Some(Rc::new(handler));
        self
    }

    /// Register the harness snapshot `<prefix><suffix>` on an element that takes input.
    #[cfg(any(test, feature = "harness"))]
    fn snap<E: InteractiveElement>(&self, element: E, suffix: impl FnOnce() -> String) -> E {
        match self.snapshot.as_ref() {
            Some((prefix, parent)) => {
                let prefix: ui::SharedString = prefix.clone().into();
                element.snapshot(ui::snap_id!("{prefix}{}", suffix()), parent.clone())
            }
            None => element,
        }
    }

    /// No-op outside `test` and `harness` builds; the suffix is never built.
    #[cfg(not(any(test, feature = "harness")))]
    #[inline(always)]
    fn snap<E>(&self, element: E, _suffix: impl FnOnce() -> String) -> E {
        element
    }
}

impl IntoElement for MobileNotificationLayer {
    type Element = AnyElement;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self).into_any_element()
    }
}

impl RenderOnce for MobileNotificationLayer {
    fn render(self, window: &mut Window, _app: &mut App) -> impl IntoElement {
        if self.pills.is_empty() && self.detail.is_none() {
            return div().into_any_element();
        }
        let viewport_width: f32 = window.viewport_size().width.into();
        let mut layer = div().absolute().inset_0();
        for pill in &self.pills {
            layer = layer.child(self.render_pill(pill, viewport_width));
        }
        if let Some(detail) = &self.detail {
            layer = layer.child(self.render_detail(detail));
        }
        layer.into_any_element()
    }
}

impl MobileNotificationLayer {
    fn render_pill(&self, pill: &PillPaint, viewport_width: f32) -> AnyElement {
        let card = &self.palette.card;
        let notification = &pill.notification;
        let icon_color = notification
            .icon_color
            .unwrap_or_else(|| card.icon_color(notification.tone));
        let max_width = PILL_COLLAPSED_WIDTH_PX
            + (viewport_width - PILL_COLLAPSED_WIDTH_PX).max(0.0) * pill.expand_progress;
        let mut surface = div()
            .id(ElementId::Name(
                format!("mobile-notify-pill-{}", pill.id.0).into(),
            ))
            .min_h(px(PILL_HEIGHT_PX))
            .rounded(px(22.0))
            .p(px(10.0))
            .bg(card.background)
            .text_color(card.foreground)
            .border_1()
            .border_color(card.border)
            .shadow(card.shadow.iter().cloned().collect())
            .flex()
            .items_center()
            .gap(px(8.0))
            .overflow_hidden()
            .children(notification.show_icon.then(|| {
                svg()
                    .data(tone_icon(notification.tone))
                    .size(px(24.0))
                    .flex_shrink(0.0)
                    .text_color(icon_color)
            }))
            .child(
                div()
                    .flex_shrink(0.0)
                    .whitespace_nowrap()
                    .text_size(px(17.0))
                    .line_height(px(22.0))
                    .font_weight(FontWeight::NORMAL)
                    .child(notification.title.clone()),
            );
        surface.style().max_size.width = Some(px(max_width).into());
        let handler = pill.accepts_input.then(|| self.on_event.clone()).flatten();
        let child = match handler {
            Some(handler) => {
                let id = pill.id;
                let press = handler.clone();
                let open = handler.clone();
                let surface = self
                    .snap(surface, || "pill".into())
                    .snapshot_text(notification.title.clone())
                    .occlude()
                    .cursor(CursorStyle::PointingHand)
                    .on_mouse_down(MouseButton::Left, move |_, window, app| {
                        if !window.is_window_active() {
                            return;
                        }
                        press(
                            MobileNotificationEvent::PressStart(PressSource::Pointer),
                            window,
                            app,
                        );
                    })
                    .on_click(move |_, window, app| {
                        open(MobileNotificationEvent::OpenDetail(id), window, app);
                    });
                PressTracker {
                    pressed_by: self.pressed_by,
                    handler,
                    child: surface.into_any_element(),
                }
                .into_any_element()
            }
            None => surface.into_any_element(),
        };
        // The pill slides through layout, not through the paint transformation, so the clip of
        // its `overflow: hidden` moves with its content.
        div()
            .absolute()
            .top(px(self.safe_top
                + PILL_TOP_OFFSET_PX
                + pill.offset_fraction * PILL_HEIGHT_PX))
            .inset_s(px(0.0), self.direction)
            .inset_e(px(0.0), self.direction)
            .flex()
            .justify_center()
            .child(PaintSlot {
                offset_fraction: 0.0,
                opacity: pill.opacity,
                scale: pill.scale,
                child,
            })
            .into_any_element()
    }

    fn render_detail(&self, detail: &DetailPaint) -> AnyElement {
        let palette = &self.palette;
        let card = &palette.card;
        let direction = self.direction;
        let notification = &detail.notification;
        let id = detail.id;
        let handler = detail
            .accepts_input
            .then(|| self.on_event.clone())
            .flatten();
        let icon_color = notification
            .icon_color
            .unwrap_or_else(|| card.icon_color(notification.tone));

        let mut close = div()
            .id("mobile-notify-detail-close")
            .size(px(24.0))
            .flex_shrink(0.0)
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .data(CLOSE.svg.as_bytes())
                    .size(px(20.0))
                    .text_color(card.close_icon),
            );
        if let Some(handler) = handler.clone() {
            close = self
                .snap(close, || "detail.close".into())
                .on_click(move |_, window, app| {
                    handler(MobileNotificationEvent::CloseDetail, window, app);
                });
        }
        let header = div()
            .px(px(20.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .children(notification.show_icon.then(|| {
                svg()
                    .data(tone_icon(notification.tone))
                    .size(px(24.0))
                    .flex_shrink(0.0)
                    .text_color(icon_color)
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(17.0))
                    .line_height(px(22.0))
                    .child(notification.title.clone()),
            )
            .child(close);
        let message = notification.message.clone().map(|message| {
            div()
                .px(px(20.0))
                .mt(px(8.0))
                .text_size(px(15.0))
                .line_height(px(24.0))
                .child(message)
        });
        let actions = notification.actions.iter().map(|action| {
            let key = action.key;
            let mut button = div()
                .id(ElementId::Name(
                    format!("mobile-notify-action-{}-{key}", id.0).into(),
                ))
                .h(px(36.0))
                .px(px(12.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.button_border)
                .bg(palette.button)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .child(action.label.clone());
            if let Some(handler) = handler.clone() {
                button = self
                    .snap(button, || format!("detail.action.{key}"))
                    .on_click(move |_, window, app| {
                        handler(MobileNotificationEvent::Action(id, key), window, app);
                    });
            }
            button
        });
        let mut panel = div()
            .id("mobile-notify-detail")
            .w_full()
            .min_h(px(60.0))
            .py(px(12.0))
            .rounded(px(12.0))
            .bg(palette.panel)
            .shadow(palette.panel_shadow.iter().cloned().collect())
            .text_color(card.foreground)
            .occlude()
            .child(header)
            .children(message)
            .children((!notification.actions.is_empty()).then(|| {
                // An intended touch layout: the bare column of `0.27.5` puts the buttons against
                // the edges of the dialog and the text.
                div()
                    .px(px(20.0))
                    .mt(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .children(actions)
            }));
        if detail.accepts_input {
            panel = self
                .snap(panel, || "detail".into())
                .snapshot_text(notification.title.clone());
        }

        // The mask takes every press while the dialog is mounted, also while it closes.
        let mut mask = div()
            .id("mobile-notify-detail-mask")
            .absolute()
            .inset_0()
            .bg(palette.mask)
            .opacity(detail.progress)
            .occlude();
        if let Some(handler) = handler {
            mask = mask.on_click(move |_, window, app| {
                handler(MobileNotificationEvent::CloseDetail, window, app);
            });
        }
        div()
            .absolute()
            .inset_0()
            .child(mask)
            .child(
                div()
                    .absolute()
                    .bottom(px(self.safe_bottom))
                    .inset_s(px(10.0), direction)
                    .inset_e(px(10.0), direction)
                    .child(PaintSlot {
                        offset_fraction: 1.0 - detail.progress,
                        opacity: 1.0,
                        scale: 1.0,
                        child: panel.into_any_element(),
                    }),
            )
            .into_any_element()
    }
}

/// Tracks a press on the front pill that the pointer events of the pill do not end.
///
/// A mouse button that goes up anywhere ends a pointer press, also when the pointer left the
/// pill before the release. A touch that starts on the pill presses it until the touch count of
/// the window is zero again (the touches ended or the system cancelled them); the window paints
/// again at each change of that count. A window without the focus starts no press.
struct PressTracker {
    pressed_by: Option<PressSource>,
    handler: EventHandler,
    child: AnyElement,
}

impl Element for PressTracker {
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
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.child.prepaint(window, app);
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
        self.child.paint(window, app);
        // The window reports the count of touches and the last pointer position, which a touch
        // moves too.
        let touches = window.active_touch_count();
        match self.pressed_by {
            None if window.is_window_active()
                && touches > 0
                && bounds.contains(&window.mouse_position()) =>
            {
                (self.handler)(
                    MobileNotificationEvent::PressStart(PressSource::Touch),
                    window,
                    app,
                );
            }
            Some(PressSource::Touch) if touches == 0 => {
                (self.handler)(
                    MobileNotificationEvent::PressEnd(PressSource::Touch),
                    window,
                    app,
                );
            }
            _ => {}
        }
        // Listen at every frame, so a press that starts and ends between two frames still ends.
        let handler = self.handler.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, app| {
            if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                handler(
                    MobileNotificationEvent::PressEnd(PressSource::Pointer),
                    window,
                    app,
                );
            }
        });
    }
}
