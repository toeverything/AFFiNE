//! Narrow handle that a mobile contribution reads and edits the active page with.

use std::{
    cell::{Cell, RefCell},
    fmt,
    rc::Rc,
    sync::Arc,
};

use blocksuite_playground_doc::{
    DocResult,
    read::PageSnapshot,
    session::{HistoryGroupId, PageDocSession},
};
use playground::{EditRejected, EditorSelection, PageEdit, PlaygroundView};
use ui::{App, Entity, EntityId, WeakEntity, Window};

use super::DocScope;
use crate::{MobileRoute, MobileShellView};

/// The document editor that the mobile shell currently shows.
#[derive(Clone)]
pub(crate) struct LiveMobileEditor {
    pub(crate) editor: WeakEntity<PlaygroundView>,
    pub(crate) editor_id: EntityId,
    pub(crate) scope: DocScope,
    is_cloud: bool,
    raw_account_id: String,
    raw_server_endpoint: String,
    /// The document is read-only, in the trash, or the workspace is write-fenced.
    pub(crate) readonly: bool,
    /// The history sequence of the visit that opened this page.
    pub(crate) visit_seq: u64,
}

/// Snapshot of the live mobile editor, read only while the shell renders.
#[derive(Default)]
pub(crate) struct LiveEditorState {
    pub(crate) editor: Option<LiveMobileEditor>,
    pub(super) rendering: Rc<Cell<bool>>,
}

/// Marks the shell as rendering until it drops.
pub(crate) struct Rendering(Rc<Cell<bool>>);

impl Drop for Rendering {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl MobileShellView {
    /// Mark the shell as rendering until the guard drops, so handles read cached state instead
    /// of re-entering the shell entity during render.
    pub(crate) fn rendering_contributions(&self) -> Rendering {
        let rendering = self.contributions.live.borrow().rendering.clone();
        rendering.set(true);
        Rendering(rendering)
    }

    pub(crate) fn live_editor(&self) -> Option<LiveMobileEditor> {
        let MobileRoute::Page(doc_id) = &self.state.route else {
            return None;
        };
        let editor = self.page_editor_entity()?;
        let ws = self.state.active_workspace();
        let ws_id = ws.summary.id.as_str();
        let readonly =
            self.state.page_readonly(doc_id) || self.state.is_workspace_write_fenced(ws_id);
        let visit_seq = ws.history.current().map_or(0, |entry| entry.seq);
        Some(LiveMobileEditor {
            editor_id: editor.entity_id(),
            editor: editor.downgrade(),
            scope: self.doc_scope(doc_id),
            is_cloud: ws.summary.is_cloud,
            raw_account_id: ws.scope.account_id.clone(),
            raw_server_endpoint: ws.scope.server_endpoint.clone(),
            readonly,
            visit_seq,
        })
    }

    pub(crate) fn sync_live_editor(&mut self) {
        let MobileRoute::Page(doc_id) = &self.state.route else {
            self.contributions.live.borrow_mut().editor = None;
            return;
        };
        let Some(editor) = self.page_editor_entity() else {
            self.contributions.live.borrow_mut().editor = None;
            return;
        };
        let editor_id = editor.entity_id();
        let ws = self.state.active_workspace();
        let ws_id = ws.summary.id.as_str();
        let readonly =
            self.state.page_readonly(doc_id) || self.state.is_workspace_write_fenced(ws_id);
        let visit_seq = ws.history.current().map_or(0, |entry| entry.seq);

        let mut slot = self.contributions.live.borrow_mut();
        if let Some(existing) = slot.editor.as_mut()
            && existing.editor_id == editor_id
            && existing.visit_seq == visit_seq
            && existing.scope.workspace_id == ws_id
            && existing.scope.doc_id == doc_id.as_str()
            && existing.is_cloud == ws.summary.is_cloud
            && existing.raw_account_id == ws.scope.account_id
            && existing.raw_server_endpoint == ws.scope.server_endpoint
        {
            existing.readonly = readonly;
            return;
        }
        slot.editor = Some(LiveMobileEditor {
            editor_id,
            editor: editor.downgrade(),
            scope: self.doc_scope(doc_id),
            is_cloud: ws.summary.is_cloud,
            raw_account_id: ws.scope.account_id.clone(),
            raw_server_endpoint: ws.scope.server_endpoint.clone(),
            readonly,
            visit_seq,
        });
    }
}

/// Why a [`MobileEditorHandle`] did not read or edit its page.
#[derive(Debug)]
pub enum EditorError {
    /// The shell shows another document or another visit of it, left the page route, or built
    /// its editor again.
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

/// Handle to the embedded page editor of one mobile shell.
#[derive(Clone)]
pub struct MobileEditors {
    shell: WeakEntity<MobileShellView>,
    live: Rc<RefCell<LiveEditorState>>,
}

impl MobileEditors {
    pub(crate) fn new(
        shell: WeakEntity<MobileShellView>,
        live: Rc<RefCell<LiveEditorState>>,
    ) -> Self {
        Self { shell, live }
    }

    fn current(&self, cx: &App) -> Option<LiveMobileEditor> {
        if !self.live.borrow().rendering.get()
            && let Some(shell) = self.shell.upgrade()
        {
            return shell.read(cx).live_editor();
        }
        self.live.borrow().editor.clone()
    }

    /// The active page editor, when the shell is on a `Page` route with a mounted editor.
    pub fn active(&self, cx: &App) -> Option<MobileEditorHandle> {
        let live = self.current(cx)?;
        let view = live.editor.upgrade()?;
        let shown = view.read(cx);
        (shown.active_page_id() == Some(live.scope.doc_id.as_str())).then(|| MobileEditorHandle {
            editors: self.clone(),
            generation: shown.page_generation(),
            live,
        })
    }

    /// The active page editor if it currently shows `scope`.
    pub fn for_doc(&self, scope: &DocScope, cx: &App) -> Option<MobileEditorHandle> {
        self.active(cx).filter(|handle| handle.scope() == scope)
    }
}

/// Reads and edits the single document that the mobile shell showed when the handle was made.
/// Each call re-checks the live editor and fails with [`EditorError::Stale`] once the shell
/// navigates away, starts a new visit, or rebuilds the editor.
#[derive(Clone)]
pub struct MobileEditorHandle {
    editors: MobileEditors,
    live: LiveMobileEditor,
    generation: u64,
}

impl MobileEditorHandle {
    pub fn scope(&self) -> &DocScope {
        &self.live.scope
    }

    /// Whether the shell still shows the handle's document in the same editor.
    pub fn is_live(&self, cx: &App) -> bool {
        self.view(cx).is_ok()
    }

    /// The selection of the document, with `readonly` also set when the shell locks it.
    pub fn selection_snapshot(&self, cx: &App) -> Result<EditorSelection, EditorError> {
        let (view, shell_readonly) = self.view(cx)?;
        let mut selection = view
            .read(cx)
            .editor_selection(cx)
            .ok_or(EditorError::Stale)?;
        selection.readonly |= shell_readonly;
        Ok(selection)
    }

    /// The real Edgeless camera zoom factor, or `None` in Page mode, before the canvas has
    /// non-zero layout dimensions, or when the handle is stale.
    pub fn edgeless_zoom(&self, cx: &App) -> Option<f64> {
        let (view, _) = self.view(cx).ok()?;
        let shown = view.read(cx);
        shown.edgeless_viewport_bounds()?;
        Some(f64::from(shown.edgeless_camera().zoom))
    }

    /// Visible world-space viewport `[x, y, w, h]` when the editor shows an Edgeless canvas, or
    /// `None` in Page mode, before the canvas has non-zero layout dimensions, or when the handle
    /// is stale.
    pub fn edgeless_viewport_bounds(&self, cx: &App) -> Option<[f64; 4]> {
        let (view, _) = self.view(cx).ok()?;
        view.read(cx).edgeless_viewport_bounds()
    }

    /// The page that the editor shows, as it last read it, without copying.
    pub fn read_page(&self, cx: &App) -> Result<std::sync::Arc<PageSnapshot>, EditorError> {
        let (view, _) = self.view(cx)?;
        view.read(cx)
            .shared_page_snapshot()
            .ok_or(EditorError::Stale)
    }

    /// Run `edit` as one undo step through [`PlaygroundView::edit_page`]. A read-only document
    /// or an active IME composition refuses it before any write.
    pub fn edit_page<R>(
        &self,
        cx: &mut App,
        edit: impl FnOnce(&mut PageDocSession) -> DocResult<R> + Clone,
    ) -> Result<PageEdit<R>, EditorError> {
        self.edit_page_with_group(None, cx, edit)
    }

    /// Put consecutive edits with this group ID in one undo step.
    pub fn edit_page_in_group<R>(
        &self,
        group: HistoryGroupId,
        cx: &mut App,
        edit: impl FnOnce(&mut PageDocSession) -> DocResult<R> + Clone,
    ) -> Result<PageEdit<R>, EditorError> {
        self.edit_page_with_group(Some(group), cx, edit)
    }

    fn edit_page_with_group<R>(
        &self,
        group: Option<HistoryGroupId>,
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
        view.update(cx, |view, cx| view.edit_page_with_group(group, cx, edit))
            .map_err(EditorError::Rejected)
    }

    /// Undo the last local step of the page.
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

    /// The number of tracked local commits of the editor.
    pub fn local_commits(&self, cx: &App) -> Result<u64, EditorError> {
        Ok(self.view(cx)?.0.read(cx).local_commits())
    }

    /// Scroll `block_id` into view when needed and draw a paint-only box around it for
    /// `duration_ms`. Returns `false` when the document has no such block or is in Edgeless mode.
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

    /// Read raw bytes of a blob attached to the shown document, without copying.
    pub fn blob_bytes(
        &self,
        source_id: &str,
        cx: &App,
    ) -> Result<Option<Arc<Vec<u8>>>, EditorError> {
        let (view, _) = self.view(cx)?;
        Ok(view.read(cx).document().blobs.get(source_id).cloned())
    }

    /// Insert blob bytes into both the active workspace's local blob store (for durable SQLite
    /// and cloud sync persistence) and the shown writable document's in-memory `BlobMap`, under
    /// the same read-only and IME guards as [`Self::edit_page`].
    pub fn insert_blob(
        &self,
        source_id: String,
        mime: &str,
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
        if let Some(shell) = self.editors.shell.upgrade() {
            let persist_id = source_id.clone();
            let persist_bytes = bytes.clone();
            shell.update(cx, |shell, cx| {
                shell
                    .state
                    .active_workspace_mut()
                    .put_local_blob(&persist_id, mime, persist_bytes);
                cx.notify();
            });
        }
        view.update(cx, |view, cx| {
            view.edit_document(cx, |doc| {
                doc.blobs.insert(source_id, bytes);
            });
        });
        Ok(())
    }

    fn view(&self, cx: &App) -> Result<(Entity<PlaygroundView>, bool), EditorError> {
        let live = self.editors.current(cx).ok_or(EditorError::Stale)?;
        if live.editor_id != self.live.editor_id
            || live.scope != self.live.scope
            || live.visit_seq != self.live.visit_seq
        {
            return Err(EditorError::Stale);
        }
        let view = self.live.editor.upgrade().ok_or(EditorError::Stale)?;
        let shown = view.read(cx);
        if shown.active_page_id() != Some(self.live.scope.doc_id.as_str())
            || shown.page_generation() != self.generation
        {
            return Err(EditorError::Stale);
        }
        Ok((view, live.readonly))
    }
}
