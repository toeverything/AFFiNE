//! Unified dismissible modal container and window-scoped LIFO dismiss stack.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use ui::{
    AnyElement, App, Bounds, Element, ElementId, FocusHandle, Global, GlobalElementId, Hsla,
    InspectorElementId, InteractiveElement, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    ParentElement, Pixels, SnapshotId, Styled, Subscription, WeakFocusHandle, Window, WindowId,
    canvas, deferred, div, px,
};

/// Callback invoked when a modal or dismiss layer is dismissed.
pub type DismissCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Reason that triggered a dismiss request on [`DismissStack`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DismissReason {
    Escape,
    Backdrop,
}

fn policy_allows(policy: DismissPolicy, reason: DismissReason) -> bool {
    match reason {
        DismissReason::Escape => policy.close_on_escape,
        DismissReason::Backdrop => policy.close_on_backdrop,
    }
}

/// Controls how a dismissible layer responds to backdrop clicks, Escape, and focus restoration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DismissPolicy {
    pub close_on_backdrop: bool,
    pub close_on_escape: bool,
    pub restore_focus: bool,
}

impl Default for DismissPolicy {
    fn default() -> Self {
        Self {
            close_on_backdrop: true,
            close_on_escape: true,
            restore_focus: true,
        }
    }
}

#[derive(Default)]
struct DismissRegistry {
    windows: HashMap<WindowId, Rc<RefCell<WindowStackInner>>>,
}

impl Global for DismissRegistry {}

struct AutoFocusScope(FocusHandle);

#[derive(Clone, Copy)]
struct LayerFlags {
    policy: DismissPolicy,
    accepts_input: bool,
    blocking: bool,
    capture_escape: bool,
}

impl LayerFlags {
    fn new(blocking: bool) -> Self {
        Self {
            policy: DismissPolicy::default(),
            accepts_input: true,
            blocking,
            capture_escape: false,
        }
    }
}

struct DismissEntry {
    seq: u64,
    global_id: GlobalElementId,
    focus_scope: Option<FocusHandle>,
    flags: LayerFlags,
    dismissed: bool,
    previous_focus: Option<WeakFocusHandle>,
    on_dismiss: DismissCallback,
    _focus_out: Option<Subscription>,
}

struct PendingFocusRestore {
    seq: u64,
    dropped_seqs: Vec<u64>,
    previous_focus: Option<WeakFocusHandle>,
    _focus_outs: Vec<Subscription>,
}

#[derive(Default)]
struct WindowStackInner {
    next_seq: u64,
    entries: Vec<DismissEntry>,
    last_rendered_focus: Option<WeakFocusHandle>,
    pending_restore: Option<PendingFocusRestore>,
}

struct DismissGuard {
    stack: Weak<RefCell<WindowStackInner>>,
    seq: u64,
}

impl Drop for DismissGuard {
    fn drop(&mut self) {
        let Some(stack) = self.stack.upgrade() else {
            return;
        };
        let mut inner = stack.borrow_mut();
        let Some(index) = inner.entries.iter().position(|e| e.seq == self.seq) else {
            return;
        };
        let entry = inner.entries.remove(index);
        if entry.flags.policy.restore_focus {
            match &mut inner.pending_restore {
                None => {
                    inner.pending_restore = Some(PendingFocusRestore {
                        seq: entry.seq,
                        dropped_seqs: vec![entry.seq],
                        previous_focus: entry.previous_focus,
                        _focus_outs: entry._focus_out.into_iter().collect(),
                    });
                }
                Some(pending) => {
                    pending.dropped_seqs.push(entry.seq);
                    if let Some(sub) = entry._focus_out {
                        pending._focus_outs.push(sub);
                    }
                    if entry.seq < pending.seq {
                        pending.seq = entry.seq;
                        pending.previous_focus = entry.previous_focus;
                    }
                }
            }
        }
    }
}

/// Window-scoped LIFO coordinator shared by modals, popovers, and mobile sheets.
pub struct DismissStack;

impl DismissStack {
    /// Attaches root Capture and Bubble Escape routing and per-frame focus tracking.
    pub fn attach_root<E: InteractiveElement + ParentElement>(root: E) -> E {
        root.capture_key_down(|event, window, cx| handle_root_escape(event, true, window, cx))
            .on_key_down(|event, window, cx| handle_root_escape(event, false, window, cx))
            .child(
                canvas(
                    |_, _, _| (),
                    |_, (), window, cx| {
                        let stack = window_stack(window, cx);
                        let mut inner = stack.borrow_mut();
                        inner.last_rendered_focus = window.focused(cx).map(|h| h.downgrade());
                        inner.pending_restore = None;
                    },
                )
                .absolute()
                .size(px(0.0)),
            )
    }

    /// Dismisses the top active layer in `window`. Focus restoration runs when the layer unmounts.
    pub fn dismiss_top(window: &mut Window, cx: &mut App) -> bool {
        Self::dismiss_top_inner(None, window, cx)
    }

    /// Dismisses the top input-accepting layer when its policy allows `reason`.
    /// Never skips a dismissed or policy-blocked top layer to dismiss a lower layer.
    pub fn dismiss_top_for(reason: DismissReason, window: &mut Window, cx: &mut App) -> bool {
        Self::dismiss_top_inner(Some(reason), window, cx)
    }

    fn dismiss_top_inner(reason: Option<DismissReason>, window: &mut Window, cx: &mut App) -> bool {
        let Some(stack) = try_window_stack(window, cx) else {
            return false;
        };
        let on_dismiss = {
            let mut inner = stack.borrow_mut();
            let Some(index) = top_input_index(&inner, window) else {
                return false;
            };
            let entry = &mut inner.entries[index];
            if entry.dismissed || reason.is_some_and(|r| !policy_allows(entry.flags.policy, r)) {
                return false;
            }
            entry.dismissed = true;
            entry.on_dismiss.clone()
        };
        on_dismiss(window, cx);
        window.refresh();
        true
    }

    /// Returns true when at least one active, non-dismissed layer is open in `window`.
    pub fn has_active_layer(window: &Window, cx: &App) -> bool {
        try_window_stack(window, cx).is_some_and(|stack| {
            stack
                .borrow()
                .entries
                .iter()
                .any(|e| e.flags.accepts_input && !e.dismissed)
        })
    }

    /// Returns true when at least one active, non-dismissed blocking modal is open in `window`.
    /// Data comes from the last completed paint frame (event-time only, not for `render()`).
    pub fn has_blocking_modal(window: &Window, cx: &App) -> bool {
        try_window_stack(window, cx).is_some_and(|stack| {
            stack
                .borrow()
                .entries
                .iter()
                .any(|e| e.flags.accepts_input && !e.dismissed && e.flags.blocking)
        })
    }

    /// Returns the focus scope of the highest-ranked active, non-dismissed blocking modal without
    /// scanning lower layers. Data comes from the last completed paint frame (event-time only).
    pub fn top_blocking_focus_scope(window: &Window, cx: &App) -> Option<FocusHandle> {
        let stack = try_window_stack(window, cx)?;
        let inner = stack.borrow();
        inner
            .entries
            .iter()
            .filter(|e| e.flags.accepts_input && !e.dismissed && e.flags.blocking)
            .max_by_key(|e| entry_rank(e, window))
            .and_then(|e| e.focus_scope.clone())
    }

    /// Returns the number of mounted dismissible layers in `window`.
    pub fn len(window: &Window, cx: &App) -> usize {
        try_window_stack(window, cx).map_or(0, |stack| stack.borrow().entries.len())
    }

    /// Returns true when no dismissible layer is mounted in `window`.
    pub fn is_empty(window: &Window, cx: &App) -> bool {
        Self::len(window, cx) == 0
    }
}

fn try_window_stack(window: &Window, cx: &App) -> Option<Rc<RefCell<WindowStackInner>>> {
    if !cx.has_global::<DismissRegistry>() {
        return None;
    }
    cx.global::<DismissRegistry>()
        .windows
        .get(&window.window_handle().window_id())
        .cloned()
}

fn window_stack(window: &Window, cx: &mut App) -> Rc<RefCell<WindowStackInner>> {
    if !cx.has_global::<DismissRegistry>() {
        cx.set_global(DismissRegistry::default());
    }
    cx.global_mut::<DismissRegistry>()
        .windows
        .entry(window.window_handle().window_id())
        .or_default()
        .clone()
}

fn entry_rank(entry: &DismissEntry, window: &Window) -> (Option<usize>, u64) {
    (
        window.element_paint_rank::<DismissGuard>(&entry.global_id),
        entry.seq,
    )
}

fn top_input_index(inner: &WindowStackInner, window: &Window) -> Option<usize> {
    inner
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.flags.accepts_input)
        .max_by_key(|(_, e)| entry_rank(e, window))
        .map(|(idx, _)| idx)
}

fn resolve_focus_scope(
    explicit: Option<&FocusHandle>,
    id: Option<&GlobalElementId>,
    window: &mut Window,
    cx: &mut App,
) -> FocusHandle {
    let scope = match (explicit, id) {
        (Some(handle), _) => handle.clone(),
        (None, Some(global_id)) => {
            window.with_element_state::<AutoFocusScope, _>(global_id, |existing, _| {
                let state = existing.unwrap_or_else(|| AutoFocusScope(cx.focus_handle()));
                (state.0.clone(), state)
            })
        }
        (None, None) => cx.focus_handle(),
    };
    window.set_focus_handle(&scope, cx);
    scope
}

fn handle_root_escape(event: &KeyDownEvent, capture: bool, window: &mut Window, cx: &mut App) {
    if event.keystroke.key != "escape"
        || event.keystroke.modifiers.modified()
        || event.is_held
        || (!capture && window.default_prevented())
    {
        return;
    }
    let Some(stack) = try_window_stack(window, cx) else {
        return;
    };
    let (top_scope, top_capture_escape, top_blocking_scope) = {
        let inner = stack.borrow();
        let Some(top_idx) = top_input_index(&inner, window) else {
            return;
        };
        let top = &inner.entries[top_idx];
        let top_blocking_scope = inner
            .entries
            .iter()
            .filter(|e| e.flags.accepts_input && e.flags.blocking)
            .max_by_key(|e| entry_rank(e, window))
            .map(|e| e.focus_scope.clone());
        (
            top.focus_scope.clone(),
            top.flags.capture_escape,
            top_blocking_scope,
        )
    };
    let in_top = top_scope
        .as_ref()
        .is_some_and(|scope| scope.contains_focused(window, cx));
    let ime_yields_to_focus = in_top
        || top_blocking_scope.is_none_or(|scope| {
            scope
                .as_ref()
                .is_some_and(|s| s.contains_focused(window, cx))
        });
    if window.has_marked_text(cx) && ime_yields_to_focus {
        return;
    }
    if capture && in_top && !top_capture_escape {
        return;
    }
    window.prevent_default();
    cx.stop_propagation();
    DismissStack::dismiss_top_for(DismissReason::Escape, window, cx);
}

fn flush_pending_restore(seq: u64, blurred: WeakFocusHandle, window: &mut Window, cx: &mut App) {
    let Some(stack) = try_window_stack(window, cx) else {
        return;
    };
    let pending = {
        let mut inner = stack.borrow_mut();
        if inner
            .pending_restore
            .as_ref()
            .is_some_and(|p| p.dropped_seqs.contains(&seq))
        {
            inner.pending_restore.take()
        } else {
            None
        }
    };
    let Some(pending) = pending else {
        return;
    };
    if !window.is_window_active() {
        return;
    }
    let dangling =
        window.focused(cx).is_none() || blurred.upgrade().is_some_and(|h| h.is_focused(window));
    if !dangling {
        return;
    }
    if let Some(handle) = pending.previous_focus.and_then(|w| w.upgrade()) {
        window.focus(&handle, cx);
    } else {
        window.blur(cx);
    }
}

fn register_guard(
    global_id: &GlobalElementId,
    focus_scope: Option<FocusHandle>,
    flags: LayerFlags,
    on_dismiss: DismissCallback,
    window: &mut Window,
    cx: &mut App,
) -> u64 {
    let stack = window_stack(window, cx);
    window.with_element_state::<DismissGuard, _>(global_id, |existing, window| {
        if let Some(guard) = existing {
            let mut inner = stack.borrow_mut();
            if let Some(entry) = inner.entries.iter_mut().find(|e| e.seq == guard.seq) {
                entry.global_id = global_id.clone();
                entry.focus_scope = focus_scope;
                entry.flags = flags;
                entry.dismissed = false;
                entry.on_dismiss = on_dismiss;
            }
            let seq = guard.seq;
            (seq, guard)
        } else {
            let current_focus = window.focused(cx).map(|h| h.downgrade());
            let (seq, last_focus) = {
                let mut inner = stack.borrow_mut();
                inner.next_seq = inner.next_seq.wrapping_add(1);
                let seq = inner.next_seq;
                let last_focus = inner.last_rendered_focus.clone();
                (seq, last_focus)
            };
            let in_scope_now = focus_scope
                .as_ref()
                .is_some_and(|scope| scope.contains_focused(window, cx));
            let previous_focus = if in_scope_now {
                last_focus.clone()
            } else {
                current_focus.clone()
            };
            let focus_out = focus_scope.as_ref().map(|scope| {
                window.on_focus_out(scope, cx, move |ev, window, cx| {
                    flush_pending_restore(seq, ev.blurred, window, cx);
                })
            });
            stack.borrow_mut().entries.push(DismissEntry {
                seq,
                global_id: global_id.clone(),
                focus_scope,
                flags,
                dismissed: false,
                previous_focus,
                on_dismiss,
                _focus_out: focus_out,
            });
            if !in_scope_now && current_focus != last_focus {
                let weak_stack = Rc::downgrade(&stack);
                window.defer(cx, move |window, cx| {
                    let Some(stack) = weak_stack.upgrade() else {
                        return;
                    };
                    let mut inner = stack.borrow_mut();
                    if let Some(entry) = inner.entries.iter_mut().find(|e| e.seq == seq)
                        && entry
                            .focus_scope
                            .as_ref()
                            .is_some_and(|scope| scope.contains_focused(window, cx))
                    {
                        entry.previous_focus = last_focus;
                    }
                });
            }
            (
                seq,
                DismissGuard {
                    stack: Rc::downgrade(&stack),
                    seq,
                },
            )
        }
    })
}

fn handle_backdrop_mouse_down(seq: u64, window: &mut Window, cx: &mut App) {
    cx.stop_propagation();
    let Some(stack) = try_window_stack(window, cx) else {
        return;
    };
    let can_dispatch = {
        let inner = stack.borrow();
        let Some(me) = inner.entries.iter().find(|e| e.seq == seq) else {
            return;
        };
        if !me.flags.accepts_input || me.dismissed {
            return;
        }
        let my_rank = entry_rank(me, window);
        top_input_index(&inner, window)
            .is_some_and(|i| entry_rank(&inner.entries[i], window) >= my_rank)
    };
    if can_dispatch {
        DismissStack::dismiss_top_for(DismissReason::Backdrop, window, cx);
    }
}

/// Lightweight LIFO dismiss registration for popovers and mobile sheets.
pub struct DismissLayer {
    id: ElementId,
    child: AnyElement,
    focus_scope: Option<FocusHandle>,
    flags: LayerFlags,
    on_dismiss: DismissCallback,
}

/// Wraps an existing overlay surface so it participates in [`DismissStack`] LIFO routing.
pub fn dismiss_layer(
    id: impl Into<ElementId>,
    child: impl IntoElement,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> DismissLayer {
    DismissLayer {
        id: id.into(),
        child: child.into_any_element(),
        focus_scope: None,
        flags: LayerFlags::new(false),
        on_dismiss: Rc::new(on_dismiss),
    }
}

impl DismissLayer {
    pub fn focus_scope(mut self, handle: FocusHandle) -> Self {
        self.focus_scope = Some(handle);
        self
    }
    pub fn close_on_escape(mut self, enabled: bool) -> Self {
        self.flags.policy.close_on_escape = enabled;
        self
    }
    pub fn restore_focus(mut self, enabled: bool) -> Self {
        self.flags.policy.restore_focus = enabled;
        self
    }
    pub fn persistent(mut self, persistent: bool) -> Self {
        self.flags.policy.close_on_backdrop = !persistent;
        self.flags.policy.close_on_escape = !persistent;
        self
    }
    pub fn accepts_input(mut self, accepts: bool) -> Self {
        self.flags.accepts_input = accepts;
        self
    }
    pub fn blocking(mut self, blocking: bool) -> Self {
        self.flags.blocking = blocking;
        self
    }
    pub fn capture_escape(mut self, capture: bool) -> Self {
        self.flags.capture_escape = capture;
        self
    }
}

impl Element for DismissLayer {
    type RequestLayoutState = ();
    type PrepaintState = Option<FocusHandle>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<FocusHandle> {
        let scope = resolve_focus_scope(self.focus_scope.as_ref(), id, window, cx);
        self.child.prepaint(window, cx);
        Some(scope)
    }
    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        focus_scope: &mut Option<FocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(global_id) = id {
            register_guard(
                global_id,
                focus_scope.clone(),
                self.flags,
                self.on_dismiss.clone(),
                window,
                cx,
            );
        }
        self.child.paint(window, cx);
    }
}

/// Unified modal container with occluding backdrop, occluding surface, and LIFO Escape routing.
pub struct Modal {
    id: ElementId,
    content: AnyElement,
    scrim: Option<Hsla>,
    focus_scope: Option<FocusHandle>,
    flags: LayerFlags,
    deferred_priority: Option<usize>,
    backdrop_snapshot: Option<(SnapshotId, Option<SnapshotId>)>,
    on_dismiss: DismissCallback,
}

/// Builds a [`Modal`] centered over an occluding backdrop registered in [`DismissStack`].
pub fn modal(
    id: impl Into<ElementId>,
    content: impl IntoElement,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> Modal {
    Modal {
        id: id.into(),
        content: content.into_any_element(),
        scrim: None,
        focus_scope: None,
        flags: LayerFlags::new(true),
        deferred_priority: None,
        backdrop_snapshot: None,
        on_dismiss: Rc::new(on_dismiss),
    }
}

impl Modal {
    pub fn scrim(mut self, color: Hsla) -> Self {
        self.scrim = Some(color);
        self
    }
    pub fn focus_scope(mut self, handle: FocusHandle) -> Self {
        self.focus_scope = Some(handle);
        self
    }
    pub fn persistent(mut self, persistent: bool) -> Self {
        self.flags.policy.close_on_backdrop = !persistent;
        self.flags.policy.close_on_escape = !persistent;
        self
    }
    pub fn close_on_backdrop(mut self, enabled: bool) -> Self {
        self.flags.policy.close_on_backdrop = enabled;
        self
    }
    pub fn close_on_escape(mut self, enabled: bool) -> Self {
        self.flags.policy.close_on_escape = enabled;
        self
    }
    pub fn restore_focus(mut self, enabled: bool) -> Self {
        self.flags.policy.restore_focus = enabled;
        self
    }
    pub fn accepts_input(mut self, accepts: bool) -> Self {
        self.flags.accepts_input = accepts;
        self
    }
    pub fn blocking(mut self, blocking: bool) -> Self {
        self.flags.blocking = blocking;
        self
    }
    pub fn deferred(mut self, priority: usize) -> Self {
        self.deferred_priority = Some(priority);
        self
    }
    pub fn backdrop_snapshot(mut self, id: SnapshotId, parent: Option<SnapshotId>) -> Self {
        self.backdrop_snapshot = Some((id, parent));
        self
    }
}

impl IntoElement for Modal {
    type Element = AnyElement;

    fn into_element(self) -> Self::Element {
        let priority = self.deferred_priority;
        let body = ModalBody {
            id: self.id,
            content: Some(self.content),
            scrim: self.scrim,
            focus_scope: self.focus_scope,
            flags: self.flags,
            backdrop_snapshot: self.backdrop_snapshot,
            on_dismiss: self.on_dismiss,
            seq_slot: Rc::new(Cell::new(None)),
        };
        match priority {
            Some(priority) => deferred(body).priority(priority).into_any_element(),
            None => body.into_any_element(),
        }
    }
}

struct ModalBody {
    id: ElementId,
    content: Option<AnyElement>,
    scrim: Option<Hsla>,
    focus_scope: Option<FocusHandle>,
    flags: LayerFlags,
    backdrop_snapshot: Option<(SnapshotId, Option<SnapshotId>)>,
    on_dismiss: DismissCallback,
    seq_slot: Rc<Cell<Option<u64>>>,
}

impl Element for ModalBody {
    type RequestLayoutState = AnyElement;
    type PrepaintState = Option<FocusHandle>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let mut backdrop = div().absolute().inset_0();
        if let Some((snap_id, parent_id)) = self.backdrop_snapshot.take() {
            backdrop = backdrop.snapshot(snap_id, parent_id);
        }
        if let Some(scrim) = self.scrim {
            backdrop = backdrop.bg(scrim);
        }
        if self.flags.accepts_input {
            let seq_for_click = self.seq_slot.clone();
            backdrop = backdrop
                .occlude()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    if let Some(seq) = seq_for_click.get() {
                        handle_backdrop_mouse_down(seq, window, cx);
                    }
                });
        }

        let mut surface = div().relative().children(self.content.take());
        if self.flags.accepts_input {
            surface = surface.occlude();
        }

        let mut root = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(backdrop)
            .child(surface)
            .into_any_element();
        let layout_id = root.request_layout(window, cx);
        (layout_id, root)
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        root: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<FocusHandle> {
        let scope = resolve_focus_scope(self.focus_scope.as_ref(), id, window, cx);
        root.prepaint(window, cx);
        Some(scope)
    }
    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        root: &mut AnyElement,
        focus_scope: &mut Option<FocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(global_id) = id {
            let seq = register_guard(
                global_id,
                focus_scope.clone(),
                self.flags,
                self.on_dismiss.clone(),
                window,
                cx,
            );
            self.seq_slot.set(Some(seq));
        }
        root.paint(window, cx);
    }
}
