//! Host-contributed Edgeless region-selection tool runtime, state machine, right-button drag
//! promotion, and single-terminal-outcome dispatch.

#[cfg(test)]
mod modifier_tests;
mod pointer;

use std::rc::Rc;

use blocksuite_editor::edgeless::{
    EdgelessGesture, EdgelessRegionDispatch, EdgelessRegionOutcome, EdgelessRegionToolSpec,
    EdgelessTool, PinnedEdgelessRegion,
};
use ui::{App, Context, MouseButton, Pixels, Point, Subscription, Window};

#[cfg(test)]
use super::edgeless_toolbar_tests::start_edgeless_toolbar_view;
pub(super) use crate::{PlaygroundMode, PlaygroundView};

/// Minimum screen-space pointer movement (in logical pixels) required to commit a region drag
/// or promote a secondary-button press from Select mode into a region drag.
pub(super) const REGION_DRAG_THRESHOLD_PX: f32 = 3.0;
/// Minimum world-space width/height required for a non-degenerate region selection.
pub(super) const REGION_MIN_WORLD_EXTENT: f32 = 1e-3;

/// Host callback invoked when a region-selection tool reaches a terminal outcome.
///
/// `Completed` always runs via `window.defer` with `Some(window)` after `authoring.gesture` has
/// been cleared synchronously. `Cancelled` may run via `cx.defer` with `None` when triggered from
/// windowless paths.
pub type EdgelessRegionToolHandler =
    Rc<dyn Fn(EdgelessRegionDispatch, Option<&mut Window>, &mut App)>;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ActiveRegionSession {
    pub(crate) tool_id: &'static str,
    pub(crate) region_epoch: u64,
    pub(crate) delivered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingRegionDragKind {
    RightButton,
    PrimaryModifierLeft,
}

impl PendingRegionDragKind {
    pub(crate) fn button(self) -> MouseButton {
        match self {
            Self::RightButton => MouseButton::Right,
            Self::PrimaryModifierLeft => MouseButton::Left,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingRegionDrag {
    pub(crate) kind: PendingRegionDragKind,
    pub(crate) tool_id: &'static str,
    pub(crate) start_screen: Point<Pixels>,
    pub(crate) start_world: (f32, f32),
}

/// Per-view Edgeless region-tool runtime stored inside [`super::EdgelessHostRuntime`].
#[derive(Default)]
pub(crate) struct EdgelessRegionRuntime {
    pub(crate) tools: Vec<EdgelessRegionToolSpec>,
    pub(crate) handler: Option<EdgelessRegionToolHandler>,
    pub(crate) binding_generation: u64,
    pub(crate) next_epoch: u64,
    pub(crate) active: Option<ActiveRegionSession>,
    pub(crate) pending_drag: Option<PendingRegionDrag>,
    pub(crate) window_activation_sub: Option<Subscription>,
}

impl EdgelessRegionRuntime {
    /// Silently drop in-flight session state (used on document switch, rebind, or registration change).
    pub(crate) fn clear_silent(&mut self) {
        self.active = None;
        self.pending_drag = None;
    }
}

impl PlaygroundView {
    /// Install host-contributed Edgeless region-selection tools and their dispatch callback.
    ///
    /// Invalid specs are silently ignored. Any replacement, rebind, or clear bumps
    /// `binding_generation` and synchronously invalidates any active, pending, or pinned session
    /// without firing stale callbacks.
    pub fn set_edgeless_region_tools(
        &mut self,
        tools: Vec<EdgelessRegionToolSpec>,
        handler: Option<EdgelessRegionToolHandler>,
        cx: &mut Context<Self>,
    ) {
        let valid: Vec<EdgelessRegionToolSpec> =
            tools.into_iter().filter(|spec| spec.is_valid()).collect();
        let had_any_state = !self.edgeless_runtime.region_tools.tools.is_empty()
            || self.edgeless_runtime.region_tools.handler.is_some()
            || self.edgeless_runtime.region_tools.active.is_some()
            || self.edgeless_runtime.region_tools.pending_drag.is_some()
            || self.edgeless.authoring.pinned_region.is_some();
        let will_have_any = !valid.is_empty() || handler.is_some();
        if !had_any_state && !will_have_any {
            return;
        }

        self.edgeless_runtime.region_tools.binding_generation = self
            .edgeless_runtime
            .region_tools
            .binding_generation
            .wrapping_add(1);
        self.edgeless_runtime.region_tools.tools = valid;
        self.edgeless_runtime.region_tools.handler = handler;
        if self.edgeless_runtime.region_tools.handler.is_none() {
            self.edgeless_runtime.region_tools.window_activation_sub = None;
        }
        self.clear_edgeless_region_state_silent();
        cx.notify();
    }

    /// Clear all host-contributed Edgeless region-selection tools on this view.
    pub fn clear_edgeless_region_tools(&mut self, cx: &mut Context<Self>) {
        self.set_edgeless_region_tools(Vec::new(), None, cx);
    }

    /// Lazily install a window-activation observer when region tools are bound so same-pane
    /// window blur cancels any armed, dragging, or pending region session immediately.
    /// Zero allocations when no region tool is registered.
    pub(crate) fn ensure_region_window_blur_observer(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.edgeless_runtime.region_tools.handler.is_none()
            || self
                .edgeless_runtime
                .region_tools
                .window_activation_sub
                .is_some()
        {
            return;
        }
        let view_weak = cx.entity().downgrade();
        let sub = window.observe_window_activation(move |window, cx| {
            if window.is_window_active() {
                return;
            }
            if let Some(view) = view_weak.upgrade() {
                view.update(cx, |this, cx| {
                    if this.is_region_drag_active()
                        || this.edgeless_runtime.region_tools.pending_drag.is_some()
                        || this
                            .edgeless_runtime
                            .region_tools
                            .active
                            .is_some_and(|a| !a.delivered)
                        || matches!(this.edgeless.authoring.tool, EdgelessTool::CustomRegion(_))
                    {
                        this.cancel_edgeless_region_tool(true, Some(window), cx);
                    }
                });
            }
        });
        self.edgeless_runtime.region_tools.window_activation_sub = Some(sub);
    }

    /// Registered region-selection tools on this view (unfiltered by readonly/peek).
    pub fn edgeless_region_tools(&self) -> &[EdgelessRegionToolSpec] {
        &self.edgeless_runtime.region_tools.tools
    }

    fn has_local_ime_composition(&self) -> bool {
        self.editor.composing()
            || self.has_inline_preedit()
            || self
                .caption_editor
                .as_ref()
                .is_some_and(|ed| ed.input.composing())
            || self
                .overlays
                .active_text_field()
                .is_some_and(crate::overlays::LinkBar::composing)
            || self
                .overlays
                .card_alias_prompt()
                .is_some_and(|(p, e)| p.active_input().composing() || e.description.composing())
            || self
                .edgeless
                .authoring
                .label_editor()
                .is_some_and(|ed| ed.composing())
            || self
                .edgeless_link_picker_query()
                .is_some_and(|q| q.composing())
    }

    /// Visible region-selection tools for the current view state.
    ///
    /// Returns `&[]` when readonly, inside a CenterPeek, in Presentation mode, during active IME
    /// composition, or when no host handler is attached.
    pub fn active_edgeless_region_tools(&self) -> &[EdgelessRegionToolSpec] {
        if self.is_edgeless_write_readonly()
            || self.edgeless_runtime.inside_peek
            || self.edgeless.authoring.tool == EdgelessTool::Present
            || self.has_local_ime_composition()
            || self.edgeless_runtime.region_tools.handler.is_none()
        {
            &[]
        } else {
            &self.edgeless_runtime.region_tools.tools
        }
    }

    /// Current pinned region outline, if any.
    pub fn pinned_edgeless_region(&self) -> Option<PinnedEdgelessRegion> {
        self.edgeless.authoring.pinned_region
    }

    /// Clear a pinned region outline matching `region_epoch` without emitting any callback.
    /// Used by host shells when rejecting a deferred `Completed` due to transient blockers or
    /// stale visit checks.
    pub fn clear_pinned_edgeless_region_for_epoch(
        &mut self,
        region_epoch: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut changed = false;
        if self
            .edgeless
            .authoring
            .pinned_region
            .is_some_and(|p| p.region_epoch == region_epoch)
        {
            self.edgeless.authoring.pinned_region = None;
            changed = true;
        }
        if self
            .edgeless_runtime
            .region_tools
            .active
            .is_some_and(|a| a.region_epoch == region_epoch)
        {
            self.edgeless_runtime.region_tools.active = None;
            changed = true;
        }
        if changed {
            cx.notify();
        }
        changed
    }

    /// Returns `true` while an active region-selection drag is in progress (camera locked).
    pub(crate) fn is_region_drag_active(&self) -> bool {
        matches!(
            self.edgeless.authoring.gesture,
            Some(EdgelessGesture::RegionSelect { .. })
        )
    }

    /// External abort entry point for host shells (`EditorHandle::abort_edgeless_region_tool` and
    /// `abort_edgeless_region_tool_epoch`).
    ///
    /// Returns `false` with zero side effects and zero notifications when idle or when
    /// `expected_epoch` does not match the live session's `region_epoch`.
    pub fn abort_edgeless_region_tool(
        &mut self,
        expected_epoch: Option<u64>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let current_epoch = self
            .edgeless_runtime
            .region_tools
            .active
            .map(|s| s.region_epoch)
            .or_else(|| {
                self.edgeless
                    .authoring
                    .pinned_region
                    .map(|p| p.region_epoch)
            });
        let Some(live_epoch) = current_epoch else {
            if expected_epoch.is_none()
                && self
                    .edgeless_runtime
                    .region_tools
                    .pending_drag
                    .take()
                    .is_some()
            {
                cx.notify();
                return true;
            }
            return false;
        };
        if let Some(expected) = expected_epoch
            && expected != live_epoch
        {
            return false;
        }
        self.cancel_edgeless_region_tool(true, window, cx)
    }

    /// Clear region-tool runtime and pinned highlight silently (no `Cancelled` callback).
    pub(crate) fn clear_edgeless_region_state_silent(&mut self) {
        self.edgeless_runtime.region_tools.clear_silent();
        if matches!(
            self.edgeless.authoring.gesture,
            Some(EdgelessGesture::RegionSelect { .. })
        ) {
            self.edgeless.authoring.gesture = None;
        }
        self.edgeless.authoring.pinned_region = None;
        if matches!(self.edgeless.authoring.tool, EdgelessTool::CustomRegion(_)) {
            let fallback = if self.is_edgeless_write_readonly() {
                EdgelessTool::Hand
            } else {
                EdgelessTool::Select
            };
            self.set_edgeless_authoring_tool(fallback);
        }
    }

    /// Arm a registered region-selection tool (`Idle -> Armed`).
    ///
    /// Validates mode, writability, peek, IME composition, and registration BEFORE performing any
    /// state mutations (picker close / inline edit commit), and preserves existing canvas selection.
    pub(crate) fn activate_edgeless_region_tool(
        &mut self,
        tool_id: &'static str,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.edgeless.authoring.tool == EdgelessTool::CustomRegion(tool_id) {
            self.cancel_edgeless_region_tool(true, window, cx);
            return false;
        }
        if self.mode != PlaygroundMode::Edgeless
            || self.is_edgeless_write_readonly()
            || self.edgeless_runtime.inside_peek
            || self.has_active_ime_composition(cx)
            || !self
                .active_edgeless_region_tools()
                .iter()
                .any(|t| t.id == tool_id)
        {
            return false;
        }
        if let Some(w) = window.as_deref_mut() {
            self.edgeless_close_link_picker(w, cx);
            let now_ms = self.now_ms(cx);
            self.edgeless.authoring.shape_picker_open = false;
            if let Some(p) = self.edgeless_shape_picker_presence.as_mut() {
                p.close(now_ms);
            }
            self.edgeless_commit_inline_edit(w, cx);
        }
        if self.edgeless_runtime.region_tools.active.is_some()
            || self.edgeless.authoring.pinned_region.is_some()
        {
            self.cancel_edgeless_region_tool(true, window, cx);
        }
        self.edgeless_runtime.region_tools.next_epoch = self
            .edgeless_runtime
            .region_tools
            .next_epoch
            .wrapping_add(1);
        let region_epoch = self.edgeless_runtime.region_tools.next_epoch;
        self.edgeless_runtime.region_tools.active = Some(ActiveRegionSession {
            tool_id,
            region_epoch,
            delivered: false,
        });
        self.edgeless_runtime.region_tools.pending_drag = None;
        self.edgeless.authoring.pinned_region = None;
        self.edgeless.authoring.gesture = None;
        self.edgeless_camera_transition = None;
        self.edgeless_pan_fling = None;
        self.set_edgeless_authoring_tool(EdgelessTool::CustomRegion(tool_id));
        cx.notify();
        true
    }

    /// Cancel any armed, dragging, pending, or pinned region-selection session.
    ///
    /// Guarantees single terminal state delivery: if the session already delivered `Completed` or
    /// `Cancelled`, no duplicate `Cancelled` is emitted.
    pub(crate) fn cancel_edgeless_region_tool(
        &mut self,
        dispatch_cancelled: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let had_pending_drag = self
            .edgeless_runtime
            .region_tools
            .pending_drag
            .take()
            .is_some();
        let had_gesture = matches!(
            self.edgeless.authoring.gesture,
            Some(EdgelessGesture::RegionSelect { .. })
        );
        if had_gesture {
            self.edgeless.authoring.gesture = None;
        }
        let had_pinned = self.edgeless.authoring.pinned_region.take().is_some();
        let had_custom_tool = matches!(self.edgeless.authoring.tool, EdgelessTool::CustomRegion(_));
        if had_custom_tool {
            let fallback = if self.is_edgeless_write_readonly() {
                EdgelessTool::Hand
            } else {
                EdgelessTool::Select
            };
            self.set_edgeless_authoring_tool(fallback);
        }
        let session = self.edgeless_runtime.region_tools.active.take();
        let changed =
            had_pending_drag || had_gesture || had_pinned || had_custom_tool || session.is_some();
        if !changed {
            return false;
        }
        cx.notify();
        if dispatch_cancelled
            && let Some(active) = session
            && !active.delivered
        {
            self.schedule_region_dispatch(
                active.tool_id,
                active.region_epoch,
                EdgelessRegionOutcome::Cancelled,
                window,
                cx,
            );
        }
        true
    }

    pub(super) fn schedule_region_dispatch(
        &self,
        tool_id: &'static str,
        region_epoch: u64,
        outcome: EdgelessRegionOutcome,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(handler) = self.edgeless_runtime.region_tools.handler.clone() else {
            return;
        };
        let binding_generation = self.edgeless_runtime.region_tools.binding_generation;
        let view_weak = cx.entity().downgrade();
        let is_completed = matches!(outcome, EdgelessRegionOutcome::Completed { .. });
        let dispatch = EdgelessRegionDispatch {
            tool_id,
            region_epoch,
            doc_id: self.page_id.clone().unwrap_or_default(),
            page_generation: self.page_generation(),
            doc_rev: self.doc_rev,
            outcome,
        };
        let deliver = move |window: Option<&mut Window>, cx: &mut App| {
            let Some(view) = view_weak.upgrade() else {
                return;
            };
            {
                let v = view.read(cx);
                if v.edgeless_runtime.region_tools.binding_generation != binding_generation {
                    return;
                }
                if is_completed {
                    let still_pending = v
                        .edgeless
                        .authoring
                        .pinned_region
                        .is_some_and(|p| p.region_epoch == region_epoch)
                        && v.edgeless_runtime
                            .region_tools
                            .active
                            .is_some_and(|a| a.region_epoch == region_epoch && !a.delivered);
                    if !still_pending {
                        return;
                    }
                }
            }
            if is_completed {
                view.update(cx, |v, _| {
                    if let Some(active) = v.edgeless_runtime.region_tools.active.as_mut()
                        && active.region_epoch == region_epoch
                    {
                        active.delivered = true;
                    }
                });
            }
            handler(dispatch, window, cx);
        };
        if let Some(window) = window {
            window.defer(cx, move |window, cx| {
                deliver(Some(window), cx);
            });
        } else {
            cx.defer(move |cx| {
                deliver(None, cx);
            });
        }
    }
}
