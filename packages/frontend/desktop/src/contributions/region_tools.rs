//! Desktop host wiring for domain-neutral Edgeless custom region-selection tools.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use blocksuite_editor::scroll::ScrollAxis;
use playground::{
    HostActionSurface, PlaygroundMode, PlaygroundView,
    edgeless::{
        EdgelessRegionDispatch, EdgelessRegionOutcome, EdgelessRegionToolHandler,
        EdgelessRegionToolSpec,
    },
};
use ui::{AnyView, App, Bounds, Context, Entity, EntityId, Pixels, WeakEntity, Window, WindowId};

use super::{
    BeforeDismissCallback, DocScope, EditorHandle, PanelHandle, ShellEditors, WindowContributions,
    editor_actions::{
        AnchoredPanel, PaneTarget, on_anchored_panel_closed, pane_visit_and_mode,
        set_edgeless_toolbar_suppressed,
    },
};
use crate::{DesktopShellView, DocViewMode, split_view::PaneId};

/// Region-selection event delivered to a host-contributed Edgeless region tool callback.
pub struct EdgelessRegionToolEvent {
    pub tool_id: &'static str,
    pub region_epoch: u64,
    pub outcome: EdgelessRegionOutcome,
    /// Always valid live mounted non-peek pane handle (`scope` via `editor.scope()`).
    pub editor: EditorHandle,
    /// Handle for the anchored panel returned on `Completed` (supports `set_before_dismiss`,
    /// `close`, `is_open`, and `open_sidebar_tab`).
    pub panel: PanelHandle,
}

/// Host callback for an Edgeless custom region-selection tool.
///
/// `Completed` always runs via `window.defer` with `Some(window)` (safe for rasterization and
/// anchored panels). `Cancelled` may run via `cx.defer` with `None` when triggered from
/// windowless paths. Returning `Some(view)` on `Completed` opens an `AnchoredPanel` bound to the
/// pinned region and `region_epoch`.
pub type EdgelessRegionToolCallback =
    Rc<dyn Fn(&EdgelessRegionToolEvent, Option<&mut Window>, &mut App) -> Option<AnyView>>;

/// Optional per-document visibility predicate for a host-contributed Edgeless region tool.
///
/// Mirrors [`super::EditorAction::visible`]: `None` shows the tool for every document.
pub type EdgelessRegionToolVisibility = Rc<dyn Fn(&DocScope, &App) -> bool>;

pub(crate) struct RegisteredRegionTool {
    pub(crate) spec: EdgelessRegionToolSpec,
    pub(crate) visible: Option<EdgelessRegionToolVisibility>,
    pub(crate) callback: EdgelessRegionToolCallback,
}

impl RegisteredRegionTool {
    pub(crate) fn shows(&self, scope: &DocScope, cx: &App) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|visible| visible(scope, cx))
    }
}

#[derive(Clone)]
struct PaneRegionSnapshot {
    pane_id: PaneId,
    editor_id: EntityId,
    version: u64,
    visit: (u64, u64),
    scope: DocScope,
    auth_epoch: Option<u64>,
    window_id: Option<WindowId>,
}

#[derive(Clone)]
pub(super) struct BoundRegionToolTarget {
    pub(super) editor_id: EntityId,
    pub(super) editor: WeakEntity<PlaygroundView>,
    pub(super) version: u64,
    pub(super) visit: (u64, u64),
    pub(super) scope: DocScope,
    pub(super) auth_epoch: Option<u64>,
    pub(super) window_id: Option<WindowId>,
    pub(super) visible: bool,
    pub(super) synced_epoch: u64,
}

impl WindowContributions<'_> {
    /// Register a domain-neutral Edgeless region-selection tool for this window.
    ///
    /// Equivalent to [`Self::register_edgeless_region_tool_with_visibility`] with `visible: None`.
    pub fn register_edgeless_region_tool(
        &mut self,
        spec: EdgelessRegionToolSpec,
        on_event: EdgelessRegionToolCallback,
    ) -> bool {
        self.register_edgeless_region_tool_with_visibility(spec, None, on_event)
    }

    /// Register a domain-neutral Edgeless region-selection tool with an optional per-document
    /// visibility predicate.
    ///
    /// First version allows at most one tool per window:
    /// - Invalid specs (missing `"contrib."` prefix or empty suffix/label/icon_key/icon_svg) are
    ///   silently ignored and return `false`.
    /// - Re-registering the same `id` replaces the slot in place and bumps `region_tools_version`.
    /// - Registering a different `id` while the slot is occupied returns `false` without
    ///   overwriting the existing tool.
    pub fn register_edgeless_region_tool_with_visibility(
        &mut self,
        spec: EdgelessRegionToolSpec,
        visible: Option<EdgelessRegionToolVisibility>,
        on_event: EdgelessRegionToolCallback,
    ) -> bool {
        if !spec.is_valid() {
            return false;
        }
        let contributions = &mut self.shell.contributions;
        if let Some(existing) = contributions.region_tool.as_ref()
            && existing.spec.id != spec.id
        {
            return false;
        }
        contributions.region_tool = Some(RegisteredRegionTool {
            spec,
            visible,
            callback: on_event,
        });
        contributions.region_tools_version = contributions.region_tools_version.wrapping_add(1);
        true
    }

    /// Unregister the Edgeless region-selection tool matching `id`.
    ///
    /// Bumps `region_tools_version` so any in-flight or pinned session for the removed tool is
    /// invalidated without delivering stale callbacks.
    pub fn unregister_edgeless_region_tool(&mut self, id: &str) -> bool {
        let contributions = &mut self.shell.contributions;
        if contributions
            .region_tool
            .as_ref()
            .is_some_and(|tool| tool.spec.id == id)
        {
            contributions.region_tool = None;
            contributions.region_tools_version = contributions.region_tools_version.wrapping_add(1);
            true
        } else {
            false
        }
    }
}

fn make_pane_region_handler(
    shell: WeakEntity<DesktopShellView>,
    snapshot: PaneRegionSnapshot,
) -> EdgelessRegionToolHandler {
    Rc::new(move |dispatch, window, cx| {
        run_pane_region_tool_dispatch(&shell, &snapshot, dispatch, window, cx);
    })
}

fn clear_orphan_pinned_region(
    entity: &Entity<DesktopShellView>,
    pane_id: PaneId,
    expected_editor_id: EntityId,
    region_epoch: u64,
    cx: &mut App,
) {
    let editor = {
        let view = entity.read(cx);
        view.live_pane(pane_id)
            .filter(|p| p.editor_id == expected_editor_id)
            .and_then(|p| p.editor.upgrade())
    };
    if let Some(editor) = editor {
        editor.update(cx, |v, cx| {
            v.clear_pinned_edgeless_region_for_epoch(region_epoch, cx);
        });
    }
}

fn run_pane_region_tool_dispatch(
    shell: &WeakEntity<DesktopShellView>,
    snap: &PaneRegionSnapshot,
    dispatch: EdgelessRegionDispatch,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    let Some(entity) = shell.upgrade() else {
        return;
    };
    let is_completed = matches!(dispatch.outcome, EdgelessRegionOutcome::Completed { .. });
    if is_completed && window.is_none() {
        clear_orphan_pinned_region(
            &entity,
            snap.pane_id,
            snap.editor_id,
            dispatch.region_epoch,
            cx,
        );
        return;
    }

    let window_matches = match (
        snap.window_id,
        window.as_deref().map(|w| w.window_handle().window_id()),
    ) {
        (Some(expected), Some(actual)) => expected == actual,
        _ => true,
    };

    enum DispatchDecision {
        DropStale,
        Deliver {
            callback: EdgelessRegionToolCallback,
            editor: EditorHandle,
            target: PaneTarget,
            effective_outcome: EdgelessRegionOutcome,
            clear_orphan_pin: bool,
        },
    }

    let decision = {
        let view = entity.read(cx);
        if !window_matches || view.contributions.region_tools_version != snap.version {
            DispatchDecision::DropStale
        } else if let Some(tool) = view.contributions.region_tool.as_ref()
            && tool.spec.id == dispatch.tool_id
            && let Some(pane) = view.live_pane(snap.pane_id)
            && pane.editor_id == snap.editor_id
            && pane.scope == snap.scope
            && pane.scope.doc_id == dispatch.doc_id
            && tool.shows(&pane.scope, cx)
            && let Some((visit, mode)) = pane_visit_and_mode(view, snap.pane_id)
            && visit == snap.visit
            && view.scope_epoch(&pane.scope) == snap.auth_epoch
            && let Some(editor_entity) = pane.editor.upgrade()
        {
            let callback = &tool.callback;
            let editor_ref = editor_entity.read(cx);
            if editor_ref.active_doc_id() != Some(dispatch.doc_id.as_str())
                || editor_ref.page_generation() != dispatch.page_generation
            {
                DispatchDecision::DropStale
            } else {
                let target = PaneTarget {
                    pane_id: snap.pane_id,
                    scope: pane.scope,
                    editor_id: pane.editor_id,
                    visit,
                    mode,
                    page_generation: dispatch.page_generation,
                    epoch: snap.auth_epoch,
                };
                let editors = ShellEditors::new(shell.clone(), view.contributions.live.clone());
                let Some(handle) = editors.pane(snap.pane_id, cx) else {
                    return;
                };
                // Asymmetric stale fence (intentionally does NOT gate on `doc_rev`):
                // - `Completed` requires live writable Edgeless pane, no blocking shell overlay,
                //   no active IME composition, and matching pinned `region_epoch`. If transiently
                //   blocked while the same visit is still alive, clear the orphan pin and deliver
                //   a single `Cancelled` so the session still reaches its unique terminal outcome.
                // - `Cancelled` delivers whenever the snapshotted callback & visit are still alive.
                let blocked_completion = is_completed
                    && (view.has_open_shell_overlay()
                        || pane.readonly
                        || mode != DocViewMode::Edgeless
                        || editor_ref.mode() != PlaygroundMode::Edgeless
                        || editor_ref.edgeless_readonly()
                        || editor_ref
                            .editor_selection(cx)
                            .is_some_and(|sel| sel.readonly || sel.composing)
                        || editor_ref
                            .pinned_edgeless_region()
                            .is_none_or(|pinned| pinned.region_epoch != dispatch.region_epoch));
                if blocked_completion {
                    DispatchDecision::Deliver {
                        callback: Rc::clone(callback),
                        editor: handle,
                        target,
                        effective_outcome: EdgelessRegionOutcome::Cancelled,
                        clear_orphan_pin: true,
                    }
                } else {
                    DispatchDecision::Deliver {
                        callback: Rc::clone(callback),
                        editor: handle,
                        target,
                        effective_outcome: dispatch.outcome,
                        clear_orphan_pin: false,
                    }
                }
            }
        } else {
            DispatchDecision::DropStale
        }
    };

    let DispatchDecision::Deliver {
        callback,
        editor,
        target,
        effective_outcome,
        clear_orphan_pin,
    } = decision
    else {
        if is_completed {
            clear_orphan_pinned_region(
                &entity,
                snap.pane_id,
                snap.editor_id,
                dispatch.region_epoch,
                cx,
            );
        }
        return;
    };

    if clear_orphan_pin {
        clear_orphan_pinned_region(
            &entity,
            snap.pane_id,
            snap.editor_id,
            dispatch.region_epoch,
            cx,
        );
    }

    let panel_id = entity.update(cx, |shell, _| {
        shell.contributions.panel_ids = shell.contributions.panel_ids.wrapping_add(1);
        shell.contributions.panel_ids
    });
    let before_dismiss: Rc<RefCell<Option<BeforeDismissCallback>>> = Rc::new(RefCell::new(None));
    let panel_handle = PanelHandle::new(
        shell.clone(),
        panel_id,
        target.clone(),
        Rc::clone(&before_dismiss),
    );
    let anchor = match &effective_outcome {
        EdgelessRegionOutcome::Completed { anchor, .. } => Some(*anchor),
        EdgelessRegionOutcome::Cancelled => None,
    };
    let event = EdgelessRegionToolEvent {
        tool_id: dispatch.tool_id,
        region_epoch: dispatch.region_epoch,
        outcome: effective_outcome,
        editor,
        panel: panel_handle,
    };
    let panel_view = callback(&event, window, cx);
    let (Some(panel_view), Some(anchor)) = (panel_view, anchor) else {
        return;
    };

    open_region_anchored_panel(
        &entity,
        panel_id,
        before_dismiss,
        dispatch.tool_id,
        dispatch.region_epoch,
        snap.version,
        target,
        anchor,
        panel_view,
        cx,
    );
}

#[allow(clippy::too_many_arguments)]
fn open_region_anchored_panel(
    entity: &Entity<DesktopShellView>,
    panel_id: u64,
    before_dismiss: Rc<RefCell<Option<BeforeDismissCallback>>>,
    tool_id: &'static str,
    region_epoch: u64,
    expected_version: u64,
    target: PaneTarget,
    anchor: Bounds<Pixels>,
    view: AnyView,
    cx: &mut App,
) {
    entity.update(cx, |shell, cx| {
        if shell.contributions.region_tools_version != expected_version
            || shell
                .contributions
                .region_tool
                .as_ref()
                .is_none_or(|tool| tool.spec.id != tool_id || !tool.shows(&target.scope, cx))
            || shell.has_open_shell_overlay()
            || !shell.pane_matches_target(&target, cx)
        {
            if let Some(ed) = shell
                .live_pane(target.pane_id)
                .filter(|p| p.editor_id == target.editor_id)
                .and_then(|p| p.editor.upgrade())
            {
                ed.update(cx, |v, cx| {
                    v.clear_pinned_edgeless_region_for_epoch(region_epoch, cx);
                });
            }
            return;
        }
        let Some(panel_editor) = shell.live_pane(target.pane_id).map(|pane| pane.editor) else {
            return;
        };
        let pinned_live = panel_editor.upgrade().is_some_and(|ed| {
            ed.read(cx)
                .pinned_edgeless_region()
                .is_some_and(|p| p.region_epoch == region_epoch)
        });
        if !pinned_live {
            return;
        }
        let editor_observer = panel_editor
            .upgrade()
            .map(|ed| cx.observe(&ed, |_, _, cx| cx.notify()));
        let prev = shell.contributions.panel.replace(AnchoredPanel {
            id: panel_id,
            action_id: tool_id,
            surface: HostActionSurface::EdgelessSelection,
            target,
            editor: panel_editor.clone(),
            anchor,
            view,
            focus: cx.focus_handle(),
            scroll: Rc::new(Cell::new(ScrollAxis::default())),
            before_dismiss,
            region_binding: Some((region_epoch, expected_version)),
            _editor_observer: editor_observer,
        });
        if let Some(old) = prev {
            if old.editor.entity_id() != panel_editor.entity_id() {
                on_anchored_panel_closed(old, cx);
            } else if let Some((old_epoch, _)) = old.region_binding
                && old_epoch != region_epoch
                && let Some(ed) = old.editor.upgrade()
            {
                ed.update(cx, |v, cx| {
                    v.abort_edgeless_region_tool(Some(old_epoch), None, cx);
                });
            }
        }
        set_edgeless_toolbar_suppressed(&panel_editor, true, cx);
        cx.notify();
    });
}

fn clear_editor_region_tools(editor: &WeakEntity<PlaygroundView>, cx: &mut App) {
    if let Some(entity) = editor.upgrade() {
        entity.update(cx, |view, cx| {
            view.clear_edgeless_region_tools(cx);
        });
    }
}

impl DesktopShellView {
    /// Sync the registered Edgeless region-selection tool to one pane's editor.
    /// Zero allocations when no region tool is registered or when the binding snapshot and
    /// visibility predicate result are unchanged.
    pub(crate) fn sync_pane_region_tools(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        let Some(tool) = self.contributions.region_tool.as_ref() else {
            if let Some(old) = self.contributions.bound_region_tools.remove(&pane_id) {
                clear_editor_region_tools(&old.editor, cx);
            }
            return;
        };
        let spec = tool.spec;
        let version = self.contributions.region_tools_version;
        let window_id = self.contributions.window_id;
        let sync_epoch = self.contributions.sync_epoch;
        let Some((visit, _)) = pane_visit_and_mode(self, pane_id) else {
            if let Some(old) = self.contributions.bound_region_tools.remove(&pane_id) {
                clear_editor_region_tools(&old.editor, cx);
            }
            return;
        };

        // Fast steady-frame check without cloning `DocScope` (zero allocations when unchanged).
        let (unchanged, is_visible) = {
            let live = self.contributions.live.borrow();
            let Some(pane) = live.panes.get(&pane_id) else {
                drop(live);
                if let Some(old) = self.contributions.bound_region_tools.remove(&pane_id) {
                    clear_editor_region_tools(&old.editor, cx);
                }
                return;
            };
            let auth_epoch = self.scope_epoch(&pane.scope);
            if let Some(bound) = self.contributions.bound_region_tools.get(&pane_id)
                && bound.editor_id == pane.editor_id
                && bound.version == version
                && bound.visit == visit
                && bound.scope == pane.scope
                && bound.auth_epoch == auth_epoch
                && bound.window_id == window_id
                && bound.synced_epoch == sync_epoch
            {
                return;
            }
            let is_visible = self
                .contributions
                .region_tool
                .as_ref()
                .is_some_and(|t| t.shows(&pane.scope, cx));
            let unchanged = self
                .contributions
                .bound_region_tools
                .get(&pane_id)
                .is_some_and(|bound| {
                    bound.editor_id == pane.editor_id
                        && bound.version == version
                        && bound.visit == visit
                        && bound.scope == pane.scope
                        && bound.auth_epoch == auth_epoch
                        && bound.window_id == window_id
                        && bound.visible == is_visible
                });
            (unchanged, is_visible)
        };
        if unchanged {
            if let Some(bound) = self.contributions.bound_region_tools.get_mut(&pane_id) {
                bound.synced_epoch = sync_epoch;
            }
            return;
        }

        let live_pane: Option<(EntityId, Entity<PlaygroundView>, DocScope)> = {
            let live = self.contributions.live.borrow();
            live.panes.get(&pane_id).and_then(|pane| {
                pane.editor
                    .upgrade()
                    .map(|ed| (pane.editor_id, ed, pane.scope.clone()))
            })
        };
        let Some((editor_id, editor, scope)) = live_pane else {
            if let Some(old) = self.contributions.bound_region_tools.remove(&pane_id) {
                clear_editor_region_tools(&old.editor, cx);
            }
            return;
        };
        let auth_epoch = self.scope_epoch(&scope);
        if let Some(old) = self.contributions.bound_region_tools.remove(&pane_id)
            && old.editor_id != editor_id
        {
            clear_editor_region_tools(&old.editor, cx);
        }
        if is_visible {
            let snapshot = PaneRegionSnapshot {
                pane_id,
                editor_id,
                version,
                visit,
                scope: scope.clone(),
                auth_epoch,
                window_id,
            };
            let handler = make_pane_region_handler(cx.weak_entity(), snapshot);
            editor.update(cx, |view, cx| {
                view.set_edgeless_region_tools(vec![spec], Some(handler), cx);
            });
        } else {
            editor.update(cx, |view, cx| {
                view.clear_edgeless_region_tools(cx);
            });
        }
        self.contributions.bound_region_tools.insert(
            pane_id,
            BoundRegionToolTarget {
                editor_id,
                editor: editor.downgrade(),
                version,
                visit,
                scope,
                auth_epoch,
                window_id,
                visible: is_visible,
                synced_epoch: sync_epoch,
            },
        );
    }

    /// Sync the registered Edgeless region-selection tool across all live panes and prune stale
    /// bindings.
    pub(crate) fn sync_all_region_tools(&mut self, cx: &mut Context<Self>) {
        if self.contributions.region_tool.is_none() {
            self.clear_all_bound_region_tools(cx);
            return;
        }
        let pane_count = self.contributions.live.borrow().panes.len();
        for idx in 0..pane_count {
            let pane_id = self.contributions.live.borrow().panes.id_at(idx);
            self.sync_pane_region_tools(pane_id, cx);
        }
        let has_stale = !self.contributions.bound_region_tools.is_empty() && {
            let live = self.contributions.live.borrow();
            self.contributions
                .bound_region_tools
                .keys()
                .any(|pane_id| live.panes.get(pane_id).is_none())
        };
        if has_stale {
            let stale: Vec<PaneId> = {
                let live = self.contributions.live.borrow();
                self.contributions
                    .bound_region_tools
                    .keys()
                    .copied()
                    .filter(|pane_id| live.panes.get(pane_id).is_none())
                    .collect()
            };
            for pane_id in stale {
                if let Some(old) = self.contributions.bound_region_tools.remove(&pane_id) {
                    clear_editor_region_tools(&old.editor, cx);
                }
            }
        }
    }

    /// Clear bound region-selection tools from every previously bound editor.
    pub(crate) fn clear_all_bound_region_tools(&mut self, cx: &mut Context<Self>) {
        if self.contributions.bound_region_tools.is_empty() {
            return;
        }
        let stale = std::mem::take(&mut self.contributions.bound_region_tools);
        for (_, bound) in stale {
            clear_editor_region_tools(&bound.editor, cx);
        }
    }
}
