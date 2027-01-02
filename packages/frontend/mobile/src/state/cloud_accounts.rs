//! Account lifecycle synchronization, revocation, two-phase sign-out local copies,
//! EnableCloud switch commit handling, and stable workspace index tracking.

use affine_client::{
    AccountAccess, DEFAULT_CLOUD_SERVER_ID, Scope, SwitchCommit, WorkspaceSyncStatus,
    remote::RemoteError,
};
use affine_i18n::Key;
use affine_store::{AccountScope, LOCAL_USER_ID};

const LOCAL_PEER_DIR: &str = "local";

use super::{
    MobileAppState, MobileSheet, WorkspaceData, WorkspaceSummary,
    cloud::{PendingAuthMutation, workspace_account_scope},
};
use ui_i18n::Locale;

fn fallback_local_workspace(locale: Locale) -> WorkspaceData {
    WorkspaceData::empty(
        Scope::new(LOCAL_USER_ID, "", "ws-local-fallback"),
        WorkspaceSummary {
            id: "ws-local-fallback".into(),
            name: Key::MobileShellLocalWorkspacesHeading.t(locale).into(),
            doc_count: 0,
            is_cloud: false,
        },
        locale,
    )
}

/// A decoupled offline local copy of the cloud workspace `ws` under the local ID `local_id`.
fn local_copy_of(ws: &WorkspaceData, local_id: String, locale: Locale) -> WorkspaceData {
    let mut copy = ws.clone();
    copy.summary.id = local_id.clone();
    copy.summary.is_cloud = false;
    copy.summary.name = format!(
        "{} ({})",
        ws.summary.name,
        Key::MobileShellLocalCopySuffix.t(locale)
    );
    copy.scope = Scope::new(LOCAL_USER_ID, "", &local_id);
    copy.sync_status = WorkspaceSyncStatus::Offline;
    copy
}

type StableWorkspaceKey = (String, String, bool, String);

fn stable_workspace_key(ws: &WorkspaceData) -> StableWorkspaceKey {
    (
        ws.scope.account_id.clone(),
        ws.scope.server_endpoint.clone(),
        ws.summary.is_cloud,
        ws.summary.id.clone(),
    )
}

/// Pending unsynced update count of one workspace.
pub(crate) fn workspace_pending_updates(ws: &WorkspaceData) -> usize {
    ws.sync_status.pending_count()
}

impl MobileAppState {
    /// Total pending unsynced updates across every cloud workspace owned by `scope`,
    /// preserving counts captured before `AuthRequired`/`Offline` overwrote `sync_status`.
    pub fn pending_updates_for_scope(&self, scope: &AccountScope) -> usize {
        self.workspace_store
            .iter()
            .filter(|ws| workspace_account_scope(ws).as_ref() == Some(scope))
            .map(|ws| {
                let preserved = self
                    .cloud
                    .preserved_pending_updates
                    .get(&(scope.clone(), ws.summary.id.clone()))
                    .copied()
                    .unwrap_or(0);
                workspace_pending_updates(ws).max(preserved)
            })
            .fold(0_usize, usize::saturating_add)
    }

    /// Forward a remote auth/permission error into the account and workspace lifecycle state
    /// machine.
    ///
    /// - `SessionExpired`: marks `scope` as `ReauthRequired`.
    /// - `AccountDeleted`: seals the entire account (`workspace_id = None`).
    /// - `PermissionRevoked`: seals the target workspace when `workspace_id` is `Some(ws_id)`;
    ///   non-workspace-scoped calls pass `None` so a single-resource denial never seals the
    ///   whole account.
    pub(crate) fn forward_remote_auth_error(
        &mut self,
        scope: &AccountScope,
        expected_epoch: Option<u64>,
        workspace_id: Option<&str>,
        error: &RemoteError,
        now_ms: f64,
    ) -> bool {
        if !self.cloud.accounts.contains_key(scope)
            || self.cloud.session_epoch_for(scope) != expected_epoch
        {
            return false;
        }
        let handled = match error {
            RemoteError::SessionExpired => {
                self.mark_account_reauth_required(scope);
                true
            }
            RemoteError::AccountDeleted => {
                self.revoke_access(scope, None, now_ms);
                true
            }
            RemoteError::PermissionRevoked => {
                if let Some(ws_id) = workspace_id {
                    self.revoke_access(scope, Some(ws_id), now_ms);
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if handled {
            let _ = self.follow_discussion_context(now_ms);
        }
        handled
    }

    /// Atomically clear account-level seal/expiry state before applying a fresh native sign-in
    /// or re-sign-in for `scope`, keeping `shadow_sealed`, `cloud.auth`, and `cloud.accounts`
    /// single-source consistent even when `auth_in_flight` is true.
    pub(crate) fn restore_native_signed_in_access(&mut self, scope: &AccountScope) {
        self.cloud.shadow_sealed.remove(&(scope.clone(), None));
        self.cloud.reauth_required_scopes.remove(scope);
        self.cloud.native_signed_in_scopes.insert(scope.clone());
        self.cloud.pending_auth_mutations.retain(|mutation| {
            !matches!(
                mutation,
                PendingAuthMutation::SessionExpired(s) if s == scope
            ) && !matches!(
                mutation,
                PendingAuthMutation::PermissionRevoked {
                    scope: s,
                    workspace_id: None,
                } if s == scope
            )
        });
        if self.cloud.auth_in_flight {
            self.cloud
                .pending_auth_mutations
                .push(PendingAuthMutation::RestoreAccess(scope.clone()));
        } else {
            let _ = self.cloud.auth.restore_access(scope, None);
        }
    }

    pub fn mark_account_reauth_required(&mut self, scope: &AccountScope) {
        if self.cloud.auth_in_flight {
            self.cloud
                .pending_auth_mutations
                .push(PendingAuthMutation::SessionExpired(scope.clone()));
        } else {
            let _ = self.cloud.auth.on_session_expired(scope);
        }
        if let Some(info) = self.cloud.accounts.get_mut(scope)
            && info.access != AccountAccess::Sealed
        {
            info.access = AccountAccess::ReauthRequired;
            self.cloud.reauth_required_scopes.insert(scope.clone());
        }
        for ws in &mut self.workspace_store {
            if workspace_account_scope(ws).as_ref() == Some(scope) && ws.summary.is_cloud {
                let pending = ws.sync_status.pending_count();
                if pending > 0 {
                    self.cloud
                        .preserved_pending_updates
                        .entry((scope.clone(), ws.summary.id.clone()))
                        .and_modify(|v| *v = (*v).max(pending))
                        .or_insert(pending);
                }
                ws.sync_status = WorkspaceSyncStatus::AuthRequired;
            }
        }
        self.sync_account_settings();
    }

    pub fn mark_vault_locked(&mut self, scope: &AccountScope) {
        if let Some(info) = self.cloud.accounts.get_mut(scope)
            && info.access != AccountAccess::Sealed
        {
            if info.access == AccountAccess::ReauthRequired {
                self.cloud.reauth_required_scopes.insert(scope.clone());
            }
            info.access = AccountAccess::VaultLocked;
        }
        for ws in &mut self.workspace_store {
            if workspace_account_scope(ws).as_ref() == Some(scope) && ws.summary.is_cloud {
                let pending = ws.sync_status.pending_count();
                if pending > 0 {
                    self.cloud
                        .preserved_pending_updates
                        .entry((scope.clone(), ws.summary.id.clone()))
                        .and_modify(|v| *v = (*v).max(pending))
                        .or_insert(pending);
                }
                ws.sync_status = WorkspaceSyncStatus::Offline;
            }
        }
        self.sync_account_settings();
    }

    /// Server revoked permission for `(scope, workspace_id)`: stop sync, close active page/exports,
    /// evacuate to an unsealed local fallback workspace without shifting surviving indices,
    /// and seal data from cross-account views.
    pub fn revoke_access(&mut self, scope: &AccountScope, workspace_id: Option<&str>, now_ms: f64) {
        let prev_active_key = self
            .workspace_store
            .get(self.active_workspace_idx)
            .map(stable_workspace_key);
        if self.cloud.auth_in_flight {
            self.cloud
                .pending_auth_mutations
                .push(PendingAuthMutation::PermissionRevoked {
                    scope: scope.clone(),
                    workspace_id: workspace_id.map(str::to_string),
                });
        } else {
            let _effects = self.cloud.auth.on_permission_revoked(scope, workspace_id);
        }
        self.cloud
            .shadow_sealed
            .insert((scope.clone(), workspace_id.map(str::to_string)));
        // A revoked workspace never shows the summaries of its pages again.
        for ws in self.workspace_store.iter_mut().filter(|ws| {
            workspace_account_scope(ws).as_ref() == Some(scope)
                && workspace_id.is_none_or(|id| ws.scope.workspace_id == id)
        }) {
            ws.clear_previews();
        }
        self.home.discard_expansions(scope, workspace_id);
        if workspace_id.is_none()
            && let Some(info) = self.cloud.accounts.get_mut(scope)
        {
            info.access = AccountAccess::Sealed;
        }
        if workspace_id.is_none() {
            self.cloud.cancel_waiting_sign_out_for_scope(scope);
            if self
                .cloud
                .saved_local_copy_cache
                .as_ref()
                .is_some_and(|(s, _, _)| s == scope)
            {
                self.cloud.saved_local_copy_cache = None;
            }
            if self
                .cloud
                .pending_device_revoke
                .as_ref()
                .is_some_and(|p| p.scope == *scope)
            {
                self.cloud.pending_device_revoke = None;
            }
        }
        let active_revoked = workspace_account_scope(self.active_workspace()).as_ref()
            == Some(scope)
            && workspace_id.is_none_or(|id| id == self.active_workspace().summary.id);
        if active_revoked {
            let revoked_name = self.active_workspace().summary.name.clone();
            self.cloud.sealed_notice = Some(revoked_name);
        }
        // Drop sealed cloud workspaces from `workspace_store` so cross-account exposure is impossible.
        let discarded: Vec<(String, String)> = self
            .workspace_store
            .iter()
            .filter(|ws| {
                let same_scope = workspace_account_scope(ws).as_ref() == Some(scope);
                let same_ws = workspace_id.is_none_or(|id| id == ws.summary.id);
                same_scope && same_ws
            })
            .map(|ws| self.workspace_discard_target(ws))
            .collect();
        self.cloud
            .pending_onboarding_workspaces
            .retain(|(s, id), _| !(s == scope && workspace_id.is_none_or(|target| target == id)));
        self.cloud
            .preserved_pending_updates
            .retain(|(s, id), _| !(s == scope && workspace_id.is_none_or(|target| target == id)));
        self.workspace_store.retain(|ws| {
            let same_scope = workspace_account_scope(ws).as_ref() == Some(scope);
            let same_ws = workspace_id.is_none_or(|id| id == ws.summary.id);
            !(same_scope && same_ws)
        });
        for (peer_dir, space_id) in discarded {
            self.block_search.discard_workspace(&peer_dir, &space_id);
        }
        if active_revoked {
            self.switch_away_from_sealed_workspace(now_ms);
        } else if let Some(key) = prev_active_key
            && let Some(idx) = self
                .workspace_store
                .iter()
                .position(|ws| stable_workspace_key(ws) == key)
        {
            self.active_workspace_idx = idx;
        } else {
            self.switch_away_from_sealed_workspace(now_ms);
        }
        if workspace_id.is_none() && self.cloud.active_account.as_ref() == Some(scope) {
            self.cloud.active_account = self
                .cloud
                .accounts
                .values()
                .find(|a| a.access != AccountAccess::Sealed)
                .map(|a| a.scope.clone());
        }
        self.sync_account_settings();
    }

    pub fn apply_enable_cloud_commit(&mut self, commit: SwitchCommit) {
        let mut migrated = false;
        if let Some(ws) = self
            .workspace_store
            .iter_mut()
            .find(|w| w.summary.id == commit.local_workspace_id)
        {
            ws.summary.id = commit.remote_workspace_id.clone();
            ws.summary.is_cloud = true;
            ws.scope = Scope::new(
                &commit.scope.user_id,
                commit.scope.origin.as_str(),
                &commit.remote_workspace_id,
            );
            ws.sync_status = WorkspaceSyncStatus::Synced;
            migrated = true;
        }
        if migrated {
            self.block_search
                .discard_workspace(LOCAL_PEER_DIR, &commit.local_workspace_id);
        }
        self.cloud.clear_enable_cloud_state();
    }

    /// Commit `SwitchCommit`, closing `EnableCloud` and switching only if the source workspace is still active.
    pub(crate) fn apply_enable_cloud_commit_and_select(
        &mut self,
        commit: SwitchCommit,
        now_ms: f64,
    ) {
        let still_on_source = {
            let active = &self.active_workspace().summary;
            !active.is_cloud && active.id == commit.local_workspace_id
        };
        let target_id = commit.remote_workspace_id.clone();
        self.apply_enable_cloud_commit(commit);
        if still_on_source {
            if let Some(idx) = self
                .workspace_store
                .iter()
                .position(|w| w.summary.id == target_id && w.summary.is_cloud)
            {
                self.select_workspace(idx, now_ms);
            } else if self.active_sheet == MobileSheet::EnableCloud {
                self.close_sheet(now_ms);
            }
        } else if self.active_sheet == MobileSheet::EnableCloud {
            self.close_sheet(now_ms);
        }
    }

    pub(crate) fn update_preserved_pending_for_status(
        &mut self,
        scope: &AccountScope,
        ws_id: &str,
        prev_pending: usize,
        next_status: &WorkspaceSyncStatus,
    ) {
        if matches!(next_status, WorkspaceSyncStatus::Synced) || next_status.pending_count() > 0 {
            self.cloud
                .preserved_pending_updates
                .remove(&(scope.clone(), ws_id.to_owned()));
        } else if prev_pending > 0 {
            self.cloud
                .preserved_pending_updates
                .entry((scope.clone(), ws_id.to_owned()))
                .and_modify(|v| *v = (*v).max(prev_pending))
                .or_insert(prev_pending);
        }
    }

    pub(crate) fn apply_bridge_sync_status(&mut self, status: WorkspaceSyncStatus, now_ms: f64) {
        let Some(scope) = workspace_account_scope(self.active_workspace()) else {
            return;
        };
        let ws_id = self.active_workspace().summary.id.clone();
        let prev_pending = self.active_workspace().sync_status.pending_count();
        self.update_preserved_pending_for_status(&scope, &ws_id, prev_pending, &status);
        match status {
            WorkspaceSyncStatus::AuthRequired => self.mark_account_reauth_required(&scope),
            WorkspaceSyncStatus::PermissionRevoked => {
                self.revoke_access(&scope, Some(&ws_id), now_ms);
            }
            WorkspaceSyncStatus::Synced => {
                if let Some(info) = self.cloud.accounts.get_mut(&scope)
                    && info.access == AccountAccess::ReauthRequired
                {
                    info.access = AccountAccess::Active;
                    self.cloud.reauth_required_scopes.remove(&scope);
                }
            }
            _ => {}
        }
    }

    /// Build decoupled offline local copies of every cloud workspace owned by `scope` without mutating store.
    pub fn build_local_copies_for_scope(&self, scope: &AccountScope) -> Vec<WorkspaceData> {
        let sources: Vec<_> = self
            .workspace_store
            .iter()
            .filter(|ws| workspace_account_scope(ws).as_ref() == Some(scope))
            .collect();
        self.local_copies_of(&sources)
    }

    /// Local copies of `sources`, each under a local ID that no workspace and no other copy
    /// uses: `<id>-local`, then `<id>-local-2`, `<id>-local-3`, and so on. Two accounts can
    /// share a workspace ID, so their copies stay apart.
    fn local_copies_of(&self, sources: &[&WorkspaceData]) -> Vec<WorkspaceData> {
        let locale = self.locale();
        let mut taken: Vec<String> = Vec::new();
        sources
            .iter()
            .map(|ws| {
                let base = format!("{}-local", ws.summary.id);
                let free = |id: &String| {
                    !taken.contains(id) && !self.workspace_store.iter().any(|w| w.summary.id == *id)
                };
                let mut local_id = base.clone();
                let mut n = 1;
                while !free(&local_id) {
                    n += 1;
                    local_id = format!("{base}-{n}");
                }
                taken.push(local_id.clone());
                local_copy_of(ws, local_id, locale)
            })
            .collect()
    }

    /// A decoupled offline local copy of the cloud workspace `workspace_id` of `scope`.
    pub(crate) fn build_local_copy_of_workspace(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
    ) -> Vec<WorkspaceData> {
        let sources: Vec<_> = self
            .scoped_workspace(scope, workspace_id)
            .into_iter()
            .collect();
        self.local_copies_of(&sources)
    }

    /// The cloud workspace `workspace_id` of the account `scope`. Two accounts can share a
    /// workspace ID, so the account selects the entry.
    pub(crate) fn scoped_workspace(
        &self,
        scope: &AccountScope,
        workspace_id: &str,
    ) -> Option<&WorkspaceData> {
        self.workspace_store.iter().find(|ws| {
            ws.summary.id == workspace_id && workspace_account_scope(ws).as_ref() == Some(scope)
        })
    }

    pub(crate) fn insert_local_copies(&mut self, copies: Vec<WorkspaceData>) {
        for copy in copies {
            if !self.workspace_store.iter().any(|existing| {
                existing.summary.id == copy.summary.id && !existing.summary.is_cloud
            }) {
                self.workspace_store.push(copy);
            }
        }
    }

    pub(crate) fn remove_account_and_cloud_workspaces(
        &mut self,
        scope: &AccountScope,
        save_local_copy: bool,
        now_ms: f64,
    ) {
        let copies = if save_local_copy {
            self.build_local_copies_for_scope(scope)
        } else {
            Vec::new()
        };
        self.remove_workspaces(
            &|ws| workspace_account_scope(ws).as_ref() == Some(scope),
            copies,
            now_ms,
        );
        self.cloud.accounts.remove(scope);
        self.cloud.native_signed_in_scopes.remove(scope);
        self.cloud.reauth_required_scopes.remove(scope);
        self.cloud
            .preserved_pending_updates
            .retain(|(s, _), _| s != scope);
        self.cloud.active_sessions.remove(scope);
        self.cloud.account_session_epochs.remove(scope);
        self.cloud.pending_revoke_all_cleanup.remove(scope);
        self.cloud.cancel_waiting_sign_out_for_scope(scope);
        if self
            .cloud
            .saved_local_copy_cache
            .as_ref()
            .is_some_and(|(s, _, _)| s == scope)
        {
            self.cloud.saved_local_copy_cache = None;
        }
        self.cloud.sign_out_error = None;
        if self
            .cloud
            .pending_device_revoke
            .as_ref()
            .is_some_and(|p| p.scope == *scope)
        {
            self.cloud.pending_device_revoke = None;
        }
        if self.cloud.active_account.as_ref() == Some(scope) {
            self.cloud.active_account = self
                .cloud
                .accounts
                .values()
                .find(|a| a.access != AccountAccess::Sealed)
                .map(|a| a.scope.clone());
        }
        self.sync_account_settings();
    }

    /// Drop the cloud workspace `workspace_id` that the account `scope` left, keep `copies` as local
    /// workspaces, and close its sheets.
    pub(crate) fn leave_cloud_workspace(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
        copies: Vec<WorkspaceData>,
        now_ms: f64,
    ) {
        self.remove_workspaces(
            &|ws| {
                ws.summary.id == workspace_id && workspace_account_scope(ws).as_ref() == Some(scope)
            },
            copies,
            now_ms,
        );
        // Another sheet, or a sheet of another workspace, opened since the leave started.
        let panel_matches = self
            .collab
            .members
            .as_ref()
            .is_some_and(|p| &p.scope == scope && p.workspace_id == workspace_id);
        if panel_matches {
            self.collab.members = None;
            if self.active_sheet == MobileSheet::Members {
                self.close_sheet(now_ms);
            }
        }
    }

    /// Add the cloud workspace `workspace_id` that `scope` joined, while `scope` is still a
    /// signed-in account. A late answer never adds a workspace to another account.
    pub(crate) fn add_joined_workspace(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
        name: Option<String>,
    ) {
        if !self.cloud.accounts.contains_key(scope)
            || self.cloud.effective_access(scope) != AccountAccess::Active
            || self.scoped_workspace(scope, workspace_id).is_some()
        {
            return;
        }
        let locale = self.locale();
        self.workspace_store.push(WorkspaceData::empty(
            Scope::new(&scope.user_id, scope.origin.as_str(), workspace_id),
            WorkspaceSummary {
                id: workspace_id.to_owned(),
                name: name.unwrap_or_else(|| workspace_id.to_owned()),
                doc_count: 0,
                is_cloud: true,
            },
            locale,
        ));
    }

    fn workspace_discard_target(&self, ws: &WorkspaceData) -> (String, String) {
        let peer_dir = workspace_account_scope(ws)
            .map(|scope| {
                self.cloud
                    .accounts
                    .get(&scope)
                    .map(|info| info.server_id.clone())
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(|| DEFAULT_CLOUD_SERVER_ID.to_owned())
            })
            .unwrap_or_else(|| LOCAL_PEER_DIR.to_owned());
        (peer_dir, ws.scope.workspace_id.clone())
    }

    /// Remove the workspaces that `removed` selects and add `copies`. The active workspace
    /// keeps its index when it stays; otherwise the first unsealed local workspace opens.
    fn remove_workspaces(
        &mut self,
        removed: &dyn Fn(&WorkspaceData) -> bool,
        copies: Vec<WorkspaceData>,
        now_ms: f64,
    ) {
        let locale = self.locale();
        let prev_active_key = self
            .workspace_store
            .get(self.active_workspace_idx)
            .map(stable_workspace_key);
        let active_was_removed = removed(self.active_workspace());
        let discarded: Vec<(String, String)> = self
            .workspace_store
            .iter()
            .filter(|ws| removed(ws))
            .map(|ws| self.workspace_discard_target(ws))
            .collect();
        for ws in self.workspace_store.iter().filter(|ws| removed(ws)) {
            if let Some(scope) = workspace_account_scope(ws) {
                self.cloud
                    .pending_onboarding_workspaces
                    .remove(&(scope.clone(), ws.scope.workspace_id.clone()));
                self.cloud
                    .preserved_pending_updates
                    .remove(&(scope, ws.summary.id.clone()));
            }
        }
        self.insert_local_copies(copies);
        self.workspace_store.retain(|ws| !removed(ws));
        for (peer_dir, space_id) in discarded {
            self.block_search.discard_workspace(&peer_dir, &space_id);
        }
        if self.workspace_store.is_empty() {
            self.workspace_store.push(fallback_local_workspace(locale));
        }
        if !active_was_removed
            && let Some(key) = prev_active_key
            && let Some(idx) = self
                .workspace_store
                .iter()
                .position(|ws| stable_workspace_key(ws) == key)
        {
            self.active_workspace_idx = idx;
        } else {
            let target_idx = self
                .workspace_store
                .iter()
                .position(|ws| {
                    !ws.summary.is_cloud
                        && workspace_account_scope(ws)
                            .is_none_or(|s| !self.cloud.is_workspace_sealed(&s, &ws.summary.id))
                })
                .unwrap_or(0);
            self.apply_workspace_switch(target_idx, true, now_ms);
        }
    }

    fn switch_away_from_sealed_workspace(&mut self, now_ms: f64) {
        let locale = self.locale();
        let next_idx = self
            .workspace_store
            .iter()
            .position(|ws| {
                workspace_account_scope(ws)
                    .is_none_or(|scope| !self.cloud.is_workspace_sealed(&scope, &ws.summary.id))
                    && !ws.summary.is_cloud
            })
            .or_else(|| {
                self.workspace_store.iter().position(|ws| {
                    workspace_account_scope(ws)
                        .is_none_or(|scope| !self.cloud.is_workspace_sealed(&scope, &ws.summary.id))
                })
            });
        let idx = match next_idx {
            Some(idx) => idx,
            None => {
                self.workspace_store.push(fallback_local_workspace(locale));
                self.workspace_store.len() - 1
            }
        };
        self.apply_workspace_switch(idx, true, now_ms);
    }
}

#[cfg(test)]
mod tests {
    use affine_client::SwitchCommit;
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui_tokens::ThemeMode;

    use crate::{Locale, MobileSheet, WorkspaceData, WorkspaceSummary, seed_showcase_state};

    #[test]
    fn enable_cloud_commit_in_background_keeps_switched_workspace_active() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let source_id = state.active_workspace_id().to_string();
        let other = WorkspaceData::empty(
            affine_client::Scope::new("local", "", "ws-local-other"),
            WorkspaceSummary {
                id: "ws-local-other".into(),
                name: "Workspace B".into(),
                doc_count: 1,
                is_cloud: false,
            },
            Locale::En,
        );
        state.workspace_store.push(other);
        let other_idx = state.workspace_store.len() - 1;

        let scope = AccountScope {
            origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
            user_id: "alice".into(),
        };
        state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
        state.start_enable_cloud_for_workspace(&source_id, None, 10.0);
        assert_eq!(state.active_sheet, MobileSheet::EnableCloud);

        // User closes EnableCloud and switches to workspace B before background commit finishes.
        state.close_sheet(20.0);
        state.select_workspace(other_idx, 30.0);
        assert_eq!(state.active_workspace_id(), "ws-local-other");

        state.apply_enable_cloud_commit_and_select(
            SwitchCommit {
                scope,
                local_workspace_id: source_id,
                remote_workspace_id: "ws-migrated-cloud".into(),
            },
            40.0,
        );

        assert_eq!(state.active_workspace_id(), "ws-local-other");
        assert_eq!(state.active_sheet, MobileSheet::None);
        assert!(
            state
                .workspace_store
                .iter()
                .any(|w| w.summary.id == "ws-migrated-cloud" && w.summary.is_cloud)
        );
    }

    #[test]
    fn apply_bridge_sync_status_keeps_reauth_required_across_syncing_and_failed() {
        use affine_client::{AccountAccess, WorkspaceSyncStatus};

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
            user_id: "alice-1923".into(),
        };
        state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
        let cloud_ws = WorkspaceData::empty(
            affine_client::Scope::new(&scope.user_id, scope.origin.as_str(), "ws-cloud-1923"),
            WorkspaceSummary {
                id: "ws-cloud-1923".into(),
                name: "Cloud 1923".into(),
                doc_count: 0,
                is_cloud: true,
            },
            Locale::En,
        );
        state.workspace_store.push(cloud_ws);
        let idx = state.workspace_store.len() - 1;
        state.select_workspace(idx, 10.0);

        state.apply_bridge_sync_status(WorkspaceSyncStatus::AuthRequired, 20.0);
        assert_eq!(
            state.cloud.accounts.get(&scope).unwrap().access,
            AccountAccess::ReauthRequired
        );

        // Syncing and Failed must NOT overwrite ReauthRequired back to Active.
        state.apply_bridge_sync_status(WorkspaceSyncStatus::Syncing { pending_updates: 2 }, 30.0);
        assert_eq!(
            state.cloud.accounts.get(&scope).unwrap().access,
            AccountAccess::ReauthRequired
        );
        state.apply_bridge_sync_status(WorkspaceSyncStatus::Failed { pending_updates: 2 }, 40.0);
        assert_eq!(
            state.cloud.accounts.get(&scope).unwrap().access,
            AccountAccess::ReauthRequired
        );

        // Only an authenticated Synced transition restores Active.
        state.apply_bridge_sync_status(WorkspaceSyncStatus::Synced, 50.0);
        assert_eq!(
            state.cloud.accounts.get(&scope).unwrap().access,
            AccountAccess::Active
        );
    }

    #[test]
    fn forced_workspace_switch_resets_transient_state_on_remove_and_revoke() {
        for revoke in [false, true] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
            let scope = AccountScope {
                origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
                user_id: "alice-2540".into(),
            };
            state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
            let cloud_ws = WorkspaceData::empty(
                affine_client::Scope::new(&scope.user_id, scope.origin.as_str(), "ws-cloud-2540"),
                WorkspaceSummary {
                    id: "ws-cloud-2540".into(),
                    name: "Cloud 2540".into(),
                    doc_count: 0,
                    is_cloud: true,
                },
                Locale::En,
            );
            state.workspace_store.push(cloud_ws);
            let idx = state.workspace_store.len() - 1;
            state.select_workspace(idx, 10.0);

            let visit_before = state.workspace_visit;
            state.pending_delete_target = Some(("ws-cloud-2540".into(), "doc-1".into()));
            state.search_query = "stale query".into();
            state.search_selection = 2..5;
            state.search_reversed = true;
            state.search_preedit = Some(0..2);
            state.explorer_scroll_y = 120.0;
            state.explorer_scroll_by_seq.insert(1, 80.0);
            state.home_scroll_y = 90.0;
            state.search_scroll_y = 60.0;
            state.page_scroll_y = 45.0;
            state.selected_journal_date = "2025-01-01".into();
            state.page_overlay_active = true;
            state.open_sheet_from(MobileSheet::DocActions, None, 20.0);
            assert_eq!(state.active_sheet, MobileSheet::DocActions);

            if revoke {
                state.revoke_access(&scope, Some("ws-cloud-2540"), 30.0);
            } else {
                state.remove_account_and_cloud_workspaces(&scope, false, 30.0);
            }

            assert_eq!(
                state.workspace_visit,
                visit_before.wrapping_add(1),
                "revoke={revoke}: workspace_visit must increment"
            );
            assert!(state.pending_delete_target.is_none());
            assert!(state.search_query.is_empty());
            assert_eq!(state.search_selection, 0..0);
            assert!(!state.search_reversed);
            assert!(state.search_preedit.is_none());
            assert_eq!(state.explorer_scroll_y, 0.0);
            assert!(state.explorer_scroll_by_seq.is_empty());
            assert_eq!(state.home_scroll_y, 0.0);
            assert_eq!(state.search_scroll_y, 0.0);
            assert_eq!(state.page_scroll_y, 0.0);
            assert_eq!(state.selected_journal_date, state.today_date);
            assert!(!state.page_overlay_active);
            assert_eq!(state.active_sheet, MobileSheet::None);
        }
    }

    #[test]
    fn forward_remote_auth_error_routes_by_error_scope_and_epoch() {
        use affine_client::{AccountAccess, remote::RemoteError};

        let cases = [
            (
                "session expired marks reauth",
                RemoteError::SessionExpired,
                Some("ws-1"),
                true,
                AccountAccess::ReauthRequired,
                false,
            ),
            (
                "account deleted seals whole account",
                RemoteError::AccountDeleted,
                Some("ws-1"),
                true,
                AccountAccess::Sealed,
                true,
            ),
            (
                "workspace permission revoked seals only workspace",
                RemoteError::PermissionRevoked,
                Some("ws-1"),
                true,
                AccountAccess::Active,
                true,
            ),
            (
                "account-wide permission revoked does not seal account",
                RemoteError::PermissionRevoked,
                None,
                false,
                AccountAccess::Active,
                false,
            ),
            (
                "transient network leaves account active",
                RemoteError::TransientNetwork,
                Some("ws-1"),
                false,
                AccountAccess::Active,
                false,
            ),
        ];

        for (label, err, ws_id, expected_handled, expected_access, expected_ws_sealed) in cases {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
            let scope = AccountScope {
                origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
                user_id: "alice-fwd".into(),
            };
            state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
            let epoch = state.cloud.session_epoch_for(&scope);
            let stale_epoch = epoch.map(|e| e + 99);
            assert!(
                !state.forward_remote_auth_error(&scope, stale_epoch, ws_id, &err, 10.0),
                "{label}: stale epoch must be ignored"
            );
            assert_eq!(
                state.forward_remote_auth_error(&scope, epoch, ws_id, &err, 10.0),
                expected_handled,
                "{label}"
            );
            assert_eq!(
                state.cloud.effective_access(&scope),
                expected_access,
                "{label}"
            );
            assert_eq!(
                state.cloud.is_workspace_sealed(&scope, "ws-1"),
                expected_ws_sealed,
                "{label}"
            );
        }
    }

    #[test]
    fn restore_native_signed_in_access_survives_auth_in_flight_return_auth() {
        use affine_client::AccountAccess;

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(state.cloud.official_cloud_url()).unwrap(),
            user_id: "alice-inflight".into(),
        };
        state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
        state.revoke_access(&scope, None, 10.0);
        assert_eq!(state.cloud.effective_access(&scope), AccountAccess::Sealed);

        // Simulate another async auth operation holding `cloud.auth` across `.await`.
        let checked_out = state.cloud.checkout_auth();
        assert!(state.cloud.auth_in_flight);
        state.restore_native_signed_in_access(&scope);
        state.apply_signed_in_account(
            scope.clone(),
            "alice@example.com",
            "Cloud",
            None,
            20.0,
            true,
        );
        assert_eq!(state.cloud.effective_access(&scope), AccountAccess::Active);

        // Returning the checked-out `auth` must replay `RestoreAccess` and keep `Active`.
        state.cloud.return_auth(checked_out);
        assert!(!state.cloud.auth_in_flight);
        assert_eq!(state.cloud.effective_access(&scope), AccountAccess::Active);
        assert_eq!(state.cloud.accounts[&scope].access, AccountAccess::Active);
        assert_ne!(state.cloud.auth.access(&scope), AccountAccess::Sealed);

        // VaultLocked -> non-resignin account(active) must keep bumped session_epoch and reject
        // late AccountDeleted from the superseded epoch.
        let bumped_epoch = state.cloud.session_epoch_for(&scope).expect("bumped epoch");
        let stale_epoch = bumped_epoch.saturating_sub(1);
        state.mark_vault_locked(&scope);
        state.apply_signed_in_account(
            scope.clone(),
            "alice@example.com",
            "Cloud",
            None,
            30.0,
            false,
        );
        assert_eq!(state.cloud.session_epoch_for(&scope), Some(bumped_epoch));
        assert!(!state.forward_remote_auth_error(
            &scope,
            Some(stale_epoch),
            None,
            &affine_client::remote::RemoteError::AccountDeleted,
            40.0,
        ));
        assert_eq!(state.cloud.effective_access(&scope), AccountAccess::Active);
    }
}
