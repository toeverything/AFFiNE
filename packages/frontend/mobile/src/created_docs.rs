//! Documents that the embedded editor creates: their registration in the connected session.

use affine_client::ClientResult;

use crate::{
    MobileShellView, MobileWorkspaceBridge, host_sync_bridge::WorkspaceKey,
    shell_actions::try_workspace_bridge,
};

impl MobileShellView {
    /// Record `CreateDoc` items drained during `render()` into their originating workspace buckets
    /// and immediately attempt persistence.
    pub(crate) fn record_created_editor_docs(
        &mut self,
        created: Vec<crate::views::page_directory::ScopedCreatedDoc>,
        now_ms: f64,
    ) {
        self.enqueue_scoped_created_docs(created);
        self.persist_created_editor_docs(now_ms);
    }

    pub(crate) fn enqueue_scoped_created_docs(
        &mut self,
        created: Vec<crate::views::page_directory::ScopedCreatedDoc>,
    ) {
        for (scope, doc) in created {
            if let Some(ws) = self
                .state
                .workspace_store
                .iter()
                .find(|ws| ws.scope == scope)
            {
                let key = WorkspaceKey::of(ws);
                self.pending_created_docs.entry(key).or_default().push(doc);
            }
        }
    }

    fn drain_pending_created_editor_docs(&mut self, now_ms: i64) {
        let dir = self.page_editor.dir.clone();
        let created = crate::views::page_directory::drain_created_docs_for_shell(
            &mut self.state,
            &dir,
            now_ms,
        );
        if !created.is_empty() {
            self.enqueue_scoped_created_docs(created);
        }
    }

    /// Register queued created documents belonging to `bridge`'s workspace before the initial
    /// `sync_into_state` prunes non-session shell documents on reconnect.
    pub(crate) fn register_pending_created_docs_for_bridge(
        &mut self,
        bridge: &mut MobileWorkspaceBridge,
        now_ms: i64,
    ) {
        self.drain_pending_created_editor_docs(now_ms);
        let ws = self.state.active_workspace();
        if !bridge.is_for(ws) {
            return;
        }
        let key = WorkspaceKey::of(ws);
        if let Some(pending) = self.pending_created_docs.get(&key)
            && bridge
                .register_created_docs(ws, pending, now_ms)
                .is_ok_and(|all_registered| all_registered)
        {
            self.pending_created_docs.remove(&key);
        }
    }

    /// Shared sync entry for `tick`, `flush_connected_workspace`, `prepare_workspace_detach`, and
    /// immediate `CreateDoc` persistence: drains any pre-render `CreateDoc`s into their originating
    /// workspaces, registers pending created documents of the connected workspace first, and clears
    /// them only on success.
    pub(crate) fn sync_connected_workspace_bridge(
        &mut self,
        bridge: &mut MobileWorkspaceBridge,
        now_ms: i64,
    ) -> ClientResult<usize> {
        self.drain_pending_created_editor_docs(now_ms);
        let Some(ws) = self
            .connection
            .as_ref()
            .and_then(|c| c.workspace(&self.state))
        else {
            return Ok(0);
        };
        let key = WorkspaceKey::of(ws);
        if let Some(pending) = self.pending_created_docs.get(&key) {
            if bridge.register_created_docs(ws, pending, now_ms)? {
                self.pending_created_docs.remove(&key);
                return Ok(1);
            }
            return Ok(0);
        }
        bridge.sync_from_workspace(ws, now_ms)
    }

    /// Drop queued created documents only for workspaces that were removed from `workspace_store`
    /// (for example on account sign-out or workspace deletion).
    pub(crate) fn prune_removed_pending_created_docs(&mut self) {
        self.pending_created_docs.retain(|key, _| {
            self.state
                .workspace_store
                .iter()
                .any(|ws| WorkspaceKey::of(ws) == *key)
        });
    }

    /// Immediately register newly created editor documents (`@` linked doc / journal) in the
    /// mounted `WorkspaceSession` and wake SQLite/cloud persistence so they survive a cold restart
    /// even if the user never opens them.
    pub(crate) fn persist_created_editor_docs(&mut self, now_ms: f64) {
        self.prune_removed_pending_created_docs();
        let key = WorkspaceKey::of(self.state.active_workspace());
        let Some(connection) = &self.connection else {
            return;
        };
        if !connection.is_workspace(self.state.active_workspace()) {
            return;
        }
        let Some(shared) = self.workspace_bridge.clone() else {
            return;
        };
        let doc_now_ms = self.doc_edit_time_ms(now_ms);
        let has_pending_for_ws = self.pending_created_docs.contains_key(&key);
        if let Ok(mut bridge) = try_workspace_bridge(&shared) {
            let _ = self.sync_connected_workspace_bridge(&mut bridge, doc_now_ms);
        }
        if has_pending_for_ws {
            self.wake_workspace_sync();
        }
    }
}
