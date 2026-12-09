//! Read-only workspace document directory handle for contributed mobile views.

use std::{cell::RefCell, rc::Rc};

use affine_store::{AccountScope, directory::DocMode};
use ui::{App, WeakEntity};

use super::{DocScope, LiveEditorState};
use crate::MobileShellView;

/// Read-only document summary exposed to contributed views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocDirectoryEntry {
    pub doc_id: String,
    pub title: String,
    pub primary_mode: DocMode,
}

#[derive(Default)]
pub(super) struct LiveDirectory {
    account: Option<AccountScope>,
    workspace_id: String,
    docs_rev: Option<u64>,
    accessible: bool,
    docs: Vec<DocDirectoryEntry>,
}

/// Read-only handle to the active workspace's non-trashed documents.
///
/// Queries are scoped to [`DocScope`] and return empty results when the scope names another
/// workspace or account, or when the account or workspace is sealed or signed out. No write
/// operations are exposed.
#[derive(Clone)]
pub struct ShellDocDirectory {
    shell: WeakEntity<MobileShellView>,
    live: Rc<RefCell<LiveEditorState>>,
    directory: Rc<RefCell<LiveDirectory>>,
}

impl ShellDocDirectory {
    pub(super) fn new(
        shell: WeakEntity<MobileShellView>,
        live: Rc<RefCell<LiveEditorState>>,
        directory: Rc<RefCell<LiveDirectory>>,
    ) -> Self {
        Self {
            shell,
            live,
            directory,
        }
    }

    /// Return all non-trashed documents of `scope`'s workspace in recency order.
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

    /// Look up one non-trashed document by ID in `scope`'s workspace.
    pub fn get_doc(&self, scope: &DocScope, doc_id: &str, cx: &App) -> Option<DocDirectoryEntry> {
        if doc_id.is_empty() {
            return None;
        }
        self.list_docs(scope, cx)
            .into_iter()
            .find(|entry| entry.doc_id == doc_id)
    }

    /// Query non-trashed documents of `scope`'s workspace matching `query` (case-insensitive
    /// substring match on title), returning at most `limit` matches in recency order.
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
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return docs.into_iter().take(limit).collect();
        }
        docs.into_iter()
            .filter(|doc| doc.title.to_lowercase().contains(&needle))
            .take(limit)
            .collect()
    }
}

impl MobileShellView {
    pub(super) fn read_workspace_docs(&self, scope: &DocScope) -> Vec<DocDirectoryEntry> {
        let active = self.doc_scope("");
        if scope.account != active.account
            || scope.workspace_id != active.workspace_id
            || !self.workspace_is_accessible(scope)
        {
            return Vec::new();
        }
        collect_active_workspace_docs(self)
    }

    pub(super) fn sync_live_directory(&mut self) {
        if !self.contributions.directory_used.get() {
            return;
        }
        let active = self.doc_scope("");
        let accessible = self.workspace_is_accessible(&active);
        let docs_rev = self.state.active_workspace().docs_revision();
        let mut live = self.contributions.live_directory.borrow_mut();
        if live.docs_rev == Some(docs_rev)
            && live.account == active.account
            && live.workspace_id == active.workspace_id
            && live.accessible == accessible
        {
            return;
        }
        live.account = active.account;
        live.workspace_id = active.workspace_id;
        live.docs_rev = Some(docs_rev);
        live.accessible = accessible;
        live.docs = if accessible {
            collect_active_workspace_docs(self)
        } else {
            Vec::new()
        };
    }
}

fn collect_active_workspace_docs(shell: &MobileShellView) -> Vec<DocDirectoryEntry> {
    let mut docs: Vec<(&crate::MobileDocRecord, i64)> = shell
        .state
        .active_workspace()
        .docs
        .iter()
        .filter(|doc| !doc.trashed)
        .map(|doc| (doc, doc.updated_at_ms))
        .collect();
    docs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));
    docs.into_iter()
        .map(|(doc, _)| DocDirectoryEntry {
            doc_id: doc.id.clone(),
            title: doc.title.clone(),
            primary_mode: doc.primary_mode,
        })
        .collect()
}
