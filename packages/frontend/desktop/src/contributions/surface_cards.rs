//! Desktop host wiring for domain-neutral Edgeless [`SurfaceCardRenderer`] slots across
//! writable panes, read-only panes, and peek editors.

use std::rc::Rc;

use playground::{
    PlaygroundMode, PlaygroundView,
    edgeless::{SurfaceCardActionDispatch, SurfaceCardActionHandler, SurfaceCardRegistry},
};
use ui::{App, Bounds, Context, Entity, EntityId, Pixels, WeakEntity, Window};

use super::{DocScope, EditorHandle, ShellEditors};
use crate::{DesktopShellView, DocViewMode, split_view::PaneId};

/// Surface card action dispatched from an Edgeless toolbar button or double-click.
pub struct SurfaceCardActionEvent {
    pub block_id: String,
    pub flavour: String,
    pub action_id: String,
    pub scope: DocScope,
    /// Present when the action originated from a mounted workbench pane; `None` for peek view.
    pub editor: Option<EditorHandle>,
    pub anchor: Bounds<Pixels>,
    pub readonly: bool,
}

/// Host callback for Edgeless surface card actions.
pub type SurfaceCardActionCallback = Rc<dyn Fn(&SurfaceCardActionEvent, &mut Window, &mut App)>;

#[derive(Clone)]
pub(super) struct BoundSurfaceCardTarget {
    pub(super) editor_id: EntityId,
    pub(super) editor: WeakEntity<PlaygroundView>,
    pub(super) version: u64,
}

fn make_pane_handler(
    shell: WeakEntity<DesktopShellView>,
    pane_id: PaneId,
    editor_id: EntityId,
    expected_version: u64,
) -> SurfaceCardActionHandler {
    Rc::new(move |dispatch, window, cx| {
        run_pane_surface_card_action(
            &shell,
            pane_id,
            editor_id,
            expected_version,
            dispatch,
            window,
            cx,
        );
    })
}

fn make_peek_handler(
    shell: WeakEntity<DesktopShellView>,
    editor_id: EntityId,
    expected_version: u64,
) -> SurfaceCardActionHandler {
    Rc::new(move |dispatch, window, cx| {
        run_peek_surface_card_action(&shell, editor_id, expected_version, dispatch, window, cx);
    })
}

fn verify_block_flavour(
    view: &PlaygroundView,
    surface_cards: &SurfaceCardRegistry,
    block_id: &str,
    flavour: &str,
) -> bool {
    view.page_snapshot()
        .and_then(|snap| snap.root.as_ref())
        .is_some_and(|root| {
            playground::edgeless::spatial_blocks_with(root, surface_cards)
                .into_iter()
                .any(|node| node.id == block_id && node.flavour == flavour)
        })
}

fn run_pane_surface_card_action(
    shell: &WeakEntity<DesktopShellView>,
    pane_id: PaneId,
    expected_editor_id: EntityId,
    expected_version: u64,
    dispatch: SurfaceCardActionDispatch,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(entity) = shell.upgrade() else {
        return;
    };
    let resolved = {
        let view = entity.read(cx);
        if view.has_open_shell_overlay()
            || view.contributions.surface_cards_version != expected_version
        {
            return;
        }
        let Some(callback) = view.contributions.surface_card_action_handler.clone() else {
            return;
        };
        let Some(pane) = view.live_pane(pane_id) else {
            return;
        };
        if pane.editor_id != expected_editor_id || pane.mode != DocViewMode::Edgeless {
            return;
        }
        let Some(editor_entity) = pane.editor.upgrade() else {
            return;
        };
        let editor_ref = editor_entity.read(cx);
        if editor_ref.mode() != PlaygroundMode::Edgeless
            || pane.scope.doc_id != dispatch.doc_id
            || editor_ref.active_doc_id() != Some(dispatch.doc_id.as_str())
            || editor_ref.page_generation() != dispatch.page_generation
            || editor_ref.doc_revision() != dispatch.doc_rev
            || !verify_block_flavour(
                editor_ref,
                &view.contributions.surface_cards,
                &dispatch.block_id,
                &dispatch.flavour,
            )
        {
            return;
        }
        let readonly = pane.readonly || editor_ref.edgeless_readonly() || dispatch.readonly;
        let editors = ShellEditors::new(shell.clone(), view.contributions.live.clone());
        let handle = editors.pane(pane_id, cx);
        (callback, pane.scope, handle, readonly)
    };
    let (callback, scope, editor, readonly) = resolved;
    let event = SurfaceCardActionEvent {
        block_id: dispatch.block_id,
        flavour: dispatch.flavour,
        action_id: dispatch.action_id,
        scope,
        editor,
        anchor: dispatch.anchor,
        readonly,
    };
    callback(&event, window, cx);
}

fn run_peek_surface_card_action(
    shell: &WeakEntity<DesktopShellView>,
    expected_editor_id: EntityId,
    expected_version: u64,
    dispatch: SurfaceCardActionDispatch,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(entity) = shell.upgrade() else {
        return;
    };
    let resolved = {
        let view = entity.read(cx);
        if !view.state.peek_view.is_open()
            || view.state.modal.is_some()
            || view.state.quick_search.open
            || view.cloud.dialog.is_some()
            || crate::cloud::has_collab_modal(view)
            || view.contributions.surface_cards_version != expected_version
        {
            return;
        }
        let Some(callback) = view.contributions.surface_card_action_handler.clone() else {
            return;
        };
        let Some(doc_id) = view.state.peek_view.doc_id.clone() else {
            return;
        };
        let Some(editor_entity) = view.editor_host.peek_entity() else {
            return;
        };
        if editor_entity.entity_id() != expected_editor_id {
            return;
        }
        let editor_ref = editor_entity.read(cx);
        if editor_ref.mode() != PlaygroundMode::Edgeless
            || doc_id != dispatch.doc_id
            || editor_ref.active_doc_id() != Some(dispatch.doc_id.as_str())
            || editor_ref.page_generation() != dispatch.page_generation
            || editor_ref.doc_revision() != dispatch.doc_rev
            || !verify_block_flavour(
                editor_ref,
                &view.contributions.surface_cards,
                &dispatch.block_id,
                &dispatch.flavour,
            )
        {
            return;
        }
        let readonly = editor_ref.edgeless_readonly() || dispatch.readonly;
        let scope = DocScope {
            account: view.active_workspace_scope_parts().0.cloned(),
            workspace_id: view.state.store.active_workspace().id.clone(),
            doc_id,
        };
        (callback, scope, readonly)
    };
    let (callback, scope, readonly) = resolved;
    let event = SurfaceCardActionEvent {
        block_id: dispatch.block_id,
        flavour: dispatch.flavour,
        action_id: dispatch.action_id,
        scope,
        editor: None,
        anchor: dispatch.anchor,
        readonly,
    };
    callback(&event, window, cx);
}

fn clear_editor_surface_cards(editor: &WeakEntity<PlaygroundView>, cx: &mut App) {
    if let Some(entity) = editor.upgrade() {
        entity.update(cx, |view, cx| {
            view.set_surface_cards(Rc::new(SurfaceCardRegistry::new()), cx);
            view.set_surface_card_action_handler(None);
        });
    }
}

impl DesktopShellView {
    /// Sync registered surface card renderers and action handler to one pane's editor,
    /// independent of `pane.readonly` and whether any writable `EditorAction`s are registered.
    pub(crate) fn sync_pane_surface_cards(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        let version = self.contributions.surface_cards_version;
        let has_cards = !self.contributions.surface_cards.is_empty()
            || self.contributions.surface_card_action_handler.is_some();
        if !has_cards {
            if let Some(old) = self.contributions.bound_surface_cards.remove(&pane_id) {
                clear_editor_surface_cards(&old.editor, cx);
            }
            return;
        }
        let live_editor: Option<(EntityId, Entity<PlaygroundView>)> = {
            let live = self.contributions.live.borrow();
            live.panes
                .get(&pane_id)
                .and_then(|pane| pane.editor.upgrade().map(|ed| (pane.editor_id, ed)))
        };
        let Some((editor_id, editor)) = live_editor else {
            if let Some(old) = self.contributions.bound_surface_cards.remove(&pane_id) {
                clear_editor_surface_cards(&old.editor, cx);
            }
            return;
        };
        if let Some(bound) = self.contributions.bound_surface_cards.get(&pane_id)
            && bound.editor_id == editor_id
            && bound.version == version
        {
            return;
        }
        if let Some(old) = self.contributions.bound_surface_cards.remove(&pane_id)
            && old.editor_id != editor_id
        {
            clear_editor_surface_cards(&old.editor, cx);
        }
        let registry = Rc::clone(&self.contributions.surface_cards);
        let handler = self
            .contributions
            .surface_card_action_handler
            .is_some()
            .then(|| make_pane_handler(cx.weak_entity(), pane_id, editor_id, version));
        editor.update(cx, |view, cx| {
            view.set_surface_cards(registry, cx);
            view.set_surface_card_action_handler(handler);
        });
        self.contributions.bound_surface_cards.insert(
            pane_id,
            BoundSurfaceCardTarget {
                editor_id,
                editor: editor.downgrade(),
                version,
            },
        );
    }

    /// Sync registered surface card renderers and action handler to the peek view editor.
    pub(crate) fn sync_peek_surface_cards(&mut self, cx: &mut Context<Self>) {
        let version = self.contributions.surface_cards_version;
        let has_cards = !self.contributions.surface_cards.is_empty()
            || self.contributions.surface_card_action_handler.is_some();
        let peek = self.editor_host.peek_entity();
        let Some(editor) = peek.filter(|_| has_cards) else {
            if let Some(old) = self.contributions.bound_peek_surface_cards.take() {
                clear_editor_surface_cards(&old.editor, cx);
            }
            return;
        };
        let editor_id = editor.entity_id();
        if let Some(bound) = &self.contributions.bound_peek_surface_cards
            && bound.editor_id == editor_id
            && bound.version == version
        {
            return;
        }
        if let Some(old) = self.contributions.bound_peek_surface_cards.take()
            && old.editor_id != editor_id
        {
            clear_editor_surface_cards(&old.editor, cx);
        }
        let registry = Rc::clone(&self.contributions.surface_cards);
        let handler = self
            .contributions
            .surface_card_action_handler
            .is_some()
            .then(|| make_peek_handler(cx.weak_entity(), editor_id, version));
        editor.update(cx, |view, cx| {
            view.set_surface_cards(registry, cx);
            view.set_surface_card_action_handler(handler);
        });
        self.contributions.bound_peek_surface_cards = Some(BoundSurfaceCardTarget {
            editor_id,
            editor: editor.downgrade(),
            version,
        });
    }

    /// Sync surface cards across all live panes and the peek editor, clearing removed panes.
    pub(crate) fn sync_all_surface_cards(&mut self, cx: &mut Context<Self>) {
        let has_cards = !self.contributions.surface_cards.is_empty()
            || self.contributions.surface_card_action_handler.is_some();
        if !has_cards
            && self.contributions.bound_surface_cards.is_empty()
            && self.contributions.bound_peek_surface_cards.is_none()
        {
            return;
        }
        let version = self.contributions.surface_cards_version;
        let panes_synced = if !has_cards {
            self.contributions.bound_surface_cards.is_empty()
        } else {
            let live = self.contributions.live.borrow();
            self.contributions.bound_surface_cards.len() == live.panes.len()
                && (0..live.panes.len()).all(|idx| {
                    let id = live.panes.id_at(idx);
                    let Some(pane) = live.panes.get(&id) else {
                        return false;
                    };
                    self.contributions
                        .bound_surface_cards
                        .get(&id)
                        .is_some_and(|bound| {
                            bound.editor_id == pane.editor_id && bound.version == version
                        })
                })
        };
        if !panes_synced {
            let pane_ids: Vec<PaneId> = {
                let live = self.contributions.live.borrow();
                (0..live.panes.len())
                    .map(|idx| live.panes.id_at(idx))
                    .collect()
            };
            let stale_panes: Vec<PaneId> = self
                .contributions
                .bound_surface_cards
                .keys()
                .copied()
                .filter(|id| !pane_ids.contains(id))
                .collect();
            for stale in stale_panes {
                if let Some(old) = self.contributions.bound_surface_cards.remove(&stale) {
                    clear_editor_surface_cards(&old.editor, cx);
                }
            }
            for pane_id in pane_ids {
                self.sync_pane_surface_cards(pane_id, cx);
            }
        }
        self.sync_peek_surface_cards(cx);
    }

    /// Clear surface card bindings from every pane and peek editor.
    pub(crate) fn clear_all_bound_surface_cards(&mut self, cx: &mut Context<Self>) {
        let stale = std::mem::take(&mut self.contributions.bound_surface_cards);
        for (_, bound) in stale {
            clear_editor_surface_cards(&bound.editor, cx);
        }
        if let Some(bound) = self.contributions.bound_peek_surface_cards.take() {
            clear_editor_surface_cards(&bound.editor, cx);
        }
    }
}
