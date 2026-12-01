use affine_store::{directory::WorkspaceDirectory, workspace_db::WorkspaceDb};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::try_random_client_id;
use ui::Context;

use super::{LocalSession, StoredBlobs, StoredDocs, open_active_workspace};
use crate::{DesktopDocStore, DesktopShellView, DesktopWorkspace, doc_store::WorkspaceBucket};

impl DesktopShellView {
    /// Tell the user that a local workspace could not open or import.
    pub fn show_local_workspace_read_error(&mut self, cx: &mut Context<Self>) {
        let locale = self.state.locale();
        self.notify(
            ui_kit::notification::Notification::error(
                affine_i18n::Key::DesktopLocalWorkspaceReadErrorTitle.t(locale),
            )
            .message(affine_i18n::Key::DesktopLocalWorkspaceReadError.t(locale)),
            cx,
        );
    }

    /// Add one workspace and its session to the mounted local store.
    pub fn append_local_workspace(
        &mut self,
        workspace: DesktopWorkspace,
        docs: &StoredDocs,
        blobs: &StoredBlobs,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.append_local_workspace_inner(workspace, docs, blobs, now_ms)?;
        cx.notify();
        Ok(())
    }

    pub(super) fn append_local_workspace_inner(
        &mut self,
        workspace: DesktopWorkspace,
        docs: &StoredDocs,
        blobs: &StoredBlobs,
        now_ms: i64,
    ) -> Result<()> {
        let local = self
            .local
            .as_ref()
            .context("the shell has no local store")?;
        let store = &mut self.state.store;
        let id = workspace.id.clone();
        if store.workspaces.iter().any(|workspace| workspace.id == id) {
            return Ok(());
        }
        let directory = WorkspaceDirectory::new(WorkspaceDb::new(
            &id,
            affine_store::LOCAL_USER_ID,
            try_random_client_id()?,
        ));
        let mut incoming = DesktopDocStore::showcase_shell(directory);
        incoming.workspaces = vec![workspace];
        incoming.collections.clear();
        incoming.tag_colors.clear();
        let session = open_active_workspace(&mut incoming, Some(docs), now_ms)?;
        incoming.sync_active_workspace_name_from_root();

        let index = store.workspaces.len();
        store.workspaces.append(&mut incoming.workspaces);
        store.workspace_buckets.insert(
            index,
            WorkspaceBucket {
                directory: incoming.directory,
                docs: incoming.docs,
                folder_rows: incoming.folder_rows,
                folder_cache: incoming.folder_cache.into_inner(),
                collections: incoming.collections,
                tag_colors: incoming.tag_colors,
                link_graph: incoming.link_graph,
            },
        );
        self.editor_host.seed_workspace_blobs(&id, blobs);
        local
            .workspaces
            .sessions
            .borrow_mut()
            .insert(id, LocalSession::new(session, blobs.clone()));
        Ok(())
    }
}
