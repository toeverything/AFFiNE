//! Read-only workspace document directory handle for contributed views.

use std::{cell::RefCell, rc::Rc};

use affine_store::{AccountScope, directory::DocMode};
use blocksuite_editor::directory::{
    DocQueryRequest, EditorDocId, EditorDocMode, EditorDocSummary, InMemoryDocDirectory,
    WorkspaceDocDirectory,
};
use ui::{App, WeakEntity};

use super::{DocScope, LivePanes};
use crate::{DesktopShellView, split_view::DocViewMode};

/// Read-only document summary exposed to contributed views (such as document pickers).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocDirectoryEntry {
    pub doc_id: String,
    pub title: String,
    pub primary_mode: DocViewMode,
}

#[derive(Default)]
pub(super) struct LiveDirectory {
    account: Option<AccountScope>,
    workspace_id: String,
    meta_rev: Option<u64>,
    accessible: bool,
    docs: Vec<DocDirectoryEntry>,
}

/// Read-only handle to the active workspace's non-trashed documents.
///
/// Queries are scoped to [`DocScope`] and return an empty list when the scope names another
/// workspace or account, or when the account or workspace is sealed or signed out. No write
/// operations are exposed.
#[derive(Clone)]
pub struct ShellDocDirectory {
    shell: WeakEntity<DesktopShellView>,
    live: Rc<RefCell<LivePanes>>,
    directory: Rc<RefCell<LiveDirectory>>,
}

impl ShellDocDirectory {
    pub(super) fn new(
        shell: WeakEntity<DesktopShellView>,
        live: Rc<RefCell<LivePanes>>,
        directory: Rc<RefCell<LiveDirectory>>,
    ) -> Self {
        Self {
            shell,
            live,
            directory,
        }
    }

    /// Return all non-trashed documents of `scope`'s workspace in most-recently-updated order.
    pub fn list_docs(&self, scope: &DocScope, cx: &App) -> Vec<DocDirectoryEntry> {
        if !self.live.borrow().rendering.get()
            && let Some(shell) = self.shell.upgrade()
        {
            return shell.read(cx).read_workspace_docs(scope);
        }
        let cached = self.directory.borrow();
        if cached.accessible
            && cached.account == scope.account
            && cached.workspace_id == scope.workspace_id
        {
            cached.docs.clone()
        } else {
            Vec::new()
        }
    }

    /// Query non-trashed documents of `scope`'s workspace matching `query` via
    /// [`WorkspaceDocDirectory::query_linked_docs`], returning at most `limit` matches.
    pub fn query_docs(
        &self,
        scope: &DocScope,
        query: &str,
        limit: usize,
        cx: &App,
    ) -> Vec<DocDirectoryEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let docs = self.list_docs(scope, cx);
        if docs.is_empty() || query.trim().is_empty() {
            return docs.into_iter().take(limit).collect();
        }
        let mut dir = InMemoryDocDirectory::new();
        let total = docs.len() as i64;
        for (idx, doc) in docs.into_iter().enumerate() {
            let mode = match doc.primary_mode {
                DocViewMode::Page => EditorDocMode::Page,
                DocViewMode::Edgeless => EditorDocMode::Edgeless,
            };
            dir.upsert(EditorDocSummary {
                id: EditorDocId::new(doc.doc_id),
                title: doc.title,
                mode,
                // Preserve `visible_docs()` recency order as deterministic tie-breaker.
                updated_at_ms: total - idx as i64,
            });
        }
        let req = DocQueryRequest::new(query, limit);
        let Ok(page) = dir.query_linked_docs(&req) else {
            return Vec::new();
        };
        page.items
            .into_iter()
            .map(|matched| DocDirectoryEntry {
                doc_id: matched.doc.id.0,
                title: matched.doc.title,
                primary_mode: match matched.doc.mode {
                    EditorDocMode::Page => DocViewMode::Page,
                    EditorDocMode::Edgeless => DocViewMode::Edgeless,
                },
            })
            .collect()
    }
}

fn doc_mode_to_view_mode(mode: DocMode) -> DocViewMode {
    match mode {
        DocMode::Page => DocViewMode::Page,
        DocMode::Edgeless => DocViewMode::Edgeless,
    }
}

impl DesktopShellView {
    pub(super) fn read_workspace_docs(&self, scope: &DocScope) -> Vec<DocDirectoryEntry> {
        let active = self.doc_scope("");
        if scope.account != active.account
            || scope.workspace_id != active.workspace_id
            || !self.workspace_is_accessible(scope)
        {
            return Vec::new();
        }
        self.state
            .store
            .visible_docs()
            .into_iter()
            .map(|meta| DocDirectoryEntry {
                doc_id: meta.id.clone(),
                title: meta.title.clone(),
                primary_mode: doc_mode_to_view_mode(meta.default_mode),
            })
            .collect()
    }

    pub(super) fn sync_live_directory(&mut self) {
        let active = self.doc_scope("");
        let accessible = self.workspace_is_accessible(&active);
        let meta_rev = self.state.store.derived.meta_rev;
        let mut live = self.contributions.live_directory.borrow_mut();
        if live.meta_rev == Some(meta_rev)
            && live.account == active.account
            && live.workspace_id == active.workspace_id
            && live.accessible == accessible
        {
            return;
        }
        live.account = active.account;
        live.workspace_id = active.workspace_id;
        live.meta_rev = Some(meta_rev);
        live.accessible = accessible;
        live.docs = if accessible {
            self.state
                .store
                .visible_docs()
                .into_iter()
                .map(|meta| DocDirectoryEntry {
                    doc_id: meta.id.clone(),
                    title: meta.title.clone(),
                    primary_mode: doc_mode_to_view_mode(meta.default_mode),
                })
                .collect()
        } else {
            Vec::new()
        };
    }
}
