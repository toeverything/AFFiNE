//! Div is the central, reusable element that most GPUI trees will be built from.
//! It functions as a container for other elements, and provides a number of
//! useful features for laying out and styling its children as well as binding
//! mouse events and action handlers. It is meant to be similar to the HTML `<div>`
//! element, but for GPUI.
//!
//! # Build your own div
//!
//! GPUI does not directly provide APIs for stateful, multi step events like `click`
//! and `drag`. We want GPUI users to be able to build their own abstractions for
//! their own needs. However, as a UI framework, we're also obliged to provide some
//! building blocks to make the process of building your own elements easier.
//! For this we have the [`Interactivity`] and the [`StyleRefinement`] structs, as well
//! as several associated traits. Together, these provide the full suite of Dom-like events
//! and Tailwind-like styling that you can use to build your own custom elements. Div is
//! constructed by combining these two systems into an all-in-one element.

use crate::InspectorElementId;
use crate::collections::HashMap;
use crate::gpui_util::ResultExt;
use crate::refineable::Refineable;
use crate::{
    Action, AnyDrag, AnyElement, AnyTooltip, AnyView, App, Bounds, ClickEvent, DispatchPhase,
    Display, Element, ElementId, Entity, EntityId, ExternalDragPayload, ExternalDragPayloadSource,
    FileDropEvent, FocusHandle, Global, GlobalElementId, Hitbox, HitboxBehavior, HitboxId,
    HoverWatchTarget, IsZero, KeyContext, KeyDownEvent, KeyUpEvent, KeyboardButton,
    KeyboardClickEvent, LayoutId, ModifiersChangedEvent, MouseButton, MouseClickEvent,
    MouseDownEvent, MouseExitEvent, MouseMoveEvent, MousePressureEvent, MouseUpEvent, Overflow,
    ParentElement, PinchEvent, Pixels, Point, Render, ScrollEvent, SharedString, Size, Style,
    StyleRefinement, Styled, Task, TooltipId, TouchPhase, Visibility, Window, WindowControlArea,
    point, px, size,
};
use smallvec::SmallVec;
use std::{
    any::{Any, TypeId},
    cell::{Cell, RefCell},
    cmp::Ordering,
    fmt::Debug,
    marker::PhantomData,
    mem,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

type StackSafe<T> = T;

const DRAG_THRESHOLD: f64 = 2.;
const DEFAULT_TOOLTIP_SHOW_DELAY: Duration = Duration::from_millis(500);
const HOVERABLE_TOOLTIP_HIDE_DELAY: Duration = Duration::from_millis(500);

/// The styling information for a given group.
pub struct GroupStyle {
    /// The identifier for this group.
    pub group: SharedString,

    /// The specific style refinement that this group would apply
    /// to its children.
    pub style: StyleRefinement,
}

/// An event for when a drag is moving over this element, with the given state type.
pub struct DragMoveEvent<T> {
    /// The mouse move event that triggered this drag move event.
    pub event: MouseMoveEvent,

    /// The bounds of this element.
    pub bounds: Bounds<Pixels>,
    drag: PhantomData<T>,
    dragged_item: Arc<dyn Any>,
}

impl<T: 'static> DragMoveEvent<T> {
    /// Returns the drag state for this event.
    pub fn drag<'b>(&self, cx: &'b App) -> &'b T {
        cx.active_drag
            .as_ref()
            .and_then(|drag| drag.value.downcast_ref::<T>())
            .expect("DragMoveEvent is only valid when the stored active drag is of the same type.")
    }

    /// An item that is about to be dropped.
    pub fn dragged_item(&self) -> &dyn Any {
        self.dragged_item.as_ref()
    }
}

macro_rules! interactivity_listeners {
    ($(
        $(#[$meta:meta])*
        $name:ident($ev:ty $(, $arg:ident : $arg_ty:ty)?) => |$l:ident| $field:ident.push($val:expr);
    )*) => {
        $(
            $(#[$meta])*
            pub fn $name(
                &mut self,
                $($arg: $arg_ty,)?
                listener: impl Fn(&$ev, &mut Window, &mut App) + 'static,
            ) {
                let $l = Box::new(listener);
                self.$field.push($val);
            }
        )*
    };
}

macro_rules! forward_interactive_listeners {
    ($(
        $(#[$meta:meta])*
        $name:ident $(<$gen:ident : $bound:tt>)? ($ev:ty $(, $arg:ident : $arg_ty:ty)?);
    )*) => {
        $(
            $(#[$meta])*
            fn $name $(<$gen: $bound>)? (
                mut self,
                $($arg: $arg_ty,)?
                listener: impl Fn(&$ev, &mut Window, &mut App) + 'static,
            ) -> Self {
                self.interactivity().$name($($arg,)? listener);
                self
            }
        )*
    };
}

macro_rules! forward_interactive_styles {
    ($(
        $(#[$meta:meta])*
        $name:ident => $field:ident;
    )*) => {
        $(
            $(#[$meta])*
            fn $name(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self
            where
                Self: Sized,
            {
                apply_style_once(&mut self.interactivity().$field, f);
                self
            }
        )*
    };
}

impl Interactivity {
    /// Create an `Interactivity`, capturing the caller location in debug mode.

    /// Create an `Interactivity`, capturing the caller location in debug mode.
    pub fn new() -> Interactivity {
        Interactivity::default()
    }

    /// Gets the source location of construction. Returns `None` when not in debug mode.
    pub fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    interactivity_listeners! {
    /// Bind the given callback to the mouse down event for the given mouse button, during the bubble phase.
    /// The imperative API equivalent of [`InteractiveElement::on_mouse_down`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to the view state from this callback.
        on_mouse_down(MouseDownEvent, button: MouseButton) =>
            |l| mouse_listeners.push(MouseListener::Down(MouseButtonFilter::Bubble(Some(button)), l));

    /// Bind the given callback to the mouse down event for any button, during the capture phase.
    /// The imperative API equivalent of [`InteractiveElement::capture_any_mouse_down`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_any_mouse_down(MouseDownEvent) =>
            |l| mouse_listeners.push(MouseListener::Down(MouseButtonFilter::Capture(None), l));

    /// Bind the given callback to the mouse down event for any button, during the bubble phase.
    /// The imperative API equivalent of [`InteractiveElement::on_any_mouse_down`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_any_mouse_down(MouseDownEvent) =>
            |l| mouse_listeners.push(MouseListener::Down(MouseButtonFilter::Bubble(None), l));

    /// Bind the given callback to the mouse pressure event, during the bubble phase
    /// the imperative API equivalent to [`InteractiveElement::on_mouse_pressure`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_pressure(MousePressureEvent) =>
            |l| mouse_listeners.push(MouseListener::Pressure(DispatchPhase::Bubble, l));

    /// Bind the given callback to the mouse pressure event, during the capture phase
    /// the imperative API equivalent to [`InteractiveElement::on_mouse_pressure`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_mouse_pressure(MousePressureEvent) =>
            |l| mouse_listeners.push(MouseListener::Pressure(DispatchPhase::Capture, l));

    /// Bind the given callback to the mouse up event for the given button, during the bubble phase.
    /// The imperative API equivalent to [`InteractiveElement::on_mouse_up`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_up(MouseUpEvent, button: MouseButton) =>
            |l| mouse_listeners.push(MouseListener::Up(MouseButtonFilter::Bubble(Some(button)), l));

    /// Bind the given callback to the mouse up event for any button, during the capture phase.
    /// The imperative API equivalent to [`InteractiveElement::capture_any_mouse_up`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_any_mouse_up(MouseUpEvent) =>
            |l| mouse_listeners.push(MouseListener::Up(MouseButtonFilter::Capture(None), l));

    /// Bind the given callback to the mouse up event for any button, during the bubble phase.
    /// The imperative API equivalent to [`Interactivity::on_any_mouse_up`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_any_mouse_up(MouseUpEvent) =>
            |l| mouse_listeners.push(MouseListener::Up(MouseButtonFilter::Bubble(None), l));

    /// Bind the given callback to the mouse down event, on any button, during the capture phase,
    /// when the mouse is outside of the bounds of this element.
    /// The imperative API equivalent to [`InteractiveElement::on_mouse_down_out`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_down_out(MouseDownEvent) =>
            |l| mouse_listeners.push(MouseListener::Down(MouseButtonFilter::DownOut, l));

    /// Bind the given callback to the mouse up event, for the given button, during the capture phase,
    /// when the mouse is outside of the bounds of this element.
    /// The imperative API equivalent to [`InteractiveElement::on_mouse_up_out`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_up_out(MouseUpEvent, button: MouseButton) =>
            |l| mouse_listeners.push(MouseListener::Up(MouseButtonFilter::UpOut(button), l));

    /// Bind the given callback to the mouse move event, during the bubble phase.
    /// The imperative API equivalent to [`InteractiveElement::on_mouse_move`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_move(MouseMoveEvent) =>
            |l| mouse_listeners.push(MouseListener::Move(l));

    /// Bind the given callback to the mouse exit event, during the bubble phase.
    /// The imperative API equivalent to [`InteractiveElement::on_mouse_exit`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_exit(MouseExitEvent) =>
            |l| mouse_listeners.push(MouseListener::Exit(l));

    /// Bind the given callback to [`FileDropEvent::Exited`] when a platform file drag
    /// leaves this element's window while the element is hovered.
    ///
    /// This is a window-local exit event, not notification that the platform drag session ended.
    /// The imperative API equivalent to [`InteractiveElement::on_file_drop_exit`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_file_drop_exit(FileDropEvent) =>
            |l| mouse_listeners.push(MouseListener::FileDropExit(l));
    }

    /// Bind the given callback to the mouse drag event of the given type. Note that this
    /// will be called for all move events, inside or outside of this element, as long as the
    /// drag was started with this element under the mouse. Useful for implementing draggable
    /// UIs that don't conform to a drag and drop style interaction, like resizing.
    /// The imperative API equivalent to [`InteractiveElement::on_drag_move`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
    pub fn on_drag_move<T>(
        &mut self,
        listener: impl Fn(&DragMoveEvent<T>, &mut Window, &mut App) + 'static,
    ) where
        T: 'static,
    {
        self.mouse_listeners.push(MouseListener::DragMove(
            TypeId::of::<T>(),
            Box::new(move |event, hitbox, dragged_item, window, cx| {
                (listener)(
                    &DragMoveEvent {
                        event: event.clone(),
                        bounds: hitbox.bounds,
                        drag: PhantomData,
                        dragged_item: Arc::clone(dragged_item),
                    },
                    window,
                    cx,
                );
            }),
        ));
    }

    interactivity_listeners! {
    /// Bind the given callback to scroll events during the bubble phase.
    /// The imperative API equivalent to [`InteractiveElement::on_scroll`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_scroll(ScrollEvent) =>
            |l| mouse_listeners.push(MouseListener::Scroll(l));

    /// Bind the given callback to pinch gesture events during the bubble phase.
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_pinch(PinchEvent) =>
            |l| mouse_listeners.push(MouseListener::Pinch(DispatchPhase::Bubble, l));

    /// Bind the given callback to pinch gesture events during the capture phase.
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_pinch(PinchEvent) =>
            |l| mouse_listeners.push(MouseListener::Pinch(DispatchPhase::Capture, l));
    }

    /// Bind the given callback to an action dispatch during the capture phase.
    /// The imperative API equivalent to [`InteractiveElement::capture_action`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
    pub fn capture_action<A: Action>(
        &mut self,
        listener: impl Fn(&A, &mut Window, &mut App) + 'static,
    ) {
        self.action_listeners.push((
            TypeId::of::<A>(),
            Box::new(move |action, phase, window, cx| {
                let action = action.downcast_ref().unwrap();
                if phase == DispatchPhase::Capture {
                    (listener)(action, window, cx)
                } else {
                    cx.propagate();
                }
            }),
        ));
    }

    /// Bind the given callback to an action dispatch during the bubble phase.
    /// The imperative API equivalent to [`InteractiveElement::on_action`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
    #[track_caller]
    #[inline(always)]
    pub fn on_action<A: Action>(&mut self, listener: impl Fn(&A, &mut Window, &mut App) + 'static) {
        self.action_listeners.push((
            TypeId::of::<A>(),
            Box::new(move |action, phase, window, cx| {
                let action = action.downcast_ref().unwrap();
                if phase == DispatchPhase::Bubble {
                    (listener)(action, window, cx)
                }
            }),
        ));
    }

    /// Bind the given callback to an action dispatch, based on a dynamic action parameter
    /// instead of a type parameter. Useful for component libraries that want to expose
    /// action bindings to their users.
    /// The imperative API equivalent to [`InteractiveElement::on_boxed_action`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
    pub fn on_boxed_action(
        &mut self,
        action: &dyn Action,
        listener: impl Fn(&dyn Action, &mut Window, &mut App) + 'static,
    ) {
        let action = action.boxed_clone();
        self.action_listeners.push((
            (*action).type_id(),
            Box::new(move |_, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    (listener)(&*action, window, cx)
                }
            }),
        ));
    }

    interactivity_listeners! {
    /// Bind the given callback to key down events during the bubble phase.
    /// The imperative API equivalent to [`InteractiveElement::on_key_down`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_key_down(KeyDownEvent) =>
            |l| key_down_listeners.push((DispatchPhase::Bubble, l));

    /// Bind the given callback to key down events during the capture phase.
    /// The imperative API equivalent to [`InteractiveElement::capture_key_down`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_key_down(KeyDownEvent) =>
            |l| key_down_listeners.push((DispatchPhase::Capture, l));

    /// Bind the given callback to key up events during the bubble phase.
    /// The imperative API equivalent to [`InteractiveElement::on_key_up`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_key_up(KeyUpEvent) =>
            |l| key_up_listeners.push((DispatchPhase::Bubble, l));

    /// Bind the given callback to key up events during the capture phase.
    /// The imperative API equivalent to [`InteractiveElement::on_key_up`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_key_up(KeyUpEvent) =>
            |l| key_up_listeners.push((DispatchPhase::Capture, l));

    /// Bind the given callback to modifiers changing events.
    /// The imperative API equivalent to [`InteractiveElement::on_modifiers_changed`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_modifiers_changed(ModifiersChangedEvent) =>
            |l| modifiers_changed_listeners.push(l);
    }

    /// Bind the given callback to drop events of the given type, whether or not the drag started on this element.
    /// The imperative API equivalent to [`InteractiveElement::on_drop`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
    pub fn on_drop<T: 'static>(&mut self, listener: impl Fn(&T, &mut Window, &mut App) + 'static) {
        self.drop_listeners.push((
            TypeId::of::<T>(),
            Box::new(move |dragged_value, window, cx| {
                listener(dragged_value.downcast_ref().unwrap(), window, cx);
            }),
        ));
    }

    /// Use the given predicate to determine whether or not a drop event should be dispatched to this element.
    /// The imperative API equivalent to [`InteractiveElement::can_drop`].
    pub fn can_drop(
        &mut self,
        predicate: impl Fn(&dyn Any, &mut Window, &mut App) -> bool + 'static,
    ) {
        self.can_drop_predicate = crate::fast::interactivity::rare(Box::new(predicate));
    }

    /// Bind the given callback to click events of this element.
    /// The imperative API equivalent to [`StatefulInteractiveElement::on_click`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
    #[inline(always)]
    pub fn on_click(&mut self, listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static)
    where
        Self: Sized,
    {
        self.push_click_listener(Rc::new(listener));
    }

    /// Bind the given callback to non-primary click events of this element.
    /// The imperative API equivalent to [`StatefulInteractiveElement::on_aux_click`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
    pub fn on_aux_click(&mut self, listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static)
    where
        Self: Sized,
    {
        self.aux_click_listeners.push(Rc::new(listener));
    }

    /// On drag initiation, this callback will be used to create a new view to render the dragged value for a
    /// drag and drop operation. This API should also be used as the equivalent of 'on drag start' with
    /// the [`Self::on_drag_move`] API.
    /// The imperative API equivalent to [`StatefulInteractiveElement::on_drag`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
    pub fn on_drag<T, W>(
        &mut self,
        value: T,
        constructor: impl Fn(&T, Point<Pixels>, &mut Window, &mut App) -> Entity<W> + 'static,
    ) where
        Self: Sized,
        T: 'static,
        W: 'static + Render,
    {
        debug_assert!(
            self.drag_listener.is_none(),
            "calling on_drag more than once on the same element is not supported"
        );
        self.drag_listener = crate::fast::interactivity::rare(DragListener {
            value: Arc::new(value),
            render: Box::new(move |value, offset, window, cx| {
                constructor(value.downcast_ref().unwrap(), offset, window, cx).into()
            }),
            external_payload: None,
        });
    }

    /// Registers a callback resolving a payload to offer the platform if a drag started by this
    /// element leaves the window. It is invoked at most once per drag gesture, when the pointer
    /// exits the viewport. Must be called after [`Self::on_drag`], with the same dragged value
    /// type `T`.
    pub fn external_drag_payload<T>(
        &mut self,
        resolver: impl Fn(&T, &mut Window, &mut App) -> Option<ExternalDragPayload> + 'static,
    ) where
        Self: Sized,
        T: 'static,
    {
        let Some(drag_listener) = self.drag_listener.as_mut() else {
            debug_assert!(false, "external_drag_payload must be called after on_drag");
            return;
        };
        debug_assert!(
            drag_listener.value.as_ref().type_id() == TypeId::of::<T>(),
            "external_drag_payload must use the same dragged value type as on_drag"
        );
        debug_assert!(
            drag_listener.external_payload.is_none(),
            "calling external_drag_payload more than once on the same element is not supported"
        );
        drag_listener.external_payload = Some(Box::new(move |value, window, cx| {
            resolver(value.downcast_ref::<T>()?, window, cx)
        }));
    }

    /// Bind the given callback on the hover start and end events of this element. Note that the boolean
    /// passed to the callback is true when the hover starts and false when it ends.
    /// Transitions caused by layout changes under a stationary mouse also invoke the callback.
    ///
    /// By default, keyboard input suppresses hover until the next mouse move, mouse down, or touch. Set
    /// [`HoverListenerMode::InputModalityIndependent`] with [`Self::hover_listener_mode`] to
    /// continue hit-testing hover after keyboard input.
    /// The imperative API equivalent to [`StatefulInteractiveElement::on_hover`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
    pub fn on_hover(&mut self, listener: impl Fn(&bool, &mut Window, &mut App) + 'static)
    where
        Self: Sized,
    {
        debug_assert!(
            self.hover_listener.is_none(),
            "calling on_hover more than once on the same element is not supported"
        );
        self.hover_listener = crate::fast::interactivity::rare(Box::new(listener));
    }

    /// Sets how [`Self::on_hover`] responds to key presses while the mouse is stationary.
    /// This affects only the hover listener, not hover styles or tooltips. The imperative API
    /// equivalent to [`StatefulInteractiveElement::hover_listener_mode`].
    pub fn hover_listener_mode(&mut self, mode: HoverListenerMode)
    where
        Self: Sized,
    {
        self.hover_listener_mode = mode;
    }

    /// Constructs a tooltip when the element is hovered or long-pressed.
    /// The imperative API equivalent to [`StatefulInteractiveElement::tooltip`].
    pub fn tooltip(&mut self, build_tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static)
    where
        Self: Sized,
    {
        self.set_tooltip_builder(build_tooltip, false);
    }

    /// Constructs a tooltip when the element is hovered or long-pressed.
    /// The tooltip itself is also hoverable and won't disappear when the user moves the mouse into
    /// the tooltip. The imperative API equivalent to [`StatefulInteractiveElement::hoverable_tooltip`].
    pub fn hoverable_tooltip(
        &mut self,
        build_tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
    ) where
        Self: Sized,
    {
        self.set_tooltip_builder(build_tooltip, true);
    }

    fn set_tooltip_builder(
        &mut self,
        build_tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
        hoverable: bool,
    ) {
        debug_assert!(
            self.tooltip_builder.is_none(),
            "calling tooltip more than once on the same element is not supported"
        );
        self.tooltip_builder = crate::fast::interactivity::rare(TooltipBuilder {
            build: Rc::new(build_tooltip),
            hoverable,
        });
    }

    /// Sets the delay before this element's tooltip is shown on hover.
    ///
    /// Touch long presses show the tooltip immediately once the gesture is recognized.
    /// The imperative API equivalent to [`StatefulInteractiveElement::tooltip_show_delay`].
    pub fn tooltip_show_delay(&mut self, delay: Duration) {
        self.tooltip_show_delay = Some(delay);
    }

    /// Block the mouse from all interactions with elements behind this element's hitbox. Typically
    /// `block_mouse_except_scroll` should be preferred.
    ///
    /// The imperative API equivalent to [`InteractiveElement::occlude`]
    pub fn occlude_mouse(&mut self) {
        self.hitbox_behavior = HitboxBehavior::BlockMouse;
    }

    /// Set the bounds of this element as a window control area for the platform window.
    /// The imperative API equivalent to [`InteractiveElement::window_control_area`]
    pub fn window_control_area(&mut self, area: WindowControlArea) {
        self.window_control = Some(area);
    }

    /// Block non-scroll mouse interactions with elements behind this element's hitbox.
    /// The imperative API equivalent to [`InteractiveElement::block_mouse_except_scroll`].
    ///
    /// See [`Hitbox::is_hovered`] for details.
    pub fn block_mouse_except_scroll(&mut self) {
        self.hitbox_behavior = HitboxBehavior::BlockMouseExceptScroll;
    }

    fn has_scroll_listeners(&self) -> bool {
        self.mouse_listeners
            .iter()
            .any(|l| matches!(l, MouseListener::Scroll(_)))
    }
}

/// A trait for elements that want to use the standard GPUI event handlers that don't
/// require any state.
#[inline(always)]
fn apply_style_once(
    slot: &mut Option<ArenaOrHeap<StyleRefinement>>,
    f: impl FnOnce(StyleRefinement) -> StyleRefinement,
) {
    let mut f = Some(f);
    let mut apply = |style: StyleRefinement| match f.take() {
        Some(f) => f(style),
        None => style,
    };
    Interactivity::set_arena_style(slot, &mut apply);
}

pub trait InteractiveElement: Sized {
    /// Retrieve the interactivity state associated with this element
    fn interactivity(&mut self) -> &mut Interactivity;

    /// Assign this element to a group of elements that can be styled together
    fn group(mut self, group: impl Into<SharedString>) -> Self {
        self.interactivity().group = Some(group.into());
        self
    }

    /// Assign this element an ID, so that it can be used with interactivity
    fn id(mut self, id: impl Into<ElementId>) -> Stateful<Self> {
        self.interactivity().set_id(id.into());

        Stateful { element: self }
    }

    /// Track the focus state of the given focus handle on this element.
    /// If the focus handle is focused by the application, this element will
    /// apply its focused styles.
    fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.interactivity().focusable = true;
        self.interactivity().tracked_focus_handle = Some(focus_handle.clone());
        self
    }

    /// Set whether this element is a tab stop.
    ///
    /// When false, the element remains in tab-index order but cannot be reached via keyboard navigation.
    /// Useful for container elements: focus the container, then call `window.focus_next(cx)` to focus
    /// the first tab stop inside it while having the container element itself be unreachable via the keyboard.
    /// Should only be used with `tab_index`.
    fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.interactivity().tab_stop = tab_stop;
        self
    }

    /// Set index of the tab stop order, and set this node as a tab stop.
    /// This will default the element to being a tab stop. See [`Self::tab_stop`] for more information.
    /// This should only be used in conjunction with `tab_group`
    /// in order to not interfere with the tab index of other elements.
    fn tab_index(mut self, index: isize) -> Self {
        self.interactivity().focusable = true;
        self.interactivity().tab_index = Some(index);
        self.interactivity().tab_stop = true;
        self
    }

    /// Designate this div as a "tab group". Tab groups have their own location in the tab-index order,
    /// but for children of the tab group, the tab index is reset to 0. This can be useful for swapping
    /// the order of tab stops within the group, without having to renumber all the tab stops in the whole
    /// application.
    fn tab_group(mut self) -> Self {
        self.interactivity().tab_group = true;
        if self.interactivity().tab_index.is_none() {
            self.interactivity().tab_index = Some(0);
        }
        self
    }

    /// Set the keymap context for this element. This will be used to determine
    /// which action to dispatch from the keymap.
    fn key_context<C, E>(mut self, key_context: C) -> Self
    where
        C: TryInto<KeyContext, Error = E>,
        E: std::fmt::Display,
    {
        if let Some(key_context) = key_context.try_into().log_err() {
            self.interactivity().key_context = Some(key_context);
        }
        self
    }

    /// Apply the given style to this element when the mouse hovers over it
    fn hover(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        debug_assert!(
            self.interactivity().hover_style.is_none(),
            "hover style already set"
        );
        apply_style_once(&mut self.interactivity().hover_style, f);
        self
    }

    /// Apply the given style to this element when the mouse hovers over a group member
    fn group_hover(
        mut self,
        group_name: impl Into<SharedString>,
        f: impl FnOnce(StyleRefinement) -> StyleRefinement,
    ) -> Self {
        let mut f = Some(f);
        let mut apply = |style: StyleRefinement| match f.take() {
            Some(f) => f(style),
            None => style,
        };
        self.interactivity()
            .set_group_hover_style(group_name.into(), &mut apply);
        self
    }

    forward_interactive_listeners! {
    /// Bind the given callback to the mouse down event for the given mouse button.
    /// The fluent API equivalent to [`Interactivity::on_mouse_down`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to the view state from this callback.
        #[inline(always)]
        on_mouse_down(MouseDownEvent, button: MouseButton);
    }

    /// Marks this element for deterministic post-layout snapshot recording under `harness`.
    /// Captures the caller's `file:line` via `#[track_caller]`. Compiles to a no-op otherwise.
    #[cfg(any(test, feature = "harness"))]
    #[track_caller]
    fn snapshot(mut self, id: crate::SnapshotId, parent_id: Option<crate::SnapshotId>) -> Self {
        let loc = core::panic::Location::caller();
        self.interactivity().snapshot_spec = Some(Box::new(crate::harness::SnapshotSpec {
            id: id.into(),
            parent_id: parent_id.map(SharedString::from),
            callsite: loc,
            focused: false,
            text: None,
        }));
        self
    }

    #[cfg(not(any(test, feature = "harness")))]
    #[inline(always)]
    fn snapshot(self, _id: crate::SnapshotId, _parent_id: Option<crate::SnapshotId>) -> Self {
        self
    }

    /// Keys the snapshots of this element and its descendants inside the surface `segment` (see
    /// [`Window::with_snapshot_surface`]). Compiles to a no-op otherwise.
    #[cfg(any(test, feature = "harness"))]
    fn snapshot_surface(mut self, segment: crate::SnapshotId) -> Self {
        self.interactivity().snapshot_surface = crate::harness::surface_slot(segment, None);
        self
    }

    #[cfg(not(any(test, feature = "harness")))]
    #[inline(always)]
    fn snapshot_surface(self, _segment: crate::SnapshotId) -> Self {
        self
    }

    /// Like [`Self::snapshot_surface`] for an overlay that the surface key `owner` opened.
    #[cfg(any(test, feature = "harness"))]
    fn snapshot_overlay(
        mut self,
        kind: crate::SnapshotId,
        owner: Option<crate::SnapshotId>,
    ) -> Self {
        self.interactivity().snapshot_surface =
            crate::harness::surface_slot(kind, Some(owner.map(SharedString::from)));
        self
    }

    #[cfg(not(any(test, feature = "harness")))]
    #[inline(always)]
    fn snapshot_overlay(self, _kind: crate::SnapshotId, _owner: Option<crate::SnapshotId>) -> Self {
        self
    }

    /// Records the current `offset` and the `max` offset of an `on_scroll`
    /// container under `harness`, so the frame audit can reach its content.
    /// An axis counts only while the element has scroll listeners and does
    /// not let that axis overflow visibly. Compiles to a no-op otherwise.
    #[cfg(any(test, feature = "harness"))]
    fn snapshot_scroll_range(mut self, offset: Point<Pixels>, max: Point<Pixels>) -> Self {
        self.interactivity().custom_scroll = Some((offset, max));
        self
    }

    #[cfg(not(any(test, feature = "harness")))]
    #[inline(always)]
    fn snapshot_scroll_range(self, _offset: Point<Pixels>, _max: Point<Pixels>) -> Self {
        self
    }

    /// Marks the element snapshot's logical focus flag under `harness`. Compiles to a no-op otherwise.
    #[cfg(any(test, feature = "harness"))]
    fn snapshot_focused(mut self, focused: bool) -> Self {
        if let Some(spec) = self.interactivity().snapshot_spec.as_mut() {
            spec.focused = focused;
        }
        self
    }

    #[cfg(not(any(test, feature = "harness")))]
    #[inline(always)]
    fn snapshot_focused(self, _focused: bool) -> Self {
        self
    }

    /// Attaches semantic text metadata to the element snapshot under `harness`. Compiles to a no-op otherwise.
    #[cfg(any(test, feature = "harness"))]
    fn snapshot_text(mut self, text: impl Into<SharedString>) -> Self {
        if let Some(spec) = self.interactivity().snapshot_spec.as_mut() {
            spec.text = Some(text.into());
        }
        self
    }

    #[cfg(not(any(test, feature = "harness")))]
    #[inline(always)]
    fn snapshot_text(self, _text: impl Into<SharedString>) -> Self {
        self
    }

    forward_interactive_listeners! {
    /// Bind the given callback to the mouse down event for any button, during the capture phase.
    /// The fluent API equivalent to [`Interactivity::capture_any_mouse_down`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_any_mouse_down(MouseDownEvent);

    /// Bind the given callback to the mouse down event for any button, during the capture phase.
    /// The fluent API equivalent to [`Interactivity::on_any_mouse_down`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_any_mouse_down(MouseDownEvent);

    /// Bind the given callback to the mouse up event for the given button, during the bubble phase.
    /// The fluent API equivalent to [`Interactivity::on_mouse_up`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_up(MouseUpEvent, button: MouseButton);

    /// Bind the given callback to the mouse up event for any button, during the capture phase.
    /// The fluent API equivalent to [`Interactivity::capture_any_mouse_up`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_any_mouse_up(MouseUpEvent);

    /// Bind the given callback to the mouse pressure event, during the bubble phase
    /// the fluent API equivalent to [`Interactivity::on_mouse_pressure`]
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_pressure(MousePressureEvent);

    /// Bind the given callback to the mouse pressure event, during the capture phase
    /// the fluent API equivalent to [`Interactivity::on_mouse_pressure`]
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_mouse_pressure(MousePressureEvent);

    /// Bind the given callback to the mouse down event, on any button, during the capture phase,
    /// when the mouse is outside of the bounds of this element.
    /// The fluent API equivalent to [`Interactivity::on_mouse_down_out`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_down_out(MouseDownEvent);

    /// Bind the given callback to the mouse up event, for the given button, during the capture phase,
    /// when the mouse is outside of the bounds of this element.
    /// The fluent API equivalent to [`Interactivity::on_mouse_up_out`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_up_out(MouseUpEvent, button: MouseButton);

    /// Bind the given callback to the mouse move event, during the bubble phase.
    /// The fluent API equivalent to [`Interactivity::on_mouse_move`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_move(MouseMoveEvent);

    /// Bind the given callback to the mouse exit event, during the bubble phase.
    /// The fluent API equivalent to [`Interactivity::on_mouse_exit`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_mouse_exit(MouseExitEvent);

    /// Bind the given callback to [`FileDropEvent::Exited`] when a platform file drag
    /// leaves this element's window while the element is hovered.
    ///
    /// This is a window-local exit event, not notification that the platform drag session ended.
    /// The fluent API equivalent to [`Interactivity::on_file_drop_exit`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_file_drop_exit(FileDropEvent);

    /// Bind the given callback to the mouse drag event of the given type. Note that this
    /// will be called for all move events, inside or outside of this element, as long as the
    /// drag was started with this element under the mouse. Useful for implementing draggable
    /// UIs that don't conform to a drag and drop style interaction, like resizing.
    /// The fluent API equivalent to [`Interactivity::on_drag_move`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_drag_move<T: 'static>(DragMoveEvent<T>);

    /// Bind the given callback to scroll events during the bubble phase.
    /// The fluent API equivalent to [`Interactivity::on_scroll`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_scroll(ScrollEvent);

    /// Bind the given callback to pinch gesture events during the bubble phase.
    /// The fluent API equivalent to [`Interactivity::on_pinch`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_pinch(PinchEvent);

    /// Bind the given callback to back-navigation gestures that start over this
    /// element, such as the iOS swipe from the leading screen edge. The innermost
    /// element with a back listener claims the gesture and receives every phase.
    /// The fluent API equivalent to [`Interactivity::on_back_gesture`].
    ///
    /// Bind the given callback to pinch gesture events during the capture phase.
    /// The fluent API equivalent to [`Interactivity::capture_pinch`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_pinch(PinchEvent);

    /// Capture the given action, before normal action dispatch can fire.
    /// The fluent API equivalent to [`Interactivity::capture_action`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_action<A: Action>(A);

    /// Bind the given callback to an action dispatch during the bubble phase.
    /// The fluent API equivalent to [`Interactivity::on_action`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        #[track_caller]
        #[inline(always)]
        on_action<A: Action>(A);
    }

    /// Bind the given callback to an action dispatch, based on a dynamic action parameter
    /// instead of a type parameter. Useful for component libraries that want to expose
    /// action bindings to their users.
    /// The fluent API equivalent to [`Interactivity::on_boxed_action`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
    fn on_boxed_action(
        mut self,
        action: &dyn Action,
        listener: impl Fn(&dyn Action, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.interactivity().on_boxed_action(action, listener);
        self
    }

    forward_interactive_listeners! {
    /// Bind the given callback to key down events during the bubble phase.
    /// The fluent API equivalent to [`Interactivity::on_key_down`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_key_down(KeyDownEvent);

    /// Bind the given callback to key down events during the capture phase.
    /// The fluent API equivalent to [`Interactivity::capture_key_down`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_key_down(KeyDownEvent);

    /// Bind the given callback to key up events during the bubble phase.
    /// The fluent API equivalent to [`Interactivity::on_key_up`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_key_up(KeyUpEvent);

    /// Bind the given callback to key up events during the capture phase.
    /// The fluent API equivalent to [`Interactivity::capture_key_up`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        capture_key_up(KeyUpEvent);

    /// Bind the given callback to modifiers changing events.
    /// The fluent API equivalent to [`Interactivity::on_modifiers_changed`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        #[inline(always)]
        on_modifiers_changed(ModifiersChangedEvent);
    }

    /// Apply the given style when the given data type is dragged over this element
    fn drag_over<S: 'static>(
        mut self,
        f: impl 'static + Fn(StyleRefinement, &S, &mut Window, &mut App) -> StyleRefinement,
    ) -> Self {
        self.interactivity().drag_over_styles.push((
            TypeId::of::<S>(),
            Box::new(move |currently_dragged: &dyn Any, window, cx| {
                f(
                    StyleRefinement::default(),
                    currently_dragged.downcast_ref::<S>().unwrap(),
                    window,
                    cx,
                )
            }),
        ));
        self
    }

    /// Apply the given style when the given data type is dragged over this element's group
    fn group_drag_over<S: 'static>(
        mut self,
        group_name: impl Into<SharedString>,
        f: impl FnOnce(StyleRefinement) -> StyleRefinement,
    ) -> Self {
        self.interactivity().group_drag_over_styles.push((
            TypeId::of::<S>(),
            GroupStyle {
                group: group_name.into(),
                style: f(StyleRefinement::default()),
            },
        ));
        self
    }

    forward_interactive_listeners! {
    /// Bind the given callback to drop events of the given type, whether or not the drag started on this element.
    /// The fluent API equivalent to [`Interactivity::on_drop`].
    ///
    /// See [`Context::listener`](crate::Context::listener) to get access to a view's state from this callback.
        on_drop<T: 'static>(T);
    }

    /// Use the given predicate to determine whether or not a drop event should be dispatched to this element.
    /// The fluent API equivalent to [`Interactivity::can_drop`].
    fn can_drop(
        mut self,
        predicate: impl Fn(&dyn Any, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.interactivity().can_drop(predicate);
        self
    }

    /// Block the mouse from all interactions with elements behind this element's hitbox. Typically
    /// `block_mouse_except_scroll` should be preferred.
    /// The fluent API equivalent to [`Interactivity::occlude_mouse`].
    fn occlude(mut self) -> Self {
        self.interactivity().occlude_mouse();
        self
    }

    /// Set the bounds of this element as a window control area for the platform window.
    /// The fluent API equivalent to [`Interactivity::window_control_area`].
    fn window_control_area(mut self, area: WindowControlArea) -> Self {
        self.interactivity().window_control_area(area);
        self
    }

    /// Block non-scroll mouse interactions with elements behind this element's hitbox.
    /// The fluent API equivalent to [`Interactivity::block_mouse_except_scroll`].
    ///
    /// See [`Hitbox::is_hovered`] for details.
    fn block_mouse_except_scroll(mut self) -> Self {
        self.interactivity().block_mouse_except_scroll();
        self
    }

    forward_interactive_styles! {
    /// Set the given styles to be applied when this element, specifically, is focused.
    /// Requires that the element is focusable. Elements can be made focusable using [`InteractiveElement::track_focus`].
        focus => focus_style;

    /// Set the given styles to be applied when this element is inside another element that is focused.
    /// Requires that the element is focusable. Elements can be made focusable using [`InteractiveElement::track_focus`].
        in_focus => in_focus_style;

    /// Set the given styles to be applied when this element is focused via keyboard navigation.
    /// This is similar to CSS's `:focus-visible` pseudo-class - it only applies when the element
    /// is focused AND the user is navigating via keyboard (not mouse clicks).
    /// Requires that the element is focusable. Elements can be made focusable using [`InteractiveElement::track_focus`].
        focus_visible => focus_visible_style;
    }
}

/// A trait for elements that want to use the standard GPUI interactivity features
/// that require state.
pub trait StatefulInteractiveElement: InteractiveElement {
    /// Set a click listener on this stateful interactive element.
    fn on_click(mut self, listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.interactivity().on_click(listener);
        self
    }
}

#[derive(Clone, Copy)]
pub(crate) enum MouseButtonFilter {
    Bubble(Option<MouseButton>),
    Capture(Option<MouseButton>),
    DownOut,
    UpOut(MouseButton),
}

impl MouseButtonFilter {
    fn matches(
        self,
        phase: DispatchPhase,
        button: MouseButton,
        hitbox: &Hitbox,
        window: &Window,
    ) -> bool {
        match self {
            Self::Bubble(expected) => {
                phase == DispatchPhase::Bubble
                    && expected.is_none_or(|b| button == b)
                    && hitbox.is_hovered(window)
            }
            Self::Capture(expected) => {
                phase == DispatchPhase::Capture
                    && expected.is_none_or(|b| button == b)
                    && hitbox.is_hovered(window)
            }
            Self::DownOut => {
                phase == DispatchPhase::Capture
                    && !window.has_active_prompt()
                    && !hitbox.contains(&window.mouse_position())
            }
            Self::UpOut(expected) => {
                phase == DispatchPhase::Capture && button == expected && !hitbox.is_hovered(window)
            }
        }
    }
}

pub(crate) enum MouseListener {
    Down(
        MouseButtonFilter,
        Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App) + 'static>,
    ),
    Up(
        MouseButtonFilter,
        Box<dyn Fn(&MouseUpEvent, &mut Window, &mut App) + 'static>,
    ),
    Pressure(
        DispatchPhase,
        Box<dyn Fn(&MousePressureEvent, &mut Window, &mut App) + 'static>,
    ),
    Move(Box<dyn Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static>),
    DragMove(
        TypeId,
        Box<dyn Fn(&MouseMoveEvent, &Hitbox, &Arc<dyn Any>, &mut Window, &mut App) + 'static>,
    ),
    Exit(Box<dyn Fn(&MouseExitEvent, &mut Window, &mut App) + 'static>),
    FileDropExit(Box<dyn Fn(&FileDropEvent, &mut Window, &mut App) + 'static>),
    Scroll(Box<dyn Fn(&ScrollEvent, &mut Window, &mut App) + 'static>),
    Pinch(
        DispatchPhase,
        Box<dyn Fn(&PinchEvent, &mut Window, &mut App) + 'static>,
    ),
}

pub(crate) type BackGestureListener =
    Box<dyn Fn(&DispatchPhase, &Hitbox, &mut Window, &mut App) + 'static>;

pub(crate) type ClickListener = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Controls how [`StatefulInteractiveElement::on_hover`] responds to key presses while the mouse
/// is stationary.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HoverListenerMode {
    /// Use input-modality-aware hit testing. Keyboard input suppresses hover until the mouse moves
    /// again, unless pointer capture or an active mouse-down interaction keeps the listener hovered.
    #[default]
    InputModalityAware,
    /// Use hit testing even when the last input was from the keyboard. This changes only
    /// keyboard-modality filtering; all other [`StatefulInteractiveElement::on_hover`] behavior
    /// remains unchanged.
    InputModalityIndependent,
}

impl HoverListenerMode {
    pub(crate) fn is_hovered(self, hitbox: &Hitbox, window: &Window) -> bool {
        match self {
            Self::InputModalityAware => hitbox.is_hovered(window),
            Self::InputModalityIndependent => hitbox.id.is_hovered_ignoring_last_input(window),
        }
    }
}

pub(crate) struct DragListener {
    value: Arc<dyn Any>,
    render: Box<dyn Fn(&dyn Any, Point<Pixels>, &mut Window, &mut App) -> AnyView + 'static>,
    external_payload: Option<ExternalDragPayloadResolver>,
}

type ExternalDragPayloadResolver =
    Box<dyn Fn(&dyn Any, &mut Window, &mut App) -> Option<ExternalDragPayload> + 'static>;

type DropListener = Box<dyn Fn(&dyn Any, &mut Window, &mut App) + 'static>;

type CanDropPredicate = Box<dyn Fn(&dyn Any, &mut Window, &mut App) -> bool + 'static>;

pub(crate) struct TooltipBuilder {
    build: Rc<dyn Fn(&mut Window, &mut App) -> AnyView + 'static>,
    hoverable: bool,
}

pub(crate) type KeyDownListener = (
    DispatchPhase,
    Box<dyn Fn(&KeyDownEvent, &mut Window, &mut App) + 'static>,
);

pub(crate) type KeyUpListener = (
    DispatchPhase,
    Box<dyn Fn(&KeyUpEvent, &mut Window, &mut App) + 'static>,
);

pub(crate) type ModifiersChangedListener =
    Box<dyn Fn(&ModifiersChangedEvent, &mut Window, &mut App) + 'static>;

pub(crate) type ActionListener =
    Box<dyn Fn(&dyn Any, DispatchPhase, &mut Window, &mut App) + 'static>;

/// Construct a new [`Div`] element
#[track_caller]
pub fn div() -> Div {
    #[allow(unused_mut)]
    let mut interactivity = ArenaOrHeap::arena(Interactivity::default);
    Div {
        interactivity,
        children: SmallVec::default(),
        prepaint_listener: None,
        prepaint_order_fn: None,
    }
}

/// Stores a frame-scoped value in the element arena while a draw is active,
/// falling back to a heap box outside a draw.
pub(crate) enum ArenaOrHeap<T> {
    Arena(crate::ArenaBox<T>),
    Heap(Box<T>),
}

impl<T> ArenaOrHeap<T> {
    /// Constructs `T` directly in the element arena during a draw, or on the heap otherwise.
    #[inline]
    pub(crate) fn arena(f: impl FnOnce() -> T) -> Self {
        if crate::window::draw_in_progress() {
            Self::Arena(crate::window::with_element_arena(|arena| arena.alloc(f)))
        } else {
            Self::Heap(Box::new(f()))
        }
    }
}

impl<T> std::ops::Deref for ArenaOrHeap<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        match self {
            Self::Arena(value) => value,
            Self::Heap(value) => value,
        }
    }
}

impl<T> std::ops::DerefMut for ArenaOrHeap<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        match self {
            Self::Arena(value) => value,
            Self::Heap(value) => value,
        }
    }
}

/// A [`Div`] element, the all-in-one element for building complex UIs in GPUI
pub struct Div {
    // Kept out of line because builder methods move the `Div` by value on every call,
    // and `Interactivity` is over a kilobyte.
    interactivity: ArenaOrHeap<Interactivity>,
    children: SmallVec<[StackSafe<AnyElement>; 4]>,
    prepaint_listener: Option<Box<dyn Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static>>,
    prepaint_order_fn: Option<Box<dyn Fn(&mut Window, &mut App) -> SmallVec<[usize; 8]>>>,
}

/// A frame state for a `Div` element, which contains layout IDs for its children.
///
/// This struct is used internally by the `Div` element to manage the layout state of its children
/// during the UI update cycle. It holds a small vector of `LayoutId` values, each corresponding to
/// a child element of the `Div`. These IDs are used to query the layout engine for the computed
/// bounds of the children after the layout phase is complete.
pub struct DivFrameState {
    child_layout_ids: SmallVec<[LayoutId; 2]>,
}

/// Interactivity state displayed an manipulated in the inspector.
#[derive(Clone)]
pub struct DivInspectorState {
    /// The inspected element's base style. This is used for both inspecting and modifying the
    /// state. In the future it will make sense to separate the read and write, possibly tracking
    /// the modifications.
    /// Inspects the bounds of the element.
    pub bounds: Bounds<Pixels>,
    /// Size of the children of the element, or `bounds.size` if it has no children.
    pub content_size: Size<Pixels>,
}

impl Styled for Div {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.interactivity.base_style
    }
}

impl InteractiveElement for Div {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

impl ParentElement for Div {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }

    fn push_child(&mut self, child: AnyElement) {
        self.children.push(child);
    }

    fn reserve_children(&mut self, additional: usize) {
        self.children.reserve(additional);
    }
}

impl Element for Div {
    type RequestLayoutState = DivFrameState;
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        self.interactivity.element_id.clone()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.interactivity.source_location()
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut child_layout_ids = SmallVec::new();
        let layout_id = self.interactivity.request_layout(
            global_id,
            inspector_id,
            window,
            cx,
            |style, window, cx| {
                window.with_layout_direction(style.direction, |window| {
                    window.with_text_style(style.text_style().cloned(), |window| {
                        child_layout_ids = self
                            .children
                            .iter_mut()
                            .map(|child| child.request_layout(window, cx))
                            .collect::<SmallVec<_>>();
                        crate::fast::layout::request_layout(window, &style, &child_layout_ids)
                    })
                })
            },
        );

        (layout_id, DivFrameState { child_layout_ids })
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        let has_prepaint_listener = self.prepaint_listener.is_some();
        let mut children_bounds = Vec::with_capacity(if has_prepaint_listener {
            request_layout.child_layout_ids.len()
        } else {
            0
        });

        let mut child_min = point(Pixels::MAX, Pixels::MAX);
        let mut child_max = Point::default();
        if let Some(handle) = self.interactivity.scroll_anchor.as_ref() {
            *handle.last_origin.borrow_mut() = bounds.origin - window.element_offset();
        }
        let content_size = if request_layout.child_layout_ids.is_empty() {
            bounds.size
        } else {
            let mut scroll_state = self
                .interactivity
                .tracked_scroll_handle
                .as_ref()
                .map(|handle| handle.0.borrow_mut());
            if let Some(state) = scroll_state.as_deref_mut() {
                state.child_bounds = Vec::with_capacity(request_layout.child_layout_ids.len());
            }
            for child_layout_id in &request_layout.child_layout_ids {
                let child_bounds = window.layout_bounds(*child_layout_id);
                child_min = child_min.min(&child_bounds.origin);
                child_max = child_max.max(&child_bounds.bottom_right());
                if let Some(state) = scroll_state.as_deref_mut() {
                    state.child_bounds.push(child_bounds);
                } else if has_prepaint_listener {
                    children_bounds.push(child_bounds);
                }
            }
            (child_max - child_min).into()
        };

        if let Some(scroll_handle) = self.interactivity.tracked_scroll_handle.as_ref() {
            scroll_handle.scroll_to_active_item();
        }

        let surface_depth = window
            .snapshot_surfaces
            .enter(&self.interactivity.snapshot_surface);
        let hitbox = self.interactivity.prepaint(
            global_id,
            inspector_id,
            bounds,
            content_size,
            window,
            cx,
            |style, scroll_offset, hitbox, window, cx| {
                // skip children
                if style.display == Display::None {
                    return hitbox;
                }

                window.with_element_offset(scroll_offset, |window| {
                    if let Some(order_fn) = &self.prepaint_order_fn {
                        for idx in order_fn(window, cx) {
                            if let Some(child) = self.children.get_mut(idx) {
                                child.prepaint(window, cx);
                            }
                        }
                    } else {
                        for child in &mut self.children {
                            child.prepaint(window, cx);
                        }
                    }
                });

                if let Some(listener) = self.prepaint_listener.as_ref() {
                    listener(children_bounds, window, cx);
                }

                hitbox
            },
        );
        window.snapshot_surfaces.truncate(surface_depth);
        hitbox
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Option<Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let surface_depth = window
            .snapshot_surfaces
            .enter(&self.interactivity.snapshot_surface);
        self.interactivity.paint(
            global_id,
            inspector_id,
            bounds,
            hitbox.as_ref(),
            window,
            cx,
            |style, window, cx| {
                // skip children
                if style.display == Display::None {
                    return;
                }

                for child in &mut self.children {
                    child.paint(window, cx);
                }
            },
        );
        window.snapshot_surfaces.truncate(surface_depth);
    }
}

/// The interactivity struct. Powers all of the general-purpose
/// interactivity in the `Div` element.
#[derive(Default)]
pub struct Interactivity {
    /// The element ID of the element. In id is required to support a stateful subset of the interactivity such as on_click.
    pub element_id: Option<ElementId>,
    /// Whether the element was hovered. This will only be present after paint if an hitbox
    /// was created for the interactive element.
    pub hovered: Option<bool>,
    pub(crate) tooltip_id: Option<TooltipId>,
    pub(crate) content_size: Size<Pixels>,
    pub(crate) key_context: Option<KeyContext>,
    pub(crate) focusable: bool,
    pub(crate) tracked_focus_handle: Option<FocusHandle>,
    pub(crate) tracked_scroll_handle: Option<ScrollHandle>,
    pub(crate) scroll_anchor: crate::fast::interactivity::Rare<ScrollAnchor>,
    pub(crate) scroll_offset: Option<Rc<RefCell<Point<Pixels>>>>,
    pub(crate) group: Option<SharedString>,
    /// The base style of the element, before any modifications are applied
    /// by focus, active, etc.
    pub base_style: StyleRefinement,
    pub(crate) focus_style: Option<ArenaOrHeap<StyleRefinement>>,
    pub(crate) in_focus_style: Option<ArenaOrHeap<StyleRefinement>>,
    pub(crate) focus_visible_style: Option<ArenaOrHeap<StyleRefinement>>,
    pub(crate) hover_style: Option<ArenaOrHeap<StyleRefinement>>,
    pub(crate) group_hover_style: Option<ArenaOrHeap<GroupStyle>>,
    pub(crate) drag_over_styles: crate::fast::interactivity::LazyVec<(
        TypeId,
        Box<dyn Fn(&dyn Any, &mut Window, &mut App) -> StyleRefinement>,
    )>,
    pub(crate) group_drag_over_styles: crate::fast::interactivity::LazyVec<(TypeId, GroupStyle)>,
    pub(crate) mouse_listeners: crate::fast::interactivity::OneOrMany<MouseListener>,
    pub(crate) key_down_listeners: crate::fast::interactivity::OneOrMany<KeyDownListener>,
    pub(crate) key_up_listeners: crate::fast::interactivity::LazyVec<KeyUpListener>,
    pub(crate) modifiers_changed_listeners:
        crate::fast::interactivity::LazyVec<ModifiersChangedListener>,
    pub(crate) action_listeners: crate::fast::interactivity::LazyVec<(TypeId, ActionListener)>,
    pub(crate) drop_listeners: crate::fast::interactivity::LazyVec<(TypeId, DropListener)>,
    pub(crate) can_drop_predicate: crate::fast::interactivity::Rare<CanDropPredicate>,
    pub(crate) click_listeners: crate::fast::interactivity::OneOrMany<ClickListener>,
    pub(crate) aux_click_listeners: crate::fast::interactivity::LazyVec<ClickListener>,
    pub(crate) drag_listener: crate::fast::interactivity::Rare<DragListener>,
    pub(crate) hover_listener:
        crate::fast::interactivity::Rare<Box<dyn Fn(&bool, &mut Window, &mut App)>>,
    pub(crate) hover_listener_mode: HoverListenerMode,
    pub(crate) tooltip_builder: crate::fast::interactivity::Rare<TooltipBuilder>,
    pub(crate) tooltip_show_delay: Option<Duration>,
    pub(crate) window_control: Option<WindowControlArea>,
    pub(crate) hitbox_behavior: HitboxBehavior,
    pub(crate) tab_index: Option<isize>,
    pub(crate) tab_group: bool,
    pub(crate) tab_stop: bool,

    #[cfg(any(test, feature = "harness"))]
    pub(crate) snapshot_spec: Option<Box<crate::harness::SnapshotSpec>>,
    pub(crate) snapshot_surface: crate::harness::SurfaceSlot,
    #[cfg(any(test, feature = "harness"))]
    pub(crate) custom_scroll: Option<(Point<Pixels>, Point<Pixels>)>,
}

impl Interactivity {
    #[inline(never)]
    pub(crate) fn set_id(&mut self, id: ElementId) {
        self.element_id = Some(id);
    }

    #[inline(never)]
    pub(crate) fn set_arena_style(
        slot: &mut Option<ArenaOrHeap<StyleRefinement>>,
        f: &mut dyn FnMut(StyleRefinement) -> StyleRefinement,
    ) {
        *slot = Some(ArenaOrHeap::arena(|| f(StyleRefinement::default())));
    }

    #[inline(never)]
    pub(crate) fn set_group_hover_style(
        &mut self,
        group: SharedString,
        f: &mut dyn FnMut(StyleRefinement) -> StyleRefinement,
    ) {
        self.group_hover_style = Some(ArenaOrHeap::arena(|| GroupStyle {
            group,
            style: f(StyleRefinement::default()),
        }));
    }

    #[inline(never)]
    pub(crate) fn push_click_listener(&mut self, listener: ClickListener) {
        self.click_listeners.push(listener);
    }

    /// Layout this element according to this interactivity state's configured styles
    pub fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(Style, &mut Window, &mut App) -> LayoutId,
    ) -> LayoutId {
        window.with_optional_element_state::<InteractiveElementState, _>(
            global_id,
            |element_state, window| {
                let mut element_state =
                    element_state.map(|element_state| element_state.unwrap_or_default());

                if let Some(element_state) = element_state.as_ref()
                    && cx.has_active_drag()
                {
                    if let Some(pending_mouse_down) = element_state.pending_mouse_down.as_ref() {
                        *pending_mouse_down.borrow_mut() = None;
                    }
                }

                // Ensure we store a focus handle in our element state if we're focusable.
                // If there's an explicit focus handle we're tracking, use that. Otherwise
                // create a new handle and store it in the element state, which lives for as
                // as frames contain an element with this id.
                if self.focusable
                    && self.tracked_focus_handle.is_none()
                    && let Some(element_state) = element_state.as_mut()
                {
                    let mut handle = element_state
                        .focus_handle
                        .get_or_insert_with(|| cx.focus_handle())
                        .clone()
                        .tab_stop(self.tab_stop);

                    if let Some(index) = self.tab_index {
                        handle = handle.tab_index(index);
                    }

                    self.tracked_focus_handle = Some(handle);
                }

                if let Some(scroll_handle) = self.tracked_scroll_handle.as_ref() {
                    let scroll_handle_state = scroll_handle.0.borrow();
                    crate::fast::dependencies::note_state_read(cx, &scroll_handle_state.version);
                    self.scroll_offset = Some(scroll_handle_state.offset.clone());
                } else if (self.base_style.overflow.x == Some(Overflow::Scroll)
                    || self.base_style.overflow.y == Some(Overflow::Scroll))
                    && let Some(element_state) = element_state.as_mut()
                {
                    self.scroll_offset = Some(
                        element_state
                            .scroll_offset
                            .get_or_insert_with(Rc::default)
                            .clone(),
                    );
                }

                let style = self.compute_style_internal(None, element_state.as_mut(), window, cx);
                let layout_id = f(style, window, cx);
                (layout_id, element_state)
            },
        )
    }

    /// Commit the bounds of this element according to this interactivity state's configured styles.
    pub fn prepaint<R>(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        content_size: Size<Pixels>,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&Style, Point<Pixels>, Option<Hitbox>, &mut Window, &mut App) -> R,
    ) -> R {
        self.content_size = content_size;

        if let Some(focus_handle) = self.tracked_focus_handle.as_ref() {
            window.set_focus_handle(focus_handle, cx);
        }
        window.with_optional_element_state::<InteractiveElementState, _>(
            global_id,
            |element_state, window| {
                let mut element_state =
                    element_state.map(|element_state| element_state.unwrap_or_default());
                let style = self.compute_style_internal(None, element_state.as_mut(), window, cx);

                if let Some(element_state) = element_state.as_mut() {
                    if self.hover_style.is_some() || self.group_hover_style.is_some() {
                        element_state
                            .hover_state
                            .get_or_insert_with(Default::default);
                    }
                    if self.tooltip_builder.is_none() {
                        element_state.active_tooltip.take();
                    }
                }

                window.with_layout_direction(style.direction, |window| {
                    window.with_text_style(style.text_style().cloned(), |window| {
                        window.with_content_mask(
                            style.overflow_mask(bounds, window.rem_size()),
                            |window| {
                                let prev_hidden = window.in_hidden_subtree;
                                let is_hidden =
                                    prev_hidden || style.visibility == Visibility::Hidden;
                                window.in_hidden_subtree = is_hidden;
                                let hitbox = if self.should_insert_hitbox(&style, window, cx) {
                                    Some(window.insert_hitbox(bounds, self.hitbox_behavior))
                                } else {
                                    None
                                };
                                if self.tooltip_builder.is_some()
                                    && let Some(element_state) = element_state.as_mut()
                                {
                                    let visible = !is_hidden;
                                    if let Some(active_tooltip) =
                                        element_state.active_tooltip.as_ref()
                                    {
                                        self.tooltip_id = sync_tooltip_on_prepaint(
                                            active_tooltip,
                                            element_state.tooltip_live_bounds.as_ref(),
                                            bounds,
                                            visible,
                                            hitbox.as_ref(),
                                            window,
                                        );
                                    } else if let Some(cell) =
                                        element_state.tooltip_live_bounds.as_ref()
                                    {
                                        cell.set(if visible {
                                            bounds.intersect(&window.content_mask().bounds)
                                        } else {
                                            Bounds::default()
                                        });
                                    }
                                }

                                let (scroll_offset, _scroll_max) =
                                    self.clamp_scroll_position(bounds, &style, window, cx);
                                // A built-in `Scroll` axis reaches by its own offset. Any other
                                // axis keeps the recorded range only for `on_scroll` listeners.
                                #[cfg(any(test, feature = "harness"))]
                                if self.scroll_offset.is_some() {
                                    let keep = self.has_scroll_listeners();
                                    let (mut past, mut max) =
                                        self.custom_scroll.filter(|_| keep).unwrap_or_default();
                                    if style.overflow.x == Overflow::Scroll {
                                        (past.x, max.x) = (-scroll_offset.x, _scroll_max.x);
                                    }
                                    if style.overflow.y == Overflow::Scroll {
                                        (past.y, max.y) = (-scroll_offset.y, _scroll_max.y);
                                    }
                                    self.custom_scroll = Some((past, max));
                                }
                                let result = window.with_element_opacity(style.opacity, |window| {
                                    f(&style, scroll_offset, hitbox, window, cx)
                                });
                                window.in_hidden_subtree = prev_hidden;
                                (result, element_state)
                            },
                        )
                    })
                })
            },
        )
    }

    fn should_insert_hitbox(&self, style: &Style, window: &Window, cx: &App) -> bool {
        self.hitbox_behavior != HitboxBehavior::Normal
            || self.window_control.is_some()
            || style.mouse_cursor.is_some()
            || self.group.is_some()
            || self.scroll_offset.is_some()
            || self.tracked_focus_handle.is_some()
            || self.hover_style.is_some()
            || self.group_hover_style.is_some()
            || self.hover_listener.is_some()
            || !self.mouse_listeners.is_empty()
            || !self.click_listeners.is_empty()
            || !self.aux_click_listeners.is_empty()
            || self.drag_listener.is_some()
            || !self.drop_listeners.is_empty()
            || !self.drag_over_styles.is_empty()
            || self.tooltip_builder.is_some()
            || window.is_inspector_picking(cx)
    }

    /// How far the content has scrolled past the start edges, and how much
    /// farther it can scroll toward the end edges, on each axis.
    #[cfg(any(test, feature = "harness"))]
    fn scroll_reach(&self, style: &Style) -> (Point<Pixels>, Point<Pixels>) {
        let Some((offset, max)) = self
            .custom_scroll
            .filter(|_| self.has_scroll_listeners() || self.scroll_offset.is_some())
        else {
            return Default::default();
        };
        let axis = |overflow: Overflow, offset: Pixels, max: Pixels| {
            let max = if overflow == Overflow::Visible {
                px(0.)
            } else {
                max.max(px(0.))
            };
            let past = offset.clamp(px(0.), max);
            (past, max - past)
        };
        let ((past_x, rest_x), (past_y, rest_y)) = (
            axis(style.overflow.x, offset.x, max.x),
            axis(style.overflow.y, offset.y, max.y),
        );
        (point(past_x, past_y), point(rest_x, rest_y))
    }

    #[cfg(not(any(test, feature = "harness")))]
    #[inline]
    fn scroll_reach(&self, _: &Style) -> (Point<Pixels>, Point<Pixels>) {
        Default::default()
    }

    fn clamp_scroll_position(
        &self,
        bounds: Bounds<Pixels>,
        style: &Style,
        window: &mut Window,
        _cx: &mut App,
    ) -> (Point<Pixels>, Point<Pixels>) {
        fn round_to_two_decimals(pixels: Pixels) -> Pixels {
            const ROUNDING_FACTOR: f32 = 100.0;
            (pixels * ROUNDING_FACTOR).round() / ROUNDING_FACTOR
        }

        if let Some(scroll_offset) = self.scroll_offset.as_ref() {
            let mut scroll_to_bottom = false;
            let mut tracked_scroll_handle = self
                .tracked_scroll_handle
                .as_ref()
                .map(|handle| handle.0.borrow_mut());
            if let Some(scroll_handle_state) = tracked_scroll_handle.as_deref_mut() {
                scroll_handle_state.overflow = style.overflow;
                scroll_to_bottom = mem::take(&mut scroll_handle_state.scroll_to_bottom);
            }

            let rem_size = window.rem_size();
            // Taffy lays the box out with the padding snapped to the device pixel
            // grid (`to_taffy`); recomputed unsnapped, e.g. py_1 at a fractional
            // rem size, it exceeds `bounds` and leaves the box scrollable by the
            // sub-pixel difference.
            let padding = style
                .padding
                .to_pixels(bounds.size.into(), rem_size)
                .map(|edge| window.pixel_snap(*edge));
            let padding_size = size(padding.left + padding.right, padding.top + padding.bottom);
            // The floating point values produced by Taffy and ours often vary
            // slightly after ~5 decimal places. This can lead to cases where after
            // subtracting these, the container becomes scrollable for less than
            // 0.00000x pixels. As we generally don't benefit from a precision that
            // high for the maximum scroll, we round the scroll max to 2 decimal
            // places here.
            let padded_content_size = self.content_size + padding_size;
            let scroll_max = Point::from(padded_content_size - bounds.size)
                .map(round_to_two_decimals)
                .max(&Default::default());
            // Clamp scroll offset in case scroll max is smaller now (e.g., if children
            // were removed or the bounds became larger).
            let mut scroll_offset = scroll_offset.borrow_mut();

            scroll_offset.x = scroll_offset.x.clamp(-scroll_max.x, px(0.));
            if scroll_to_bottom {
                scroll_offset.y = -scroll_max.y;
            } else {
                scroll_offset.y = scroll_offset.y.clamp(-scroll_max.y, px(0.));
            }

            if let Some(mut scroll_handle_state) = tracked_scroll_handle {
                scroll_handle_state.max_offset = scroll_max;
                scroll_handle_state.bounds = bounds;
            }

            (*scroll_offset, scroll_max)
        } else {
            Default::default()
        }
    }

    /// Paint this element according to this interactivity state's configured styles
    /// and bind the element's mouse and keyboard events.
    ///
    /// content_size is the size of the content of the element, which may be larger than the
    /// element's bounds if the element is scrollable.
    ///
    /// the final computed style will be passed to the provided function, along
    /// with the current scroll offset
    pub fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        hitbox: Option<&Hitbox>,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&Style, &mut Window, &mut App),
    ) {
        self.hovered = hitbox.map(|hitbox| hitbox.is_hovered(window));
        window.with_optional_element_state::<InteractiveElementState, _>(
            global_id,
            |element_state, window| {
                let mut element_state =
                    element_state.map(|element_state| element_state.unwrap_or_default());

                let style = self.compute_style_internal(hitbox, element_state.as_mut(), window, cx);

                #[cfg(any(test, feature = "harness"))]
                if let Some(spec) = &self.snapshot_spec {
                    let rem_size = window.rem_size();
                    let viewport = window.viewport_size();
                    let raw_mask = window.content_mask().bounds;
                    let mask_x = f32::from(raw_mask.origin.x).clamp(0.0, f32::from(viewport.width));
                    let mask_y =
                        f32::from(raw_mask.origin.y).clamp(0.0, f32::from(viewport.height));
                    let mask_r =
                        f32::from(raw_mask.right()).clamp(mask_x, f32::from(viewport.width));
                    let mask_b =
                        f32::from(raw_mask.bottom()).clamp(mask_y, f32::from(viewport.height));
                    let bounds_rect = crate::SnapshotRect::from(bounds);
                    let mask_rect =
                        crate::SnapshotRect::new(mask_x, mask_y, mask_r - mask_x, mask_b - mask_y);
                    let corner_radius = f32::from(style.corner_radii.top_left.to_pixels(rem_size));
                    let padding = f32::from(
                        style
                            .padding
                            .top
                            .to_pixels(bounds.size.height.into(), rem_size),
                    );
                    let interactive = !self.click_listeners.is_empty()
                        || self
                            .mouse_listeners
                            .iter()
                            .any(|l| matches!(l, MouseListener::Down(..) | MouseListener::Up(..)));
                    let mut snap = crate::DebugElementSnapshot::from_location(
                        spec.id.as_ref(),
                        spec.callsite,
                        bounds_rect,
                        mask_rect,
                    )
                    .with_opacity(style.opacity.unwrap_or(1.0) * window.element_opacity())
                    .with_interactive(interactive)
                    .with_focused(spec.focused)
                    .with_corner_radius(corner_radius)
                    .with_padding(padding);
                    snap.callsite = format!(
                        "{}:{}",
                        crate::harness::normalize_callsite_path(spec.callsite.file()),
                        spec.callsite.line()
                    );
                    if let Some(parent_id) = &spec.parent_id {
                        snap = snap.with_parent(parent_id.as_ref());
                    }
                    if let Some(text) = &spec.text {
                        snap = snap.with_text(text.as_ref());
                    }
                    let reachable = crate::SnapshotRect::from(window.reachable_mask());
                    snap.reachable_mask = (reachable != mask_rect).then_some(reachable);
                    use crate::{CursorStyle as C, harness::SnapshotCursor as S};
                    snap.cursor = match style.mouse_cursor {
                        Some(
                            C::ResizeLeft | C::ResizeRight | C::ResizeLeftRight | C::ResizeColumn,
                        ) => Some(S::ResizeColumn),
                        Some(C::ResizeUp | C::ResizeDown | C::ResizeUpDown | C::ResizeRow) => {
                            Some(S::ResizeRow)
                        }
                        _ => None,
                    };
                    snap.paint = Some(crate::harness::paint_snapshot(self, &style, bounds, window));
                    let snap = window
                        .snapshot_surfaces
                        .place(snap, &window.next_frame.element_snapshots);
                    window.next_frame.record_element_snapshot(snap);
                }

                if let Some(group_hitbox) = self
                    .group_hover_style
                    .as_ref()
                    .and_then(|group_hover| GroupHitboxes::get(&group_hover.group, cx))
                {
                    let was_hovered = group_hitbox.is_hovered(window);
                    if let Some(hover_state) = element_state
                        .as_ref()
                        .and_then(|state| state.hover_state.as_ref())
                    {
                        hover_state.borrow_mut().group = was_hovered;
                    }
                    window.watch_hover(group_hitbox, HoverWatchTarget::Stateless { was_hovered });
                }

                if style.visibility == Visibility::Hidden {
                    return ((), element_state);
                }

                let mut tab_group = None;
                if self.tab_group {
                    tab_group = self.tab_index;
                }

                let scroll_reach = self.scroll_reach(&style);
                window.with_element_opacity(style.opacity, |window| {
                    window.with_layout_direction(style.direction, |window| {
                        style.paint(bounds, window, cx, |window: &mut Window, cx: &mut App| {
                            window.with_text_style(style.text_style().cloned(), |window| {
                                window.with_content_mask_and_scroll(
                                    style.overflow_mask(bounds, window.rem_size()),
                                    scroll_reach,
                                    |window| {
                                        window.with_tab_group(tab_group, |window| {
                                            // Register the container's own focus handle *inside* its
                                            // tab group, so that focusing the container and then
                                            // calling `focus_next` descends into this group's first
                                            // item. Inserting it before `with_tab_group` would give the
                                            // container a shallower tab path than its children; with
                                            // sibling groups every container would then sort ahead of
                                            // every item, and `focus_next` from a container would jump
                                            // to the first item in the whole window instead of its own.
                                            if let Some(focus_handle) = &self.tracked_focus_handle {
                                                window.next_frame.tab_stops.insert(focus_handle);
                                            }
                                            if let Some(hitbox) = hitbox {
                                                #[cfg(debug_assertions)]
                                                self.paint_debug_info(
                                                    global_id, hitbox, &style, window, cx,
                                                );

                                                if let Some(drag) = cx.active_drag.as_ref() {
                                                    if let Some(mouse_cursor) = drag.cursor_style {
                                                        window
                                                            .set_window_cursor_style(mouse_cursor);
                                                    }
                                                } else {
                                                    if let Some(mouse_cursor) = style.mouse_cursor {
                                                        window
                                                            .set_cursor_style(mouse_cursor, hitbox);
                                                    }
                                                }

                                                if let Some(group) = self.group.clone() {
                                                    GroupHitboxes::push(group, hitbox.id, cx);
                                                }

                                                if let Some(area) = self.window_control {
                                                    window.insert_window_control_hitbox(
                                                        area,
                                                        hitbox.clone(),
                                                    );
                                                }

                                                self.paint_mouse_listeners(
                                                    hitbox,
                                                    element_state.as_mut(),
                                                    window,
                                                    cx,
                                                );
                                                self.paint_scroll_listener(
                                                    hitbox, &style, window, cx,
                                                );
                                            }

                                            self.paint_keyboard_listeners(window, cx);

                                            f(&style, window, cx);

                                            if let Some(_hitbox) = hitbox {
                                                if let Some(group) = self.group.as_ref() {
                                                    GroupHitboxes::pop(group, cx);
                                                }
                                            }
                                        })
                                    },
                                );
                            });
                        });
                    });
                });

                ((), element_state)
            },
        );
    }

    #[cfg(debug_assertions)]
    fn paint_debug_info(
        &self,
        global_id: Option<&GlobalElementId>,
        hitbox: &Hitbox,
        style: &Style,
        window: &mut Window,
        cx: &mut App,
    ) {
        use crate::{BorderStyle, TextAlign};

        if let Some(global_id) = global_id
            && style.debug
            && hitbox.is_hovered(window)
        {
            const FONT_SIZE: crate::Pixels = crate::Pixels(10.);
            let element_id = format!("{global_id:?}");
            let str_len = element_id.len();

            let render_debug_text = |window: &mut Window| {
                if let Some(text) = window
                    .text_system()
                    .shape_text(
                        element_id.into(),
                        FONT_SIZE,
                        &[window.text_style().to_run(str_len)],
                        None,
                        None,
                    )
                    .ok()
                    .and_then(|mut text| text.pop())
                {
                    text.paint(hitbox.origin, FONT_SIZE, TextAlign::Left, None, window, cx)
                        .ok();

                    let text_bounds = crate::Bounds {
                        origin: hitbox.origin,
                        size: text.size(FONT_SIZE),
                    };
                    if let Some(source_location) = self.source_location()
                        && text_bounds.contains(&window.mouse_position())
                        && window.modifiers().secondary(cx)
                    {
                        let secondary_held = window.modifiers().secondary(cx);
                        window.on_key_event({
                            move |e: &crate::ModifiersChangedEvent, _phase, window, cx| {
                                if e.modifiers.secondary(cx) != secondary_held
                                    && text_bounds.contains(&window.mouse_position())
                                {
                                    window.refresh();
                                }
                            }
                        });

                        let was_hovered = hitbox.is_hovered(window);
                        window.watch_hover(hitbox.id, HoverWatchTarget::Stateless { was_hovered });

                        window.on_mouse_event({
                            let hitbox = hitbox.clone();
                            move |e: &crate::MouseDownEvent, phase, window, cx| {
                                if text_bounds.contains(&e.position)
                                    && phase.capture()
                                    && hitbox.is_hovered(window)
                                {
                                    cx.stop_propagation();
                                    let Ok(dir) = std::env::current_dir() else {
                                        return;
                                    };

                                    eprintln!(
                                        "This element was created at:\n{}:{}:{}",
                                        dir.join(source_location.file()).to_string_lossy(),
                                        source_location.line(),
                                        source_location.column()
                                    );
                                }
                            }
                        });
                        window.paint_quad(crate::outline(
                            crate::Bounds {
                                origin: hitbox.origin
                                    + crate::point(crate::px(0.), FONT_SIZE - px(2.)),
                                size: crate::Size {
                                    width: text_bounds.size.width,
                                    height: crate::px(1.),
                                },
                            },
                            crate::red(),
                            BorderStyle::default(),
                        ))
                    }
                }
            };

            window.with_text_style(
                Some(crate::TextStyleRefinement {
                    color: Some(crate::red()),
                    line_height: Some(FONT_SIZE.into()),
                    background_color: Some(crate::white()),
                    ..Default::default()
                }),
                render_debug_text,
            )
        }
    }

    fn paint_mouse_listeners(
        &mut self,
        hitbox: &Hitbox,
        element_state: Option<&mut InteractiveElementState>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let is_focused = self
            .tracked_focus_handle
            .as_ref()
            .map(|handle| handle.is_focused(window))
            .unwrap_or(false);

        // If this element can be focused, register a mouse down listener
        // that will automatically transfer focus when hitting the element.
        // This behavior can be suppressed by using `cx.prevent_default()`.
        if let Some(focus_handle) = self.tracked_focus_handle.clone() {
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && hitbox.is_hovered(window)
                    && !window.default_prevented()
                {
                    window.focus(&focus_handle, cx);
                    // If there is a parent that is also focusable, prevent it
                    // from transferring focus because we already did so.
                    window.prevent_default();
                }
            });
        }

        macro_rules! on_mouse {
            ($ev:ty, |$e:ident, $p:ident, $w:ident, $cx:ident| $cond:expr, $call:expr) => {
                window.on_mouse_event(move |$e: &$ev, $p, $w, $cx| {
                    if $cond {
                        $call
                    }
                })
            };
        }
        for listener in self.mouse_listeners.drain(..) {
            let hitbox = hitbox.clone();
            match listener {
                MouseListener::Down(f, l) => on_mouse!(
                    MouseDownEvent,
                    |e, p, w, cx| f.matches(p, e.button, &hitbox, w),
                    l(e, w, cx)
                ),
                MouseListener::Up(f, l) => on_mouse!(
                    MouseUpEvent,
                    |e, p, w, cx| f.matches(p, e.button, &hitbox, w),
                    l(e, w, cx)
                ),
                MouseListener::Pressure(t, l) => on_mouse!(
                    MousePressureEvent,
                    |e, p, w, cx| p == t && hitbox.is_hovered(w),
                    l(e, w, cx)
                ),
                MouseListener::Move(l) => on_mouse!(
                    MouseMoveEvent,
                    |e, p, w, cx| p == DispatchPhase::Bubble && hitbox.is_hovered(w),
                    l(e, w, cx)
                ),
                MouseListener::DragMove(id, l) => on_mouse!(
                    MouseMoveEvent,
                    |e, p, w, cx| p == DispatchPhase::Capture,
                    if let Some(d) = &cx.active_drag
                        && d.value.as_ref().type_id() == id
                    {
                        let dragged = Arc::clone(&d.value);
                        l(e, &hitbox, &dragged, w, cx);
                    }
                ),
                MouseListener::Exit(l) => on_mouse!(
                    MouseExitEvent,
                    |e, p, w, cx| p == DispatchPhase::Bubble && hitbox.is_hovered(w),
                    l(e, w, cx)
                ),
                MouseListener::FileDropExit(l) => on_mouse!(
                    FileDropEvent,
                    |e, p, w, cx| p == DispatchPhase::Bubble
                        && matches!(e, FileDropEvent::Exited)
                        && hitbox.id.is_hovered_ignoring_last_input(w),
                    l(e, w, cx)
                ),
                MouseListener::Scroll(l) => on_mouse!(
                    ScrollEvent,
                    |e, p, w, cx| p == DispatchPhase::Bubble && hitbox.should_handle_scroll(w),
                    l(e, w, cx)
                ),
                MouseListener::Pinch(t, l) => {
                    window.on_mouse_event(move |e: &PinchEvent, p, w, cx| {
                        if t == DispatchPhase::Capture {
                            if p == DispatchPhase::Capture {
                                l(e, w, cx);
                            } else {
                                cx.propagate();
                            }
                        } else if p == DispatchPhase::Bubble && hitbox.is_hovered(w) {
                            l(e, w, cx);
                        }
                    })
                }
            }
        }

        // Only an element with a hover state has a hover to track.
        if let Some(hover_state) = element_state
            .as_ref()
            .and_then(|state| state.hover_state.as_ref())
        {
            if self.hover_style.is_some() {
                hover_state.borrow_mut().element = hitbox.is_hovered(window);
                window.watch_hover(hitbox.id, HoverWatchTarget::Element(hover_state.clone()));
            }
            if let Some(group_hover) = self.group_hover_style.as_ref()
                && let Some(group_hitbox_id) = GroupHitboxes::get(&group_hover.group, cx)
            {
                hover_state.borrow_mut().group = group_hitbox_id.is_hovered(window);
                window.watch_hover(
                    group_hitbox_id,
                    HoverWatchTarget::Group(hover_state.clone()),
                );
            }
        }

        let drag_cursor_style = self.base_style.mouse_cursor;

        let mut drag_listener = mem::take(&mut self.drag_listener);
        let drop_listeners = mem::take(&mut self.drop_listeners);
        let click_listeners = mem::take(&mut self.click_listeners);
        let aux_click_listeners = mem::take(&mut self.aux_click_listeners);
        let can_drop_predicate = mem::take(&mut self.can_drop_predicate);

        if !drop_listeners.is_empty() {
            let hitbox = hitbox.clone();
            window.on_mouse_event({
                move |_: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                        return;
                    }
                    let Some(drag_state_type) = cx
                        .active_drag
                        .as_ref()
                        .map(|drag| drag.value.as_ref().type_id())
                    else {
                        return;
                    };
                    if !drop_listeners
                        .iter()
                        .any(|(drop_state_type, _)| *drop_state_type == drag_state_type)
                    {
                        return;
                    }
                    let Some(drag) = cx.active_drag.take() else {
                        return;
                    };
                    let can_drop = can_drop_predicate
                        .as_ref()
                        .is_none_or(|predicate| predicate(drag.value.as_ref(), window, cx));
                    if !can_drop {
                        cx.active_drag = Some(drag);
                        return;
                    }
                    for (drop_state_type, listener) in &drop_listeners {
                        if *drop_state_type == drag_state_type {
                            listener(drag.value.as_ref(), window, cx);
                        }
                    }
                    window.refresh();
                    cx.stop_propagation();
                }
            });
        }

        if let Some(element_state) = element_state {
            if !click_listeners.is_empty()
                || !aux_click_listeners.is_empty()
                || drag_listener.is_some()
            {
                let pending_mouse_down = element_state
                    .pending_mouse_down
                    .get_or_insert_with(Default::default)
                    .clone();

                // Only an element with a drag listener can start a drag.
                if drag_listener.is_some() {
                    window.on_mouse_event({
                        let pending_mouse_down = pending_mouse_down.clone();
                        let hitbox = hitbox.clone();
                        move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                return;
                            }

                            let mut pending_mouse_down = pending_mouse_down.borrow_mut();
                            if let Some(mouse_down) = pending_mouse_down.clone()
                                && !cx.has_active_drag()
                                && (event.position - mouse_down.position).magnitude()
                                    > DRAG_THRESHOLD
                                && let Some(listener) = drag_listener.take()
                                && mouse_down.button == MouseButton::Left
                            {
                                let cursor_offset = event.position - hitbox.origin;
                                let drag = (listener.render)(
                                    listener.value.as_ref(),
                                    cursor_offset,
                                    window,
                                    cx,
                                );
                                let external_payload_source =
                                    listener.external_payload.map(|external_payload| {
                                        let value = listener.value.clone();
                                        Box::new(move |window: &mut Window, cx: &mut App| {
                                            external_payload(value.as_ref(), window, cx)
                                        })
                                            as ExternalDragPayloadSource
                                    });
                                cx.active_drag = Some(AnyDrag {
                                    view: drag,
                                    value: listener.value,
                                    cursor_offset,
                                    cursor_style: drag_cursor_style,
                                    external_payload_source,
                                });
                                pending_mouse_down.take();
                                window.refresh();
                                cx.stop_propagation();
                            }
                        }
                    });
                }

                if is_focused {
                    let pending_keyboard_down = element_state
                        .pending_keyboard_down
                        .get_or_insert_with(Default::default)
                        .clone();
                    // Record the focus generation at which an enter/space key
                    // down event happened on this element. The next key up
                    // event will be mapped to a click event if both of the
                    // following are true:
                    // - no other key events happen in between
                    // - the focus generation is the same (implying focus did not move)
                    //
                    // This design avoids an ABA problem that happens if you
                    // store the focus handle that registered the keypress.
                    window.on_key_event({
                        let pending_keyboard_down = pending_keyboard_down.clone();
                        move |event: &KeyDownEvent, phase, window, _cx| {
                            if phase.bubble() && !window.default_prevented() {
                                let stroke = &event.keystroke;
                                let is_activation_key = (stroke.key.eq("enter")
                                    || stroke.key.eq("space"))
                                    && !stroke.modifiers.modified();
                                *pending_keyboard_down.borrow_mut() =
                                    is_activation_key.then_some(window.focus_generation);
                            }
                        }
                    });

                    // Press enter, space to trigger click, when the element is focused.
                    window.on_key_event({
                        let click_listeners = click_listeners.clone();
                        let hitbox = hitbox.clone();
                        move |event: &KeyUpEvent, phase, window, cx| {
                            if phase.bubble() && !window.default_prevented() {
                                let stroke = &event.keystroke;
                                let keyboard_button = if stroke.key.eq("enter") {
                                    Some(KeyboardButton::Enter)
                                } else if stroke.key.eq("space") {
                                    Some(KeyboardButton::Space)
                                } else {
                                    None
                                };

                                if let Some(button) = keyboard_button
                                    && !stroke.modifiers.modified()
                                {
                                    let pending =
                                        std::mem::take(&mut *pending_keyboard_down.borrow_mut());
                                    if pending != Some(window.focus_generation) {
                                        return;
                                    }

                                    let click_event = ClickEvent::Keyboard(KeyboardClickEvent {
                                        button,
                                        bounds: hitbox.bounds,
                                    });

                                    for listener in &click_listeners {
                                        listener(&click_event, window, cx);
                                    }
                                } else {
                                    // Releasing any other key mid-press means
                                    // this isn't a clean activation, so cancel
                                    // the pending keydown.
                                    *pending_keyboard_down.borrow_mut() = None;
                                }
                            }
                        }
                    });
                }

                // One listener takes both the mouse down and the mouse up
                // that make a click.
                window.on_any_mouse_event({
                    let hitbox = hitbox.clone();
                    let has_aux_click_listeners = !aux_click_listeners.is_empty();
                    let mut captured_mouse_down = None;
                    move |event, phase, window, cx| {
                        if let Some(event) = event.downcast_ref::<MouseDownEvent>()
                            && phase == DispatchPhase::Bubble
                            && (event.button == MouseButton::Left || has_aux_click_listeners)
                            && hitbox.is_hovered(window)
                        {
                            *pending_mouse_down.borrow_mut() = Some(event.clone());
                            window.refresh();
                        }
                        let Some(event) = event.downcast_ref::<MouseUpEvent>() else {
                            return;
                        };
                        match phase {
                            // Clear the pending mouse down during the capture phase,
                            // so that it happens even if another event handler stops
                            // propagation.
                            DispatchPhase::Capture => {
                                let mut pending_mouse_down = pending_mouse_down.borrow_mut();
                                if pending_mouse_down.is_some() && hitbox.is_hovered(window) {
                                    captured_mouse_down = pending_mouse_down.take();
                                    window.refresh();
                                } else if pending_mouse_down.is_some() {
                                    // Clear the pending mouse down event (without firing click handlers)
                                    // if the hitbox is not being hovered.
                                    // This avoids dragging elements that changed their position
                                    // immediately after being clicked.
                                    // See https://github.com/zed-industries/zed/issues/24600 for more details
                                    pending_mouse_down.take();
                                    window.refresh();
                                }
                            }
                            // Fire click handlers during the bubble phase.
                            DispatchPhase::Bubble => {
                                if let Some(mouse_down) = captured_mouse_down.take() {
                                    let btn = mouse_down.button;

                                    let mouse_click = ClickEvent::Mouse(MouseClickEvent {
                                        down: mouse_down,
                                        up: event.clone(),
                                    });

                                    match btn {
                                        MouseButton::Left => {
                                            for listener in &click_listeners {
                                                listener(&mouse_click, window, cx);
                                            }
                                        }
                                        _ => {
                                            for listener in &aux_click_listeners {
                                                listener(&mouse_click, window, cx);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
            }

            if let Some(hover_listener) = self.hover_listener.take() {
                let was_hovered = element_state
                    .hover_listener_state
                    .get_or_insert_with(Default::default)
                    .clone();
                let has_mouse_down = element_state
                    .pending_mouse_down
                    .get_or_insert_with(Default::default)
                    .clone();
                let hover_listener = Rc::new(hover_listener);
                let hover_listener_state = was_hovered.clone();
                let update_hover = move |is_hovered: bool, window: &mut Window, cx: &mut App| {
                    let mut was_hovered = hover_listener_state.borrow_mut();
                    if is_hovered != *was_hovered {
                        *was_hovered = is_hovered;
                        drop(was_hovered);
                        hover_listener(&is_hovered, window, cx);
                    }
                };
                let hover_listener_mode = self.hover_listener_mode;

                if has_mouse_down.borrow().is_none() {
                    let is_hovered =
                        !cx.has_active_drag() && hover_listener_mode.is_hovered(hitbox, window);
                    if is_hovered != *was_hovered.borrow() {
                        let update_hover = update_hover.clone();
                        window.defer(cx, move |window, cx| {
                            update_hover(is_hovered, window, cx);
                        });
                    }
                }

                window.on_mouse_event({
                    let update_hover = update_hover.clone();
                    let hitbox = hitbox.clone();
                    move |_: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble {
                            let is_hovered = has_mouse_down.borrow().is_none()
                                && !cx.has_active_drag()
                                && hover_listener_mode.is_hovered(&hitbox, window);
                            update_hover(is_hovered, window, cx);
                        }
                    }
                });

                // The pointer can leave the window without a final MouseMove, so also
                // clear hover on MouseExited.
                window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble {
                        update_hover(false, window, cx);
                    }
                });
            }

            if let Some(tooltip_builder) = self.tooltip_builder.take() {
                let active_tooltip = element_state
                    .active_tooltip
                    .get_or_insert_with(Default::default)
                    .clone();
                let pending_mouse_down = element_state
                    .pending_mouse_down
                    .get_or_insert_with(Default::default)
                    .clone();
                let tooltip_live_bounds = element_state
                    .tooltip_live_bounds
                    .get_or_insert_with(|| {
                        Rc::new(Cell::new(
                            hitbox.bounds.intersect(&hitbox.content_mask.bounds),
                        ))
                    })
                    .clone();

                let tooltip_is_hoverable = tooltip_builder.hoverable;
                let build_tooltip = Rc::new(move |window: &mut Window, cx: &mut App| {
                    Some(((tooltip_builder.build)(window, cx), tooltip_is_hoverable))
                });
                // Use live clipped bounds instead of testing hitbox since this is called during prepaint.
                let check_is_hovered_during_prepaint = Rc::new({
                    let pending_mouse_down = pending_mouse_down.clone();
                    let tooltip_live_bounds = tooltip_live_bounds.clone();
                    move |window: &Window| {
                        !window.last_input_was_keyboard()
                            && pending_mouse_down.borrow().is_none()
                            && tooltip_live_bounds.get().contains(&window.mouse_position())
                    }
                });
                let check_is_hovered = Rc::new({
                    let hitbox = hitbox.clone();
                    move |window: &Window| {
                        pending_mouse_down.borrow().is_none() && hitbox.is_hovered(window)
                    }
                });
                register_tooltip_mouse_handlers(
                    &active_tooltip,
                    self.tooltip_id,
                    hitbox,
                    build_tooltip,
                    check_is_hovered,
                    check_is_hovered_during_prepaint,
                    self.tooltip_show_delay,
                    window,
                );
            }
        }
    }

    fn paint_keyboard_listeners(&mut self, window: &mut Window, _cx: &mut App) {
        let key_down_listeners = mem::take(&mut self.key_down_listeners);
        let key_up_listeners = mem::take(&mut self.key_up_listeners);
        let modifiers_changed_listeners = mem::take(&mut self.modifiers_changed_listeners);
        let action_listeners = mem::take(&mut self.action_listeners);
        if let Some(context) = self.key_context.clone() {
            window.set_key_context(context);
        }

        for (target_phase, listener) in key_down_listeners {
            window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
                if phase == target_phase {
                    listener(event, window, cx);
                }
            })
        }

        for (target_phase, listener) in key_up_listeners {
            window.on_key_event(move |event: &KeyUpEvent, phase, window, cx| {
                if phase == target_phase {
                    listener(event, window, cx);
                }
            })
        }

        for listener in modifiers_changed_listeners {
            window.on_modifiers_changed(move |event: &ModifiersChangedEvent, window, cx| {
                listener(event, window, cx);
            })
        }

        for (action_type, listener) in action_listeners {
            window.on_action(action_type, listener)
        }
    }

    fn paint_scroll_listener(
        &self,
        hitbox: &Hitbox,
        style: &Style,
        window: &mut Window,
        _cx: &mut App,
    ) {
        if let Some(scroll_offset) = self.scroll_offset.clone() {
            let overflow = style.overflow;
            let allow_concurrent_scroll = style.allow_concurrent_scroll;
            let restrict_scroll_to_axis = style.restrict_scroll_to_axis;
            let line_height = window.line_height();
            let hitbox = hitbox.clone();
            let current_view = window.current_view();
            let subtree = crate::fast::retained::enclosing_retained_subtree(window);
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                    let mut scroll_offset = scroll_offset.borrow_mut();
                    let old_scroll_offset = *scroll_offset;
                    let mut delta = event.delta.pixel_delta(line_height);

                    let mut delta_x = match overflow.x {
                        Overflow::Scroll if !delta.x.is_zero() => delta.x,
                        Overflow::Scroll
                            if !restrict_scroll_to_axis && overflow.y != Overflow::Scroll =>
                        {
                            delta.y
                        }
                        _ => Pixels::ZERO,
                    };
                    let mut delta_y = match overflow.y {
                        Overflow::Scroll if !delta.y.is_zero() => delta.y,
                        Overflow::Scroll
                            if !restrict_scroll_to_axis && overflow.x != Overflow::Scroll =>
                        {
                            delta.x
                        }
                        _ => Pixels::ZERO,
                    };
                    if !allow_concurrent_scroll && !delta_x.is_zero() && !delta_y.is_zero() {
                        if delta_x.abs() > delta_y.abs() {
                            delta_y = Pixels::ZERO;
                        } else {
                            delta_x = Pixels::ZERO;
                        }
                    }
                    scroll_offset.y += delta_y;
                    scroll_offset.x += delta_x;
                    if *scroll_offset != old_scroll_offset {
                        crate::fast::retained::invalidate_retained_subtree(
                            window,
                            subtree.as_ref(),
                        );
                        cx.notify(current_view);
                    }
                }
            });
        }
    }

    /// Called from internal methods that have already called with_element_state.
    fn compute_style_internal(
        &self,
        hitbox: Option<&Hitbox>,
        element_state: Option<&mut InteractiveElementState>,
        window: &mut Window,
        cx: &mut App,
    ) -> Style {
        let mut style = Style::default();
        style.refine(&self.base_style);

        if let Some(focus_handle) = self.tracked_focus_handle.as_ref() {
            if let Some(in_focus_style) = self.in_focus_style.as_ref()
                && focus_handle.within_focused(window, cx)
            {
                style.refine(in_focus_style);
            }

            if let Some(focus_style) = self.focus_style.as_ref()
                && focus_handle.is_focused(window)
            {
                style.refine(focus_style);
            }

            if let Some(focus_visible_style) = self.focus_visible_style.as_ref()
                && focus_handle.is_focused(window)
                && window.last_input_was_keyboard()
            {
                style.refine(focus_visible_style);
            }
        }

        if !cx.has_active_drag() {
            if let Some(group_hover) = self.group_hover_style.as_ref() {
                let is_group_hovered =
                    if let Some(group_hitbox_id) = GroupHitboxes::get(&group_hover.group, cx) {
                        !window.last_input_was_touch() && group_hitbox_id.is_hovered(window)
                    } else if let Some(element_state) = element_state.as_ref() {
                        !window.last_input_was_touch()
                            && element_state
                                .hover_state
                                .as_ref()
                                .map(|state| state.borrow().group)
                                .unwrap_or(false)
                    } else {
                        false
                    };

                if is_group_hovered {
                    style.refine(&group_hover.style);
                }
            }

            if let Some(hover_style) = self.hover_style.as_ref() {
                let is_hovered = if let Some(hitbox) = hitbox {
                    !window.last_input_was_touch() && hitbox.is_hovered(window)
                } else if let Some(element_state) = element_state.as_ref() {
                    !window.last_input_was_touch()
                        && element_state
                            .hover_state
                            .as_ref()
                            .map(|state| state.borrow().element)
                            .unwrap_or(false)
                } else {
                    false
                };

                if is_hovered {
                    style.refine(hover_style);
                }
            }
        }

        if let Some(hitbox) = hitbox {
            if let Some(drag) = cx.active_drag.take() {
                let mut can_drop = true;
                if let Some(can_drop_predicate) = &self.can_drop_predicate {
                    can_drop = can_drop_predicate(drag.value.as_ref(), window, cx);
                }

                if can_drop {
                    for (state_type, group_drag_style) in &self.group_drag_over_styles {
                        if let Some(group_hitbox_id) =
                            GroupHitboxes::get(&group_drag_style.group, cx)
                            && *state_type == drag.value.as_ref().type_id()
                            && group_hitbox_id.is_hovered(window)
                        {
                            style.refine(&group_drag_style.style);
                        }
                    }

                    for (state_type, build_drag_over_style) in &self.drag_over_styles {
                        if *state_type == drag.value.as_ref().type_id() && hitbox.is_hovered(window)
                        {
                            style.refine(&build_drag_over_style(drag.value.as_ref(), window, cx));
                        }
                    }
                }

                style.mouse_cursor = drag.cursor_style;
                cx.active_drag = Some(drag);
            }
        }

        style
    }
}

/// The per-frame state of an interactive element. Used for tracking stateful interactions like clicks
/// and scroll offsets.
#[derive(Default)]
pub struct InteractiveElementState {
    pub(crate) focus_handle: Option<FocusHandle>,
    pub(crate) hover_state: Option<Rc<RefCell<ElementHoverState>>>,
    pub(crate) hover_listener_state: Option<Rc<RefCell<bool>>>,
    pub(crate) pending_mouse_down: Option<Rc<RefCell<Option<MouseDownEvent>>>>,
    /// Set to the window's [`focus_generation`](crate::Window::focus_generation)
    /// when an Enter/Space keydown is received while this element is focused,
    /// recording that we are waiting for the matching keyup to fire a keyboard
    /// click. On keyup the click only fires if the stored generation still
    /// matches the window's current one, i.e. focus never moved during the
    /// press (mirroring the browser clearing a control's pressed state on
    /// blur). `None` means no activation key is pending.
    pub(crate) pending_keyboard_down: Option<Rc<RefCell<Option<u64>>>>,
    pub(crate) scroll_offset: Option<Rc<RefCell<Point<Pixels>>>>,
    pub(crate) active_tooltip: Option<Rc<RefCell<Option<ActiveTooltip>>>>,
    tooltip_live_bounds: Option<Rc<Cell<Bounds<Pixels>>>>,
}

/// Whether or not the element or a group that contains it is hovered.
#[derive(Copy, Clone, Default, Eq, PartialEq)]
pub struct ElementHoverState {
    /// True if this element's group is hovered, false otherwise
    pub group: bool,

    /// True if this element is hovered, false otherwise
    pub element: bool,
}

#[derive(Copy, Clone)]
pub(crate) struct PendingTooltipConfirm {
    raw_bounds: Bounds<Pixels>,
    clipped_bounds: Bounds<Pixels>,
    hitbox_id: HitboxId,
    cancel_gen: u64,
}

impl PendingTooltipConfirm {
    fn sync_hitbox(
        &mut self,
        bounds: Bounds<Pixels>,
        clipped_bounds: Option<Bounds<Pixels>>,
        hitbox: Option<&Hitbox>,
    ) -> bool {
        match hitbox {
            Some(hitbox)
                if clipped_bounds == Some(self.clipped_bounds) && bounds == self.raw_bounds =>
            {
                self.hitbox_id = hitbox.id;
                true
            }
            _ => false,
        }
    }

    fn is_valid(&self, window: &Window, cx: &App) -> bool {
        window.tooltip_cancel_generation == self.cancel_gen
            && !window.last_input_was_keyboard()
            && !window.last_input_was_touch()
            && !cx.has_active_drag()
            && self.hitbox_id.hit_test(window)
    }
}

fn cancel_stale_waiting_tooltip(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    window: &Window,
) {
    if matches!(
        active_tooltip.borrow().as_ref(),
        Some(ActiveTooltip::WaitingForShow { pending, .. })
            if pending.cancel_gen != window.tooltip_cancel_generation
    ) {
        active_tooltip.borrow_mut().take();
    }
}

pub(crate) enum ActiveTooltip {
    /// Currently delaying before showing the tooltip.
    WaitingForShow {
        _task: Task<()>,
        pending: PendingTooltipConfirm,
    },
    /// Tooltip is visible, element was hovered or for hoverable tooltips, the tooltip was hovered.
    Visible {
        tooltip: AnyTooltip,
        is_hoverable: bool,
        unconfirmed: Option<PendingTooltipConfirm>,
    },
    /// Tooltip is visible and hoverable, but the mouse is no longer hovering. Currently delaying
    /// before hiding it.
    WaitingForHide {
        tooltip: AnyTooltip,
        _task: Task<()>,
    },
}

pub(crate) fn clear_active_tooltip(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    window: &mut Window,
) {
    match active_tooltip.borrow_mut().take() {
        None => {}
        Some(ActiveTooltip::WaitingForShow { .. }) => {}
        Some(ActiveTooltip::Visible { .. }) => window.refresh(),
        Some(ActiveTooltip::WaitingForHide { .. }) => window.refresh(),
    }
}

pub(crate) fn clear_active_tooltip_if_not_hoverable(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    window: &mut Window,
) {
    let should_clear = match active_tooltip.borrow().as_ref() {
        None => false,
        Some(ActiveTooltip::WaitingForShow { .. }) => true,
        Some(ActiveTooltip::Visible { is_hoverable, .. }) => !is_hoverable,
        Some(ActiveTooltip::WaitingForHide { .. }) => false,
    };
    if should_clear {
        clear_active_tooltip(active_tooltip, window);
    }
}

pub(crate) fn sync_tooltip_on_prepaint(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    live_bounds_cell: Option<&Rc<Cell<Bounds<Pixels>>>>,
    bounds: Bounds<Pixels>,
    visible: bool,
    hitbox: Option<&Hitbox>,
    window: &mut Window,
) -> Option<TooltipId> {
    let clipped_bounds = visible.then(|| bounds.intersect(&window.content_mask().bounds));
    if let Some(cell) = live_bounds_cell {
        cell.set(clipped_bounds.unwrap_or_default());
    }
    let mut cancel = false;
    let mut tooltip = None;
    let mut needs_confirm = false;
    match active_tooltip.borrow_mut().as_mut() {
        None => {}
        Some(ActiveTooltip::WaitingForShow { pending, .. }) => {
            if !pending.sync_hitbox(bounds, clipped_bounds, hitbox) {
                cancel = true;
            }
        }
        Some(ActiveTooltip::Visible {
            tooltip: active,
            unconfirmed,
            ..
        }) => {
            if let Some(confirm) = unconfirmed.as_mut() {
                if confirm.sync_hitbox(bounds, clipped_bounds, hitbox) {
                    needs_confirm = true;
                    tooltip = Some(active.clone());
                } else {
                    cancel = true;
                }
            } else {
                tooltip = Some(active.clone());
            }
        }
        Some(ActiveTooltip::WaitingForHide {
            tooltip: active, ..
        }) => tooltip = Some(active.clone()),
    }
    if cancel {
        active_tooltip.borrow_mut().take();
        return None;
    }
    let tooltip = tooltip?;
    let confirm = needs_confirm.then(|| {
        let active_tooltip = active_tooltip.clone();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            let pending = match active_tooltip.borrow_mut().as_mut() {
                Some(ActiveTooltip::Visible { unconfirmed, .. }) => unconfirmed.take(),
                Some(ActiveTooltip::WaitingForHide { .. }) => return true,
                _ => return false,
            };
            let Some(pending) = pending else {
                return true;
            };
            let valid = pending.is_valid(window, cx);
            if !valid {
                active_tooltip.borrow_mut().take();
            }
            valid
        }) as Rc<dyn Fn(&mut Window, &mut App) -> bool>
    });
    Some(window.set_tooltip_with_confirm(tooltip, confirm))
}

pub(crate) fn register_tooltip_mouse_handlers(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    tooltip_id: Option<TooltipId>,
    hitbox: &Hitbox,
    build_tooltip: Rc<dyn Fn(&mut Window, &mut App) -> Option<(AnyView, bool)>>,
    check_is_hovered: Rc<dyn Fn(&Window) -> bool>,
    check_is_hovered_during_prepaint: Rc<dyn Fn(&Window) -> bool>,
    show_delay: Option<Duration>,
    window: &mut Window,
) {
    let current_view = window.current_view();
    let show_delay = show_delay.unwrap_or(DEFAULT_TOOLTIP_SHOW_DELAY);

    window.on_mouse_event({
        let active_tooltip = active_tooltip.clone();
        let hitbox = hitbox.clone();
        let build_tooltip = build_tooltip.clone();
        let check_is_hovered = check_is_hovered.clone();
        let check_is_hovered_during_prepaint = check_is_hovered_during_prepaint.clone();
        move |_: &MouseMoveEvent, phase, window, cx| {
            handle_tooltip_mouse_move(
                &active_tooltip,
                &hitbox,
                &build_tooltip,
                &check_is_hovered,
                &check_is_hovered_during_prepaint,
                tooltip_id,
                current_view,
                phase,
                show_delay,
                window,
                cx,
            )
        }
    });

    window.on_any_mouse_event({
        let active_tooltip = active_tooltip.clone();
        move |event, phase, window: &mut Window, _cx| {
            if !phase.capture() {
                return;
            }
            if event.is::<MouseExitEvent>() {
                if matches!(
                    active_tooltip.borrow().as_ref(),
                    Some(
                        ActiveTooltip::WaitingForShow { .. }
                            | ActiveTooltip::Visible {
                                unconfirmed: Some(_),
                                ..
                            }
                    )
                ) {
                    active_tooltip.borrow_mut().take();
                }
            } else if (event.is::<MouseDownEvent>() || event.is::<ScrollEvent>())
                && !tooltip_id.is_some_and(|tooltip_id| tooltip_id.is_hovered(window))
            {
                clear_active_tooltip_if_not_hoverable(&active_tooltip, window);
            }
        }
    });
}

/// Handles displaying tooltips when an element is hovered.
///
/// The mouse hovering logic also relies on being called from window prepaint in order to handle the
/// case where the element the tooltip is on is not rendered - in that case its mouse listeners are
/// also not registered. During window prepaint, the hitbox information is not available, so
/// `check_is_hovered_during_prepaint` is used which bases the check off of the absolute bounds of
/// the element.
///
/// TODO: There's a minor bug due to the use of absolute bounds while checking during prepaint - it
/// does not know if the hitbox is occluded. In the case where a tooltip gets displayed and then
/// gets occluded after display, it will stick around until the mouse exits the hover bounds.
fn handle_tooltip_mouse_move(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    hitbox: &Hitbox,
    build_tooltip: &Rc<dyn Fn(&mut Window, &mut App) -> Option<(AnyView, bool)>>,
    check_is_hovered: &Rc<dyn Fn(&Window) -> bool>,
    check_is_hovered_during_prepaint: &Rc<dyn Fn(&Window) -> bool>,
    tooltip_id: Option<TooltipId>,
    current_view: EntityId,
    phase: DispatchPhase,
    show_delay: Duration,
    window: &mut Window,
    cx: &mut App,
) {
    // Separates logic for what mutation should occur from applying it, to avoid overlapping
    // RefCell borrows.
    enum Action {
        None,
        CancelShow,
        ScheduleShow,
        CheckVisible,
    }

    cancel_stale_waiting_tooltip(active_tooltip, window);

    let action = match active_tooltip.borrow().as_ref() {
        None => {
            let is_hovered = check_is_hovered(window);
            if is_hovered && phase.bubble() {
                Action::ScheduleShow
            } else {
                Action::None
            }
        }
        Some(ActiveTooltip::WaitingForShow { .. }) => {
            let is_hovered = check_is_hovered(window);
            if is_hovered {
                Action::None
            } else {
                Action::CancelShow
            }
        }
        Some(ActiveTooltip::Visible { is_hoverable, .. }) => {
            if phase.capture()
                && !check_is_hovered(window)
                && (!*is_hoverable
                    || !tooltip_id.is_some_and(|tooltip_id| tooltip_id.is_hovered(window)))
            {
                Action::CheckVisible
            } else {
                Action::None
            }
        }
        Some(ActiveTooltip::WaitingForHide { .. }) => {
            if phase.capture()
                && (check_is_hovered(window)
                    || tooltip_id.is_some_and(|tooltip_id| tooltip_id.is_hovered(window)))
            {
                Action::CheckVisible
            } else {
                Action::None
            }
        }
    };

    match action {
        Action::None => {}
        Action::CancelShow => {
            // Cancel waiting to show tooltip when it is no longer hovered.
            active_tooltip.borrow_mut().take();
        }
        Action::ScheduleShow => {
            let pending = PendingTooltipConfirm {
                raw_bounds: hitbox.bounds,
                clipped_bounds: hitbox.bounds.intersect(&hitbox.content_mask.bounds),
                hitbox_id: hitbox.id,
                cancel_gen: window.tooltip_cancel_generation,
            };
            let delayed_show_task = window.spawn(cx, {
                let weak_active_tooltip = Rc::downgrade(active_tooltip);
                let build_tooltip = build_tooltip.clone();
                let check_is_hovered_during_prepaint = check_is_hovered_during_prepaint.clone();
                async move |cx| {
                    cx.background_executor().timer(show_delay).await;
                    let Some(active_tooltip) = weak_active_tooltip.upgrade() else {
                        return;
                    };
                    cx.update(|window, cx| {
                        let current = match active_tooltip.borrow().as_ref() {
                            Some(ActiveTooltip::WaitingForShow { pending: cur, .. })
                                if cur.cancel_gen == pending.cancel_gen =>
                            {
                                *cur
                            }
                            _ => return,
                        };
                        if !current.is_valid(window, cx)
                            || !check_is_hovered_during_prepaint(window)
                        {
                            active_tooltip.borrow_mut().take();
                            return;
                        }
                        show_tooltip(
                            &active_tooltip,
                            &build_tooltip,
                            &check_is_hovered_during_prepaint,
                            current,
                            window,
                            cx,
                        );
                    })
                    .ok();
                }
            });
            active_tooltip
                .borrow_mut()
                .replace(ActiveTooltip::WaitingForShow {
                    _task: delayed_show_task,
                    pending,
                });
        }
        Action::CheckVisible => cx.notify(current_view),
    }
}

fn show_tooltip(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    build_tooltip: &Rc<dyn Fn(&mut Window, &mut App) -> Option<(AnyView, bool)>>,
    check_is_hovered_during_prepaint: &Rc<dyn Fn(&Window) -> bool>,
    pending: PendingTooltipConfirm,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let new_tooltip = build_tooltip(window, cx).map(|(view, tooltip_is_hoverable)| {
        let weak_active_tooltip = Rc::downgrade(active_tooltip);
        let check_is_hovered_during_prepaint = check_is_hovered_during_prepaint.clone();
        ActiveTooltip::Visible {
            tooltip: AnyTooltip {
                view,
                mouse_position: window.mouse_position(),
                check_visible_and_update: Rc::new(move |tooltip_bounds, window, cx| {
                    let Some(active_tooltip) = weak_active_tooltip.upgrade() else {
                        return false;
                    };
                    handle_tooltip_check_visible_and_update(
                        &active_tooltip,
                        tooltip_is_hoverable,
                        &check_is_hovered_during_prepaint,
                        tooltip_bounds,
                        window,
                        cx,
                    )
                }),
            },
            is_hoverable: tooltip_is_hoverable,
            unconfirmed: Some(pending),
        }
    });
    if !matches!(
        active_tooltip.borrow().as_ref(),
        Some(ActiveTooltip::WaitingForShow { pending: cur, .. })
            if cur.cancel_gen == pending.cancel_gen
    ) {
        return false;
    }
    let did_show = new_tooltip.is_some();
    *active_tooltip.borrow_mut() = new_tooltip;
    if did_show {
        window.refresh();
    }
    did_show
}

/// Returns a callback which will be called by window prepaint to update tooltip visibility. The
/// purpose of doing this logic here instead of the mouse move handler is that the mouse move
/// handler won't get called when the element is not painted (e.g. via use of `visible_on_hover`).
fn handle_tooltip_check_visible_and_update(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    tooltip_is_hoverable: bool,
    check_is_hovered: &Rc<dyn Fn(&Window) -> bool>,
    tooltip_bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    // Separates logic for what mutation should occur from applying it, to avoid overlapping RefCell
    // borrows.
    enum Action {
        None,
        Hide,
        ScheduleHide(AnyTooltip),
        CancelHide(AnyTooltip),
    }

    let is_hovered = check_is_hovered(window)
        || (tooltip_is_hoverable && tooltip_bounds.contains(&window.mouse_position()));
    cancel_stale_waiting_tooltip(active_tooltip, window);

    let action = match active_tooltip.borrow().as_ref() {
        Some(ActiveTooltip::Visible { tooltip, .. }) => {
            if is_hovered {
                Action::None
            } else {
                if tooltip_is_hoverable {
                    Action::ScheduleHide(tooltip.clone())
                } else {
                    Action::Hide
                }
            }
        }
        Some(ActiveTooltip::WaitingForHide { tooltip, .. }) => {
            if is_hovered {
                Action::CancelHide(tooltip.clone())
            } else {
                Action::None
            }
        }
        None | Some(ActiveTooltip::WaitingForShow { .. }) => Action::None,
    };

    match action {
        Action::None => {}
        Action::Hide => clear_active_tooltip(active_tooltip, window),
        Action::ScheduleHide(tooltip) => {
            let delayed_hide_task = window.spawn(cx, {
                let weak_active_tooltip = Rc::downgrade(active_tooltip);
                async move |cx| {
                    cx.background_executor()
                        .timer(HOVERABLE_TOOLTIP_HIDE_DELAY)
                        .await;
                    let Some(active_tooltip) = weak_active_tooltip.upgrade() else {
                        return;
                    };
                    if active_tooltip.borrow_mut().take().is_some() {
                        cx.update(|window, _cx| window.refresh()).ok();
                    }
                }
            });
            active_tooltip
                .borrow_mut()
                .replace(ActiveTooltip::WaitingForHide {
                    tooltip,
                    _task: delayed_hide_task,
                });
        }
        Action::CancelHide(tooltip) => {
            // Cancel waiting to hide tooltip when it becomes hovered.
            active_tooltip.borrow_mut().replace(ActiveTooltip::Visible {
                tooltip,
                is_hoverable: true,
                unconfirmed: None,
            });
        }
    }

    active_tooltip.borrow().is_some()
}

#[derive(Default)]
pub(crate) struct GroupHitboxes(HashMap<SharedString, SmallVec<[HitboxId; 1]>>);

impl Global for GroupHitboxes {}

impl GroupHitboxes {
    pub fn get(name: &SharedString, cx: &mut App) -> Option<HitboxId> {
        cx.default_global::<Self>()
            .0
            .get(name)
            .and_then(|bounds_stack| bounds_stack.last())
            .cloned()
    }

    pub fn push(name: SharedString, hitbox_id: HitboxId, cx: &mut App) {
        cx.default_global::<Self>()
            .0
            .entry(name)
            .or_default()
            .push(hitbox_id);
    }

    pub fn pop(name: &SharedString, cx: &mut App) {
        let groups = &mut cx.default_global::<Self>().0;
        if let Some(stack) = groups.get_mut(name) {
            stack.pop();
            if stack.is_empty() {
                groups.remove(name);
            }
        }
    }
}

/// A wrapper around an element that can store state, produced after assigning an ElementId.
pub struct Stateful<E> {
    pub(crate) element: E,
}

impl<E> Styled for Stateful<E>
where
    E: Styled,
{
    fn style(&mut self) -> &mut StyleRefinement {
        self.element.style()
    }
}

impl<E> StatefulInteractiveElement for Stateful<E>
where
    E: Element,
    Self: InteractiveElement,
{
}

impl<E> InteractiveElement for Stateful<E>
where
    E: InteractiveElement,
{
    fn interactivity(&mut self) -> &mut Interactivity {
        self.element.interactivity()
    }
}

impl<E> Element for Stateful<E>
where
    E: Element,
{
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.element.id()
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.element.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.element.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> E::PrepaintState {
        self.element
            .prepaint(id, inspector_id, bounds, state, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.paint(
            id,
            inspector_id,
            bounds,
            request_layout,
            prepaint,
            window,
            cx,
        );
    }
}

impl<E> ParentElement for Stateful<E>
where
    E: ParentElement,
{
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.element.extend(elements)
    }

    fn push_child(&mut self, child: AnyElement) {
        self.element.push_child(child)
    }

    fn reserve_children(&mut self, additional: usize) {
        self.element.reserve_children(additional)
    }
}

/// Represents an element that can be scrolled *to* in its parent element.
/// Contrary to [ScrollHandle::scroll_to_active_item], an anchored element does not have to be an immediate child of the parent.
#[derive(Clone)]
pub struct ScrollAnchor {
    handle: ScrollHandle,
    last_origin: Rc<RefCell<Point<Pixels>>>,
}

impl ScrollAnchor {}

#[derive(Default, Debug)]
pub(crate) struct ScrollHandleState {
    pub(crate) offset: Rc<RefCell<Point<Pixels>>>,
    bounds: Bounds<Pixels>,
    pub(crate) max_offset: Point<Pixels>,
    child_bounds: Vec<Bounds<Pixels>>,
    pub(crate) scroll_to_bottom: bool,
    overflow: Point<Overflow>,
    active_item: Option<ScrollActiveItem>,
    pub(crate) version: crate::fast::dependencies::StateVersion,
}

#[derive(Default, Debug, Clone, Copy)]
struct ScrollActiveItem {
    index: usize,
    strategy: ScrollStrategy,
}

#[derive(Default, Debug, Clone, Copy)]
enum ScrollStrategy {
    #[default]
    FirstVisible,
    Top,
}

/// A handle to the scrollable aspects of an element.
/// Used for accessing scroll state, like the current scroll offset,
/// and for mutating the scroll state, like scrolling to a specific child.
#[derive(Clone, Debug)]
pub struct ScrollHandle(pub(crate) Rc<RefCell<ScrollHandleState>>);

impl Default for ScrollHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollHandle {
    /// Construct a new scroll handle.
    pub fn new() -> Self {
        Self(Rc::default())
    }

    /// Get the current scroll offset.
    pub fn offset(&self) -> Point<Pixels> {
        *self.0.borrow().offset.borrow()
    }

    /// Get the maximum scroll offset.
    pub fn max_offset(&self) -> Point<Pixels> {
        self.0.borrow().max_offset
    }

    /// Return the bounds into which this child is painted
    pub fn bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().bounds
    }

    /// Scrolls the minimal amount to either ensure that the child is
    /// fully visible or the top element of the view depends on the
    /// scroll strategy
    fn scroll_to_active_item(&self) {
        let mut state = self.0.borrow_mut();

        let Some(active_item) = state.active_item else {
            return;
        };

        let active_item = match state.child_bounds.get(active_item.index) {
            Some(bounds) => {
                let mut scroll_offset = state.offset.borrow_mut();

                match active_item.strategy {
                    ScrollStrategy::FirstVisible => {
                        if state.overflow.y == Overflow::Scroll {
                            let child_height = bounds.size.height;
                            let viewport_height = state.bounds.size.height;
                            if child_height > viewport_height {
                                scroll_offset.y = state.bounds.top() - bounds.top();
                            } else if bounds.top() + scroll_offset.y < state.bounds.top() {
                                scroll_offset.y = state.bounds.top() - bounds.top();
                            } else if bounds.bottom() + scroll_offset.y > state.bounds.bottom() {
                                scroll_offset.y = state.bounds.bottom() - bounds.bottom();
                            }
                        }
                    }
                    ScrollStrategy::Top => {
                        scroll_offset.y = state.bounds.top() - bounds.top();
                    }
                }

                if state.overflow.x == Overflow::Scroll {
                    let child_width = bounds.size.width;
                    let viewport_width = state.bounds.size.width;
                    if child_width > viewport_width {
                        scroll_offset.x = state.bounds.left() - bounds.left();
                    } else if bounds.left() + scroll_offset.x < state.bounds.left() {
                        scroll_offset.x = state.bounds.left() - bounds.left();
                    } else if bounds.right() + scroll_offset.x > state.bounds.right() {
                        scroll_offset.x = state.bounds.right() - bounds.right();
                    }
                }
                None
            }
            None => Some(active_item),
        };
        state.active_item = active_item;
    }

    /// Scrolls to the bottom.
    pub fn scroll_to_bottom(&self) {
        let mut state = self.0.borrow_mut();
        state.scroll_to_bottom = true;
    }
}

#[cfg(all(test, feature = "harness"))]
mod tests {
    use super::GroupHitboxes;
    use crate::{Application, HeadlessPlatform, HitboxId, SharedString};

    #[test]
    fn group_hitboxes_pop_removes_the_emptied_group() {
        let platform = HeadlessPlatform::new(8, 8, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        app.update(|cx| {
            let (row, id) = (SharedString::from("row"), HitboxId::placeholder());
            GroupHitboxes::push(row.clone(), id, cx);
            GroupHitboxes::push(row.clone(), id, cx);
            GroupHitboxes::pop(&row, cx);
            assert_eq!(GroupHitboxes::get(&row, cx), Some(id));
            GroupHitboxes::pop(&row, cx);
            assert!(cx.default_global::<GroupHitboxes>().0.is_empty());
        });
    }
}

#[cfg(test)]
mod arena_or_heap_tests {
    use super::*;
    use crate::window::ElementArenaScope;
    use std::cell::RefCell;

    #[test]
    fn arena_or_heap_uses_arena_during_draw_and_heap_outside_draw() {
        let outside = ArenaOrHeap::arena(|| 42usize);
        assert!(matches!(outside, ArenaOrHeap::Heap(_)));
        assert_eq!(*outside, 42);

        let arena = RefCell::new(crate::Arena::new(4096));
        let scope = ElementArenaScope::enter(&arena);
        let inside = ArenaOrHeap::arena(|| 99usize);
        assert!(matches!(inside, ArenaOrHeap::Arena(_)));
        assert_eq!(*inside, 99);
        let styled = div().hover(|s| s).focus(|s| s);
        assert!(matches!(styled.interactivity, ArenaOrHeap::Arena(_)));
        assert!(matches!(
            styled.interactivity.hover_style,
            Some(ArenaOrHeap::Arena(_))
        ));
        assert!(matches!(
            styled.interactivity.focus_style,
            Some(ArenaOrHeap::Arena(_))
        ));
        drop(styled);
        drop(inside);
        let _clear = scope.exit(&arena);
        arena.borrow_mut().clear();

        let after = ArenaOrHeap::arena(|| 7usize);
        assert!(matches!(after, ArenaOrHeap::Heap(_)));
        assert_eq!(*after, 7);
    }
}

#[cfg(test)]
mod hover_watch_tests {
    use super::*;
    use crate::{
        AppContext, Application, Bounds, HeadlessPlatform, IntoElement, Modifiers, MouseButton,
        MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, WindowBounds, WindowOptions,
        point, px, rgb, size,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    const HOVER_COLOR: u32 = 0xff3366;

    #[derive(Clone, Copy)]
    enum WatchKind {
        Element,
        Group,
    }

    #[derive(Clone, Copy)]
    enum EntryKind {
        ClickWithoutMove,
        MountUnderPointer,
    }

    struct HoverView {
        kind: WatchKind,
        mounted: bool,
        renders: Rc<Cell<usize>>,
    }

    impl crate::Render for HoverView {
        fn render(
            &mut self,
            _window: &mut Window,
            cx: &mut crate::Context<Self>,
        ) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            let mut root = div().size_full().relative();
            if self.mounted {
                let target = match self.kind {
                    WatchKind::Element => div()
                        .id("hover-target")
                        .absolute()
                        .left(px(10.0))
                        .top(px(10.0))
                        .w(px(40.0))
                        .h(px(40.0))
                        .hover(|s| s.bg(rgb(HOVER_COLOR)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _, _, cx| {
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                    WatchKind::Group => div()
                        .group("hover-group")
                        .absolute()
                        .left(px(10.0))
                        .top(px(10.0))
                        .w(px(40.0))
                        .h(px(40.0))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _, _, cx| {
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .id("group-hover-target")
                                .size_full()
                                .group_hover("hover-group", |s| s.bg(rgb(HOVER_COLOR))),
                        )
                        .into_any_element(),
                };
                root = root.child(target);
            }
            root
        }
    }

    #[test]
    fn hover_watch_leaves_after_click_or_mount_under_pointer_without_idle_redraws()
    -> crate::Result<()> {
        let cases = [
            (
                "element-click",
                WatchKind::Element,
                EntryKind::ClickWithoutMove,
            ),
            (
                "element-mount",
                WatchKind::Element,
                EntryKind::MountUnderPointer,
            ),
            ("group-click", WatchKind::Group, EntryKind::ClickWithoutMove),
            (
                "group-mount",
                WatchKind::Group,
                EntryKind::MountUnderPointer,
            ),
        ];

        for (label, kind, entry) in cases {
            let platform = HeadlessPlatform::new(128, 96, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let renders = Rc::new(Cell::new(0));
            let wakes = Rc::new(Cell::new(0));
            let handle = app.update(|cx| {
                let handle = cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(128.0), px(96.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|_| HoverView {
                            kind,
                            mounted: matches!(entry, EntryKind::ClickWithoutMove),
                            renders: renders.clone(),
                        })
                    },
                )?;
                let wakes = wakes.clone();
                handle.update(cx, |_, window, _| {
                    window.invalidator.set_platform_waker(Some(Rc::new(move || {
                        wakes.set(wakes.get() + 1);
                    })));
                })?;
                Ok::<_, anyhow::Error>(handle)
            })?;
            let window = &platform.windows()[0];
            let has_hover_paint = |app: &crate::ApplicationHandle| -> crate::Result<bool> {
                app.update(|cx| {
                    handle.update(cx, |_, window, _| {
                        window
                            .rendered_frame
                            .scene
                            .quads
                            .iter()
                            .any(|quad| quad.background == rgb(HOVER_COLOR).into())
                    })
                })
            };
            let is_dirty = |app: &crate::ApplicationHandle| -> crate::Result<bool> {
                app.update(|cx| handle.update(cx, |_, window, _| window.invalidator.is_dirty()))
            };
            let watched_state = |app: &crate::ApplicationHandle| -> crate::Result<bool> {
                app.update(|cx| {
                    handle.update(cx, |_, window, _| {
                        window
                            .rendered_frame
                            .hover_watches
                            .iter()
                            .find_map(|watch| match (&kind, &watch.target) {
                                (WatchKind::Element, HoverWatchTarget::Element(s)) => {
                                    Some(s.borrow().element)
                                }
                                (WatchKind::Group, HoverWatchTarget::Group(s)) => {
                                    Some(s.borrow().group)
                                }
                                _ => None,
                            })
                            .expect("expected hover watch for target")
                    })
                })
            };

            // Initial frame with pointer at (0, 0), outside the target.
            window.request_frame();
            assert!(
                !has_hover_paint(&app)?,
                "{label}: initial frame not hovered"
            );

            let inside = point(px(25.0), px(25.0));
            match entry {
                EntryKind::ClickWithoutMove => {
                    window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: inside,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    }));
                    window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: inside,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                    }));
                }
                EntryKind::MountUnderPointer => {
                    window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                        position: inside,
                        pressed_button: None,
                        modifiers: Modifiers::none(),
                    }));
                    app.update(|cx| {
                        handle.update(cx, |view, _, cx| {
                            view.mounted = true;
                            cx.notify();
                        })
                    })?;
                }
            }

            window.request_frame();
            assert!(
                has_hover_paint(&app)?,
                "{label}: target paints hovered when pointer is over it"
            );
            assert!(
                watched_state(&app)?,
                "{label}: hover watch state matches hovered paint"
            );
            assert!(!is_dirty(&app)?, "{label}: clean after hovered paint");

            // Move pointer straight to empty canvas with no hover watches.
            let renders_before_leave = renders.get();
            window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(110.0), px(80.0)),
                pressed_button: None,
                modifiers: Modifiers::none(),
            }));
            assert!(
                is_dirty(&app)?,
                "{label}: moving to empty canvas must mark window dirty"
            );
            window.request_frame();
            assert_eq!(
                renders.get(),
                renders_before_leave + 1,
                "{label}: leaving hover triggers exactly one redraw"
            );
            assert!(
                !has_hover_paint(&app)?,
                "{label}: hover style clears after moving to empty canvas"
            );
            assert!(
                !watched_state(&app)?,
                "{label}: hover watch state clears after leaving"
            );
            assert!(!is_dirty(&app)?, "{label}: clean after leave redraw");

            // Moving around on empty canvas must not trigger any extra redraws.
            let wakes_after_leave = wakes.get();
            for pos in [point(px(115.0), px(80.0)), point(px(120.0), px(85.0))] {
                window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: pos,
                    pressed_button: None,
                    modifiers: Modifiers::none(),
                }));
                assert!(
                    !is_dirty(&app)?,
                    "{label}: empty canvas move at {pos:?} must stay clean"
                );
            }
            assert_eq!(
                wakes.get(),
                wakes_after_leave,
                "{label}: zero extra platform wakes on empty canvas"
            );
        }
        Ok(())
    }

    #[test]
    fn drop_rejection_bubbles_to_ancestor_and_multiple_same_type_listeners_all_fire()
    -> crate::Result<()> {
        struct DropToken(u32);
        struct OtherToken;
        struct DummyDragView;
        impl crate::Render for DummyDragView {
            fn render(&mut self, _: &mut Window, _: &mut crate::Context<Self>) -> impl IntoElement {
                div()
            }
        }

        // Case 1: child can_drop returns false -> drag is restored and bubbles to parent on_drop.
        let child_hits = Rc::new(Cell::new(0usize));
        let parent_hits = Rc::new(Cell::new(0usize));
        let predicate_hits = Rc::new(Cell::new(0usize));
        struct BubbleDropView {
            child_hits: Rc<Cell<usize>>,
            parent_hits: Rc<Cell<usize>>,
            predicate_hits: Rc<Cell<usize>>,
        }
        impl crate::Render for BubbleDropView {
            fn render(&mut self, _: &mut Window, _: &mut crate::Context<Self>) -> impl IntoElement {
                let child_hits = self.child_hits.clone();
                let parent_hits = self.parent_hits.clone();
                let predicate_hits = self.predicate_hits.clone();
                div()
                    .size_full()
                    .on_drop::<DropToken>(move |token, _, _| {
                        assert_eq!(token.0, 42);
                        parent_hits.set(parent_hits.get() + 1);
                    })
                    .child(
                        div()
                            .size_full()
                            .can_drop(move |_, _, _| {
                                predicate_hits.set(predicate_hits.get() + 1);
                                false
                            })
                            .on_drop::<DropToken>(move |_, _, _| {
                                child_hits.set(child_hits.get() + 1);
                            }),
                    )
            }
        }

        let platform = HeadlessPlatform::new(100, 100, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let _handle = app.update(|cx| {
            let drag_view = cx.new(|_| DummyDragView);
            cx.active_drag = Some(AnyDrag {
                view: drag_view.into(),
                value: Arc::new(DropToken(42)),
                cursor_offset: Point::default(),
                cursor_style: None,
                external_payload_source: None,
            });
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(100.0), px(100.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|_| BubbleDropView {
                        child_hits: child_hits.clone(),
                        parent_hits: parent_hits.clone(),
                        predicate_hits: predicate_hits.clone(),
                    })
                },
            )
        })?;
        let window = &platform.windows()[0];
        window.request_frame();
        predicate_hits.set(0);
        window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(50.0), px(50.0)),
            modifiers: Modifiers::none(),
            click_count: 1,
        }));
        assert_eq!(
            predicate_hits.get(),
            1,
            "child can_drop predicate must run once"
        );
        assert_eq!(child_hits.get(), 0, "rejected child must not run on_drop");
        assert_eq!(
            parent_hits.get(),
            1,
            "ancestor on_drop must receive drag when child can_drop returns false"
        );

        // Case 2: two same-type on_drop listeners fire in order, and mismatched type is skipped.
        let order = Rc::new(RefCell::new(Vec::<u32>::new()));
        let other_hits = Rc::new(Cell::new(0usize));
        struct MultiDropView {
            order: Rc<RefCell<Vec<u32>>>,
            other_hits: Rc<Cell<usize>>,
        }
        impl crate::Render for MultiDropView {
            fn render(&mut self, _: &mut Window, _: &mut crate::Context<Self>) -> impl IntoElement {
                let order1 = self.order.clone();
                let order2 = self.order.clone();
                let other_hits = self.other_hits.clone();
                div()
                    .size_full()
                    .can_drop(|_, _, _| true)
                    .on_drop::<DropToken>(move |token, _, _| {
                        assert_eq!(token.0, 99);
                        order1.borrow_mut().push(1);
                    })
                    .on_drop::<OtherToken>(move |_, _, _| {
                        other_hits.set(other_hits.get() + 1);
                    })
                    .on_drop::<DropToken>(move |token, _, _| {
                        assert_eq!(token.0, 99);
                        order2.borrow_mut().push(2);
                    })
            }
        }

        let platform2 = HeadlessPlatform::new(100, 100, 1.0);
        let app2 = Application::with_platform(platform2.clone()).run_embedded(|_| {});
        let _handle2 = app2.update(|cx| {
            let drag_view = cx.new(|_| DummyDragView);
            cx.active_drag = Some(AnyDrag {
                view: drag_view.into(),
                value: Arc::new(DropToken(99)),
                cursor_offset: Point::default(),
                cursor_style: None,
                external_payload_source: None,
            });
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(100.0), px(100.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|_| MultiDropView {
                        order: order.clone(),
                        other_hits: other_hits.clone(),
                    })
                },
            )
        })?;
        let window2 = &platform2.windows()[0];
        window2.request_frame();
        window2.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(50.0), px(50.0)),
            modifiers: Modifiers::none(),
            click_count: 1,
        }));
        assert_eq!(order.borrow().as_slice(), &[1, 2]);
        assert_eq!(other_hits.get(), 0);
        Ok(())
    }
}
