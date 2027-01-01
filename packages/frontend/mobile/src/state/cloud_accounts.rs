//! Account lifecycle synchronization, revocation, two-phase sign-out local copies,
//! EnableCloud switch commit handling, and stable workspace index tracking.

use affine_client::{
    AccountAccess, DEFAULT_CLOUD_SERVER_ID, DirectKind, Origin, Scope, SwitchCommit,
    WorkspaceSyncStatus,
};
use affine_i18n::Key;
use affine_store::{AccountScope, LOCAL_USER_ID};

const LOCAL_PEER_DIR: &str = "local";

use super::{
    MobileAppState, MobileRoute, MobileSheet, PageSession, WorkspaceData, WorkspaceSummary,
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
    /// Total pending unsynced updates across every cloud workspace owned by `scope`.
    pub fn pending_updates_for_scope(&self, scope: &AccountScope) -> usize {
        self.workspace_store
            .iter()
            .filter(|ws| workspace_account_scope(ws).as_ref() == Some(scope))
            .map(workspace_pending_updates)
            .fold(0_usize, usize::saturating_add)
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
        }
        for ws in &mut self.workspace_store {
            if workspace_account_scope(ws).as_ref() == Some(scope) && ws.summary.is_cloud {
                ws.sync_status = WorkspaceSyncStatus::AuthRequired;
            }
        }
        self.sync_account_settings();
    }

    pub fn mark_vault_locked(&mut self, scope: &AccountScope) {
        if let Some(info) = self.cloud.accounts.get_mut(scope)
            && info.access != AccountAccess::Sealed
        {
            info.access = AccountAccess::VaultLocked;
        }
        for ws in &mut self.workspace_store {
            if workspace_account_scope(ws).as_ref() == Some(scope) && ws.summary.is_cloud {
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
            self.page_overlay_active = false;
            self.pending_delete_target = None;
            self.close_sheet(now_ms);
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

    pub(crate) fn apply_bridge_sync_status(&mut self, status: WorkspaceSyncStatus, now_ms: f64) {
        let Some(scope) = workspace_account_scope(self.active_workspace()) else {
            return;
        };
        let ws_id = self.active_workspace().summary.id.clone();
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
                    .remove(&(scope, ws.scope.workspace_id.clone()));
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
            self.active_workspace_idx = target_idx;
            self.page_session = PageSession::default();
            self.cloud.clear_collaborators();
            self.active_workspace_mut().history = Default::default();
            let ws_scope = self.active_workspace().scope.clone();
            self.active_workspace_mut().history.push(
                ws_scope,
                affine_client::NavTarget::Home,
                Origin::Direct(DirectKind::Home),
                None,
            );
            self.route = MobileRoute::Home;
            self.tab_anim_start_ms = now_ms;
            self.sync_route_from_history();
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
        self.active_workspace_idx = idx;
        self.page_session = PageSession::default();
        self.cloud.clear_collaborators();
        self.active_workspace_mut().history = Default::default();
        let scope = self.active_workspace().scope.clone();
        self.active_workspace_mut().history.push(
            scope,
            affine_client::NavTarget::Home,
            Origin::Direct(DirectKind::Home),
            None,
        );
        self.route = MobileRoute::Home;
        self.tab_anim_start_ms = now_ms;
        self.sync_route_from_history();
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
}
