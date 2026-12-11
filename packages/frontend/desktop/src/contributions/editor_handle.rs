//! The document editors of the panes and the narrow handle that a contribution edits a page
//! with.

use std::{
    cell::{Cell, RefCell},
    fmt,
    rc::Rc,
    sync::Arc,
};

use affine_client::AccountAccess;
use blocksuite_playground_doc::{DocResult, read::PageSnapshot, session::PageDocSession};
use playground::{
    EditRejected, EditorSelection, HostActionHandler, HostActions, PageEdit, PlaygroundMode,
    PlaygroundView,
};
use ui::{App, Context, Entity, EntityId, WeakEntity, Window};

use super::{DocScope, EditorAction, run_editor_action};
use crate::{
    DesktopShellView,
    split_view::{DocViewMode, PaneId},
};

/// Actual `Copy` state read from a mounted `PlaygroundView`, tracked alongside shell pane state
/// so in-place document, mode, or read-only updates between `sync_contributions` and
/// `connect_editor_actions` always trigger re-evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EditorViewState {
    pub(crate) page_generation: u64,
    pub(crate) mode: PlaygroundMode,
    pub(crate) page_readonly: bool,
    pub(crate) edgeless_readonly: bool,
}

impl Default for EditorViewState {
    fn default() -> Self {
        Self {
            page_generation: 0,
            mode: PlaygroundMode::Page,
            page_readonly: false,
            edgeless_readonly: false,
        }
    }
}

/// The document editor that a pane shows.
#[derive(Clone)]
pub(crate) struct LivePane {
    pub(crate) editor: WeakEntity<PlaygroundView>,
    pub(crate) editor_id: EntityId,
    pub(crate) editor_state: EditorViewState,
    pub(crate) mode: DocViewMode,
    pub(crate) scope: DocScope,
    /// The account cannot edit the document, it is in the trash, the workspace is a read-only
    /// file, or the pane is locked.
    pub(crate) readonly: bool,
    /// The tab and the navigation entry that show the document. A new visit of the same
    /// document is another entry.
    visit: (u64, u64),
    /// Revision bumped whenever this pane's editor, actual view state, mode, scope, visit, or
    /// read-only state changes.
    pub(crate) scope_revision: u64,
}

/// The editor, actual view state, mode, action revision, scope revision, frame sync epoch, and
/// visibility mask last bound to one pane's editor.
pub(crate) struct BoundPaneActions {
    pub(crate) editor: WeakEntity<PlaygroundView>,
    pub(crate) editor_id: EntityId,
    pub(crate) editor_state: EditorViewState,
    pub(crate) mode: DocViewMode,
    pub(crate) actions_revision: u64,
    pub(crate) scope_revision: u64,
    pub(crate) synced_epoch: u64,
    pub(crate) visible: Vec<bool>,
}

/// What the panes showed when the shell last read them. A handle reads it only while the
/// shell renders; otherwise it reads the shell itself.
#[derive(Default)]
pub(crate) struct LivePanes {
    pub(crate) active: Option<PaneId>,
    pub(crate) panes: LivePaneMap,
    pub(crate) next_scope_revision: u64,
    pub(super) rendering: Rc<Cell<bool>>,
}

#[derive(Default)]
pub(crate) struct LivePaneMap(Vec<(PaneId, LivePane)>);

impl LivePaneMap {
    fn position(&self, id: &PaneId) -> Result<usize, usize> {
        self.0.binary_search_by_key(id, |(key, _)| *key)
    }

    pub(crate) fn get(&self, id: &PaneId) -> Option<&LivePane> {
        self.position(id).ok().map(|index| &self.0[index].1)
    }

    pub(crate) fn get_mut(&mut self, id: &PaneId) -> Option<&mut LivePane> {
        self.position(id).ok().map(|index| &mut self.0[index].1)
    }

    pub(crate) fn insert(&mut self, id: PaneId, pane: LivePane) -> Option<LivePane> {
        match self.position(&id) {
            Ok(index) => Some(std::mem::replace(&mut self.0[index].1, pane)),
            Err(index) => {
                self.0.insert(index, (id, pane));
                None
            }
        }
    }

    pub(crate) fn remove(&mut self, id: &PaneId) -> Option<LivePane> {
        self.position(id).ok().map(|index| self.0.remove(index).1)
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(PaneId) -> bool) {
        self.0.retain(|(id, _)| keep(*id));
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn id_at(&self, index: usize) -> PaneId {
        self.0[index].0
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &PaneId> {
        self.0.iter().map(|(id, _)| id)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

/// Marks the shell as rendering until it drops.
pub(crate) struct Rendering(Rc<Cell<bool>>);

impl Drop for Rendering {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl DesktopShellView {
    /// Mark the shell as rendering until the guard drops, so handles read the panes that the
    /// shell last recorded instead of the shell that the render holds.
    pub(crate) fn rendering_contributions(&self) -> Rendering {
        let rendering = self.contributions.live.borrow().rendering.clone();
        rendering.set(true);
        Rendering(rendering)
    }

    fn is_active_cloud_readonly_or_fenced(&self) -> bool {
        let ws_id = self.state.store.active_workspace().id.as_str();
        let Some(binding) = self.cloud.active_cloud_binding(ws_id) else {
            return false;
        };
        let scope = &binding.scope;
        let remote_id = binding.remote_id.as_str();
        if self
            .cloud
            .write_fenced_workspaces
            .iter()
            .any(|(s, id)| s == scope && id == remote_id)
        {
            return true;
        }
        if matches!(
            self.cloud.access(scope),
            AccountAccess::Sealed | AccountAccess::SignedOut | AccountAccess::VaultLocked
        ) {
            return true;
        }
        if self.cloud.workspace_access.iter().any(|((s, id), access)| {
            s == scope
                && id == remote_id
                && matches!(
                    access,
                    AccountAccess::Sealed | AccountAccess::SignedOut | AccountAccess::VaultLocked
                )
        }) {
            return true;
        }
        self.cloud
            .accounts
            .get(scope)
            .and_then(|acct| acct.workspaces.iter().find(|ws| ws.id == remote_id))
            .is_some_and(|ws| ws.read_only)
    }

    pub(super) fn is_pane_readonly_fast(&self, pane_id: PaneId, tab_id: u64, doc_id: &str) -> bool {
        let ws_id = self.state.store.active_workspace().id.as_str();
        self.state.store.is_readonly_sqlite()
            || self.is_active_cloud_readonly_or_fenced()
            || !self
                .state
                .store
                .get_doc(doc_id)
                .is_some_and(|entry| !entry.meta.trashed)
            || self
                .locked_panes
                .iter()
                .any(|(ws, p, t, d)| *p == pane_id && *t == tab_id && d == doc_id && ws == ws_id)
    }

    /// The document editor that `pane_id` shows now.
    pub(crate) fn live_pane(&self, pane_id: PaneId) -> Option<LivePane> {
        let editor = self.editor_host.pane_entity(pane_id)?;
        let pane = (self.state.split.panes.iter()).find(|pane| pane.id == pane_id)?;
        let doc_id = pane.active_route().doc_id()?;
        let tab = pane.active_tab().id;
        let entry = pane.history.current().map_or(0, |entry| entry.seq);
        Some(LivePane {
            editor_id: editor.entity_id(),
            editor: editor.downgrade(),
            editor_state: EditorViewState::default(),
            mode: pane.active_mode(),
            scope: self.doc_scope(doc_id),
            readonly: self.is_pane_readonly_fast(pane_id, tab, doc_id),
            visit: (tab, entry),
            scope_revision: 0,
        })
    }

    /// Bind the visible editor actions from `self.contributions.visible_buf` to `editor` for
    /// `pane_id`, clearing any previously bound live editor entity for that pane first.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_pane_editor_actions(
        &mut self,
        pane_id: PaneId,
        editor: &Entity<PlaygroundView>,
        editor_id: EntityId,
        editor_state: EditorViewState,
        mode: DocViewMode,
        actions_revision: u64,
        scope_revision: u64,
        sync_epoch: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(prev) = self.contributions.bound.get(&pane_id)
            && prev.editor_id != editor_id
            && let Some(old_editor) = prev.editor.upgrade()
        {
            old_editor.update(cx, |view, _| {
                view.set_host_actions(HostActions::default(), None)
            });
        }
        let actions = &self.contributions.actions;
        let visible_buf = &self.contributions.visible_buf;
        let shown = |surface: fn(&EditorAction) -> bool| {
            (actions.iter().zip(visible_buf.iter()))
                .filter(|(action, shown)| **shown && surface(action))
                .map(|(action, _)| action.action)
                .collect::<Vec<_>>()
        };
        let host_actions = HostActions {
            format_toolbar: shown(|action| action.format_toolbar),
            slash_menu: shown(|action| action.slash_menu),
            empty_paragraph: shown(|action| action.empty_paragraph).first().copied(),
            edgeless_selection: shown(|action| action.edgeless_selection),
            code_block_toolbar: shown(|action| action.code_block_toolbar),
            image_block_toolbar: shown(|action| action.image_block_toolbar),
        };
        let has_any = !host_actions.format_toolbar.is_empty()
            || !host_actions.slash_menu.is_empty()
            || host_actions.empty_paragraph.is_some()
            || !host_actions.edgeless_selection.is_empty()
            || !host_actions.code_block_toolbar.is_empty()
            || !host_actions.image_block_toolbar.is_empty();
        let entry = self
            .contributions
            .bound
            .entry(pane_id)
            .or_insert_with(|| BoundPaneActions {
                editor: editor.downgrade(),
                editor_id,
                editor_state,
                mode,
                actions_revision,
                scope_revision,
                synced_epoch: sync_epoch,
                visible: Vec::new(),
            });
        entry.editor = editor.downgrade();
        entry.editor_id = editor_id;
        entry.editor_state = editor_state;
        entry.mode = mode;
        entry.actions_revision = actions_revision;
        entry.scope_revision = scope_revision;
        entry.synced_epoch = sync_epoch;
        entry.visible.clear();
        entry
            .visible
            .extend_from_slice(&self.contributions.visible_buf);
        let handler: Option<HostActionHandler> = has_any.then(|| {
            let shell = cx.weak_entity();
            let handler: HostActionHandler = Rc::new(move |event, cx| {
                run_editor_action(&shell, pane_id, event, cx);
            });
            handler
        });
        editor.update(cx, |view, _| view.set_host_actions(host_actions, handler));
    }

    /// Clear host actions and handler from one pane's previously bound editor, if still live.
    pub(crate) fn clear_pane_bound_editor_actions(
        &mut self,
        pane_id: PaneId,
        cx: &mut Context<Self>,
    ) {
        if let Some(bound) = self.contributions.bound.remove(&pane_id)
            && let Some(editor) = bound.editor.upgrade()
        {
            editor.update(cx, |view, _| {
                view.set_host_actions(HostActions::default(), None)
            });
        }
    }

    /// Clear host actions and handlers from every bound editor and empty the binding table.
    pub(crate) fn clear_all_bound_editor_actions(&mut self, cx: &mut Context<Self>) {
        if self.contributions.bound.is_empty() {
            return;
        }
        let stale = std::mem::take(&mut self.contributions.bound);
        for (_, bound) in stale {
            if let Some(editor) = bound.editor.upgrade() {
                editor.update(cx, |view, _| {
                    view.set_host_actions(HostActions::default(), None)
                });
            }
        }
    }

    /// Update one pane's `LivePane` entry in place with zero heap allocations when unchanged.
    /// Returns whether `live.panes` changed.
    pub(crate) fn sync_live_pane(&mut self, pane_id: PaneId, cx: &Context<Self>) -> bool {
        let pane_info = self
            .state
            .split
            .panes
            .iter()
            .find(|pane| pane.id == pane_id)
            .and_then(|pane| {
                let doc_id = pane.active_route().doc_id()?;
                let editor = self.editor_host.pane_entity(pane_id)?;
                let tab = pane.active_tab().id;
                let entry = pane.history.current().map_or(0, |entry| entry.seq);
                Some((doc_id, editor, (tab, entry), pane.active_mode()))
            });
        let Some((doc_id, editor, visit, mode)) = pane_info else {
            return self
                .contributions
                .live
                .borrow_mut()
                .panes
                .remove(&pane_id)
                .is_some();
        };
        let editor_id = editor.entity_id();
        let view = editor.read(cx);
        let editor_state = EditorViewState {
            page_generation: view.page_generation(),
            mode: view.mode(),
            page_readonly: view.page_readonly(),
            edgeless_readonly: view.edgeless_readonly(),
        };
        let (account, workspace_id) = self.active_workspace_scope_parts();
        let readonly = self.is_pane_readonly_fast(pane_id, visit.0, doc_id);
        let mut live = self.contributions.live.borrow_mut();
        let next_rev = live.next_scope_revision.wrapping_add(1);
        if let Some(existing) = live.panes.get_mut(&pane_id)
            && existing.editor_id == editor_id
            && existing.visit == visit
            && existing.scope.account.as_ref() == account
            && existing.scope.workspace_id == workspace_id
            && existing.scope.doc_id == doc_id
        {
            if existing.readonly == readonly
                && existing.editor_state == editor_state
                && existing.mode == mode
            {
                return false;
            }
            existing.readonly = readonly;
            existing.editor_state = editor_state;
            existing.mode = mode;
            existing.scope_revision = next_rev;
            live.next_scope_revision = next_rev;
            return true;
        }
        live.next_scope_revision = next_rev;
        live.panes.insert(
            pane_id,
            LivePane {
                editor_id,
                editor: editor.downgrade(),
                editor_state,
                mode,
                scope: DocScope {
                    account: account.cloned(),
                    workspace_id: workspace_id.to_owned(),
                    doc_id: doc_id.to_owned(),
                },
                readonly,
                visit,
                scope_revision: next_rev,
            },
        );
        true
    }

    /// Record what every pane shows in place without reallocating unchanged panes.
    pub(crate) fn sync_live_panes(&mut self, cx: &mut Context<Self>) {
        let active_id = self.state.split.active().id;
        {
            let mut live = self.contributions.live.borrow_mut();
            live.panes.retain(|pane_id| {
                self.state
                    .split
                    .panes
                    .iter()
                    .find(|pane| pane.id == pane_id)
                    .is_some_and(|pane| {
                        pane.active_route().doc_id().is_some()
                            && self.editor_host.pane_entity(pane.id).is_some()
                    })
            });
            live.active = Some(active_id);
        }
        let pane_count = self.state.split.panes.len();
        for idx in 0..pane_count {
            let pane_id = self.state.split.panes[idx].id;
            self.sync_live_pane(pane_id, cx);
        }
        let has_stale_bound = !self.contributions.bound.is_empty() && {
            let live = self.contributions.live.borrow();
            self.contributions
                .bound
                .keys()
                .any(|pane_id| live.panes.get(pane_id).is_none())
        };
        if has_stale_bound {
            let stale_ids: Vec<PaneId> = {
                let live = self.contributions.live.borrow();
                self.contributions
                    .bound
                    .keys()
                    .copied()
                    .filter(|pane_id| live.panes.get(pane_id).is_none())
                    .collect()
            };
            for pane_id in stale_ids {
                self.clear_pane_bound_editor_actions(pane_id, cx);
            }
        }
    }
}

/// Why an [`EditorHandle`] did not read or edit its page.
#[derive(Debug)]
pub enum EditorError {
    /// The pane shows another document or another visit of it, the pane is closed, or the
    /// editor was built again.
    Stale,
    ReadOnly,
    /// An input method composes text.
    Composing,
    Rejected(EditRejected),
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale => f.write_str("the editor no longer shows the document"),
            Self::ReadOnly => f.write_str("the document is read-only"),
            Self::Composing => f.write_str("input method composition is active"),
            Self::Rejected(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for EditorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rejected(err) => Some(err),
            Self::Stale | Self::ReadOnly | Self::Composing => None,
        }
    }
}

/// The document editors of one shell.
#[derive(Clone)]
pub struct ShellEditors {
    shell: WeakEntity<DesktopShellView>,
    live: Rc<RefCell<LivePanes>>,
}

impl ShellEditors {
    pub(crate) fn new(shell: WeakEntity<DesktopShellView>, live: Rc<RefCell<LivePanes>>) -> Self {
        Self { shell, live }
    }

    /// Read the shell, or the panes that it last recorded while it renders.
    fn read<T>(&self, cx: &App, read: impl FnOnce(&DesktopShellView) -> T) -> Option<T> {
        if self.live.borrow().rendering.get() {
            return None;
        }
        let shell = self.shell.upgrade()?;
        Some(read(shell.read(cx)))
    }

    fn active_pane(&self, cx: &App) -> Option<PaneId> {
        self.read(cx, |shell| shell.state.split.active().id)
            .or(self.live.borrow().active)
    }

    fn pane_ids(&self, cx: &App) -> Vec<PaneId> {
        (self.read(cx, |shell| {
            shell.state.split.panes.iter().map(|pane| pane.id).collect()
        }))
        .unwrap_or_else(|| self.live.borrow().panes.keys().copied().collect())
    }

    fn live_pane(&self, pane_id: PaneId, cx: &App) -> Option<LivePane> {
        match self.read(cx, |shell| shell.live_pane(pane_id)) {
            Some(pane) => pane,
            None => self.live.borrow().panes.get(&pane_id).cloned(),
        }
    }

    /// The editor of the active pane, when the pane shows a document.
    pub fn active(&self, cx: &App) -> Option<EditorHandle> {
        self.pane(self.active_pane(cx)?, cx)
    }

    /// An editor that shows `scope`, the editor of the active pane first.
    pub fn for_doc(&self, scope: &DocScope, cx: &App) -> Option<EditorHandle> {
        let active = self.active_pane(cx);
        let mut panes = self.pane_ids(cx);
        panes.sort_by_key(|pane| Some(*pane) != active);
        (panes.into_iter())
            .find_map(|pane| self.pane(pane, cx).filter(|handle| handle.scope() == scope))
    }

    pub(crate) fn pane(&self, pane_id: PaneId, cx: &App) -> Option<EditorHandle> {
        let pane = self.live_pane(pane_id, cx)?;
        let view = pane.editor.upgrade()?;
        let view = view.read(cx);
        (view.active_page_id() == Some(pane.scope.doc_id.as_str())).then(|| EditorHandle {
            editors: self.clone(),
            pane_id,
            generation: view.page_generation(),
            pane,
        })
    }
}

/// Reads and edits the one document that a pane showed when the handle was made. Each call
/// first reads the pane again and fails with [`EditorError::Stale`] once the pane shows
/// another document or another visit of it, closes, or builds its editor again, so a handle
/// never reaches another document.
#[derive(Clone)]
pub struct EditorHandle {
    editors: ShellEditors,
    pane_id: PaneId,
    pane: LivePane,
    generation: u64,
}

impl EditorHandle {
    pub fn scope(&self) -> &DocScope {
        &self.pane.scope
    }

    /// Whether the pane still shows the document of the handle in the same editor.
    pub fn is_live(&self, cx: &App) -> bool {
        self.view(cx).is_ok()
    }

    /// The selection of the document, with read-only also set where the pane locks it.
    pub fn selection_snapshot(&self, cx: &App) -> Result<EditorSelection, EditorError> {
        let (view, pane_readonly) = self.view(cx)?;
        let mut selection = view
            .read(cx)
            .editor_selection(cx)
            .ok_or(EditorError::Stale)?;
        selection.readonly |= pane_readonly;
        Ok(selection)
    }

    /// Visible world-space viewport `[x, y, w, h]` when the pane shows an Edgeless canvas, or
    /// `None` in Page mode, before the editor is mounted, or when the handle is stale.
    pub fn edgeless_viewport_bounds(&self, cx: &App) -> Option<[f64; 4]> {
        let (view, _) = self.view(cx).ok()?;
        view.read(cx).edgeless_viewport_bounds()
    }

    /// Run `edit` as one undo step through [`PlaygroundView::edit_page`]. A read-only document
    /// or an active composition refuses it before any write.
    pub fn edit_page<R>(
        &self,
        cx: &mut App,
        edit: impl FnOnce(&mut PageDocSession) -> DocResult<R> + Clone,
    ) -> Result<PageEdit<R>, EditorError> {
        let selection = self.selection_snapshot(cx)?;
        if selection.readonly {
            return Err(EditorError::ReadOnly);
        }
        if selection.composing {
            return Err(EditorError::Composing);
        }
        let (view, _) = self.view(cx)?;
        view.update(cx, |view, cx| view.edit_page(cx, edit))
            .map_err(EditorError::Rejected)
    }

    /// The page that the pane shows, as its editor read it last.
    pub fn read_page(&self, cx: &App) -> Result<Rc<PageSnapshot>, EditorError> {
        let (view, _) = self.view(cx)?;
        view.read(cx)
            .shared_page_snapshot()
            .ok_or(EditorError::Stale)
    }

    /// Read raw bytes of a blob attached to the shown document, without copying.
    pub fn blob_bytes(
        &self,
        source_id: &str,
        cx: &App,
    ) -> Result<Option<Arc<Vec<u8>>>, EditorError> {
        let (view, _) = self.view(cx)?;
        Ok(view.read(cx).document().blobs.get(source_id).cloned())
    }

    /// Insert blob bytes into the shown writable document's `BlobMap` under the same read-only
    /// and IME composition guards as [`Self::edit_page`]. `DesktopEditorHost::sync_blobs`
    /// persists and broadcasts the entry automatically on the next shell sync.
    pub fn insert_blob(
        &self,
        source_id: String,
        bytes: Arc<Vec<u8>>,
        cx: &mut App,
    ) -> Result<(), EditorError> {
        let selection = self.selection_snapshot(cx)?;
        if selection.readonly {
            return Err(EditorError::ReadOnly);
        }
        if selection.composing {
            return Err(EditorError::Composing);
        }
        let (view, _) = self.view(cx)?;
        view.update(cx, |view, cx| {
            view.edit_document(cx, |doc| {
                doc.blobs.insert(source_id, bytes);
            });
        });
        if let Some(shell) = self.editors.shell.upgrade() {
            shell.update(cx, |_, cx| cx.notify());
        }
        Ok(())
    }

    /// Undo the last local step of the page, as `Mod+Z` does in the editor of the pane.
    /// `window` is the window of the pane.
    pub fn undo(&self, window: &mut Window, cx: &mut App) -> Result<(), EditorError> {
        let selection = self.selection_snapshot(cx)?;
        if selection.readonly {
            return Err(EditorError::ReadOnly);
        }
        if selection.composing {
            return Err(EditorError::Composing);
        }
        let (view, _) = self.view(cx)?;
        view.update(cx, |view, cx| view.history(false, window, cx))
            .map_err(|err| EditorError::Rejected(EditRejected::Doc(err)))
    }

    /// The number of local commits of the editor of the pane. Two equal reads tell that no
    /// local change, of the user or of a contribution, came between them.
    pub fn local_commits(&self, cx: &App) -> Result<u64, EditorError> {
        Ok(self.view(cx)?.0.read(cx).local_commits())
    }

    /// Scroll `block_id` into view when needed and draw a box around it for `duration_ms`
    /// without a document write. Returns `false` when the document has no such block or the
    /// editor shows Edgeless mode.
    pub fn highlight_block(
        &self,
        block_id: &str,
        duration_ms: u64,
        cx: &mut App,
    ) -> Result<bool, EditorError> {
        let (view, _) = self.view(cx)?;
        Ok(view.update(cx, |view, cx| {
            view.highlight_block(block_id, duration_ms, cx)
        }))
    }

    fn view(&self, cx: &App) -> Result<(Entity<PlaygroundView>, bool), EditorError> {
        let pane = (self.editors.live_pane(self.pane_id, cx)).ok_or(EditorError::Stale)?;
        if pane.editor_id != self.pane.editor_id
            || pane.scope != self.pane.scope
            || pane.visit != self.pane.visit
        {
            return Err(EditorError::Stale);
        }
        let view = self.pane.editor.upgrade().ok_or(EditorError::Stale)?;
        let shown = view.read(cx);
        if shown.active_page_id() != Some(self.pane.scope.doc_id.as_str())
            || shown.page_generation() != self.generation
        {
            return Err(EditorError::Stale);
        }
        Ok((view, pane.readonly))
    }
}
