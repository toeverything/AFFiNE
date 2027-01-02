//! Single-source auth and lifecycle `RemoteError` forwarding for desktop cloud operations.

use affine_client::{
    ClientError,
    auth::{AccountAccess, AuthError},
    remote::RemoteError,
};
use affine_store::AccountScope;
use ui::Context;

use super::DesktopCloudState;
use crate::DesktopShellView;

/// Identity of a sign-in session captured when an async cloud operation starts.
/// Comparing both `generation` and `session_epoch` blocks stale responses even when
/// credential removal and a fresh sign-in reuse `generation == 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AuthErrorOrigin {
    pub generation: Option<u64>,
    pub session_epoch: Option<u64>,
}

/// Target scope when forwarding a `RemoteError` into [`DesktopShellView::cloud_remote_error`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemoteErrorScope {
    /// Only `SessionExpired` and `AccountDeleted` apply to the account; `PermissionRevoked` is
    /// handled locally (for example document-level comment/mention denials, invite links, or
    /// single-action settings/revoke refusals) and must never seal the account or workspace.
    SessionOnly,
    /// Workspace-level operation: `SessionExpired` and `AccountDeleted` apply to the whole
    /// account, while `PermissionRevoked` seals only the named workspace.
    Workspace(String),
}

pub(crate) fn remote_error_eligible(access: AccountAccess, error: &RemoteError) -> bool {
    match error {
        RemoteError::SessionExpired => access == AccountAccess::Active,
        RemoteError::AccountDeleted | RemoteError::PermissionRevoked => {
            matches!(
                access,
                AccountAccess::Active | AccountAccess::ReauthRequired
            )
        }
        _ => false,
    }
}

pub(crate) fn client_remote_error(error: &ClientError) -> Option<&RemoteError> {
    match error {
        ClientError::Remote(remote) | ClientError::Auth(AuthError::Remote(remote)) => Some(remote),
        _ => None,
    }
}

pub(crate) fn most_severe_auth_error<'a>(
    errors: impl IntoIterator<Item = &'a RemoteError>,
) -> Option<&'a RemoteError> {
    let rank = |error: &RemoteError| match error {
        RemoteError::AccountDeleted => 3,
        RemoteError::SessionExpired => 2,
        RemoteError::PermissionRevoked => 1,
        _ => 0,
    };
    errors
        .into_iter()
        .filter(|error| rank(error) > 0)
        .max_by_key(|error| rank(error))
}

impl DesktopCloudState {
    pub(crate) fn auth_origin(&self, scope: &AccountScope) -> AuthErrorOrigin {
        AuthErrorOrigin {
            generation: self.auth_generation(scope),
            session_epoch: self.session_epochs.get(scope).copied(),
        }
    }
}

impl DesktopShellView {
    fn apply_optimistic_remote_error(
        &mut self,
        scope: &AccountScope,
        workspace_id: Option<&str>,
        error: &RemoteError,
        cx: &mut Context<Self>,
    ) {
        // Evacuate and block export before waiting for host storage or transport.
        let access = match error {
            RemoteError::SessionExpired => Some(AccountAccess::ReauthRequired),
            RemoteError::PermissionRevoked | RemoteError::AccountDeleted => {
                Some(AccountAccess::Sealed)
            }
            _ => None,
        };
        if let Some(access) = access {
            if access == AccountAccess::ReauthRequired || workspace_id.is_none() {
                // Drop the waiting action now. The read can publish the old access again before
                // this error reaches the runtime.
                self.drop_deferred_account_action(scope);
                self.stop_enable_cloud(scope, access);
            }
            if access == AccountAccess::Sealed
                && let Some(id) = workspace_id
            {
                self.cloud
                    .workspace_access
                    .insert((scope.clone(), id.to_owned()), access);
            } else {
                self.cloud.access.insert(scope.clone(), access);
                if access == AccountAccess::Sealed {
                    self.clear_cloud_workspace_names_for_scope(scope, cx);
                }
            }
            // The server ended the account or the workspace: the record opens neither again.
            match (workspace_id, access) {
                (_, AccountAccess::ReauthRequired) => {}
                (Some(id), _) => self
                    .forget_cloud_workspace(|last| last.scope == *scope && last.workspace_id == id),
                _ => self.forget_cloud_workspace(|last| last.scope == *scope),
            }
            self.evacuate_cloud_workspace(cx);
            self.prune_cloud_workspaces();
            self.prune_cloud_workspace_names(cx);
            cx.notify();
        }
    }

    /// Apply a remote auth error if `origin` (when given) still matches the current sign-in and
    /// the account's current access state is eligible for `error`. Returns `true` if a cloud
    /// runtime task was dispatched.
    pub(crate) fn cloud_remote_error_from_origin(
        &mut self,
        scope: AccountScope,
        origin: Option<AuthErrorOrigin>,
        workspace_id: Option<String>,
        error: RemoteError,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(expected) = origin
            && self.cloud.auth_origin(&scope) != expected
        {
            return false;
        }
        if !remote_error_eligible(self.cloud.access(&scope), &error) {
            return false;
        }
        if error == RemoteError::SessionExpired && self.check_web_session_for_401(cx) {
            return false;
        }
        let captured_origin = origin.or_else(|| Some(self.cloud.auth_origin(&scope)));
        let workspace_id = (error != RemoteError::AccountDeleted)
            .then_some(workspace_id)
            .flatten();
        self.apply_optimistic_remote_error(&scope, workspace_id.as_deref(), &error, cx);
        if self.cloud.busy {
            let receipt = (scope, captured_origin, workspace_id, error);
            self.cloud.pending_errors.push_back(receipt);
            return false;
        }
        let now_ms = self.cloud_now_ms();
        self.run_cloud(
            async move |cloud| {
                Ok(cloud
                    .on_remote_error(&scope, workspace_id.as_deref(), error, now_ms)
                    .await?)
            },
            |_, (), _| {},
            cx,
        );
        true
    }

    /// Dispatch a previously accepted error from `pending_errors` once the runtime is idle.
    /// Does not re-run `remote_error_eligible` against the optimistic UI access already written
    /// when the error was enqueued.
    pub(crate) fn dispatch_pending_remote_error(
        &mut self,
        scope: AccountScope,
        origin: Option<AuthErrorOrigin>,
        workspace_id: Option<String>,
        error: RemoteError,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(expected) = origin
            && self.cloud.auth_origin(&scope) != expected
        {
            return false;
        }
        if self.cloud.access(&scope) == AccountAccess::SignedOut {
            return false;
        }
        if error == RemoteError::SessionExpired && self.check_web_session_for_401(cx) {
            return false;
        }
        let workspace_id = (error != RemoteError::AccountDeleted)
            .then_some(workspace_id)
            .flatten();
        self.apply_optimistic_remote_error(&scope, workspace_id.as_deref(), &error, cx);
        let now_ms = self.cloud_now_ms();
        self.run_cloud(
            async move |cloud| {
                Ok(cloud
                    .on_remote_error(&scope, workspace_id.as_deref(), error, now_ms)
                    .await?)
            },
            |_, (), _| {},
            cx,
        );
        true
    }

    /// Forward an auth/lifecycle `RemoteError` into `cloud_remote_error_from_origin` if the
    /// account is still on `expected_origin`. Returns `true` when accepted.
    pub(crate) fn forward_cloud_remote_error(
        &mut self,
        scope: &AccountScope,
        expected_origin: AuthErrorOrigin,
        target: RemoteErrorScope,
        error: &RemoteError,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.cloud.auth_origin(scope) != expected_origin
            || !remote_error_eligible(self.cloud.access(scope), error)
        {
            return false;
        }
        let workspace_id = match (error, target) {
            (RemoteError::SessionExpired | RemoteError::AccountDeleted, _) => None,
            (RemoteError::PermissionRevoked, RemoteErrorScope::Workspace(ws)) => Some(ws),
            (RemoteError::PermissionRevoked, RemoteErrorScope::SessionOnly) => return false,
            _ => return false,
        };
        let _ = self.cloud_remote_error_from_origin(
            scope.clone(),
            Some(expected_origin),
            workspace_id,
            error.clone(),
            cx,
        );
        true
    }

    pub(crate) fn forward_client_error(
        &mut self,
        scope: &AccountScope,
        expected_origin: AuthErrorOrigin,
        target: RemoteErrorScope,
        error: &ClientError,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(remote) = client_remote_error(error) else {
            return false;
        };
        self.forward_cloud_remote_error(scope, expected_origin, target, remote, cx)
    }
}
