//! Active device session helpers and pending revocation confirmation state.

use affine_client::{AccountAccess, AuthCoordinator, SignOutGuard, remote::SessionInfo};
use affine_store::AccountScope;

use super::{CloudShellState, MobileAppState, MobileSheet};

/// Mode of the active `ConfirmSignOut` sheet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PendingSignOutKind {
    #[default]
    SignOut,
    RevokeCurrentDevice,
    RevokeAllDevices,
}

/// Deferred revoke waiting for `pending_updates_for_scope(&scope)` to reach 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingWaitForSyncSignOut {
    pub scope: AccountScope,
    pub session_epoch: Option<u64>,
    pub kind: PendingSignOutKind,
}

/// Target of an inline confirmation banner in the `Account` sheet's `Devices` card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingDeviceRevokeTarget {
    Single {
        session_id: String,
        device_name: String,
        is_current: bool,
    },
    All,
}

/// Pending inline confirmation target for revoking a single device session or all devices in the
/// `Account` sheet, pinned to `(scope, session_epoch, target)` when opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingDeviceRevoke {
    pub scope: AccountScope,
    pub session_epoch: Option<u64>,
    pub target: PendingDeviceRevokeTarget,
}

impl PendingDeviceRevoke {
    pub fn single(
        scope: AccountScope,
        session_epoch: Option<u64>,
        session_id: String,
        device_name: String,
        is_current: bool,
    ) -> Self {
        Self {
            scope,
            session_epoch,
            target: PendingDeviceRevokeTarget::Single {
                session_id,
                device_name,
                is_current,
            },
        }
    }

    pub fn all(scope: AccountScope, session_epoch: Option<u64>) -> Self {
        Self {
            scope,
            session_epoch,
            target: PendingDeviceRevokeTarget::All,
        }
    }
}

/// Returns whether `sess` represents the active signed-in session of the current device.
/// Checks server-provided `SessionInfo::current`, then an exact `SessionInfo::id` match with
/// `current_session_id`, and falls back to the legacy session marker when no ID was captured.
pub fn is_current_device_session(sess: &SessionInfo, current_session_id: Option<&str>) -> bool {
    sess.current
        || current_session_id.is_some_and(|id| !id.is_empty() && id == sess.id.as_str())
        || (current_session_id.is_none()
            && sess.expires_at_ms.is_none()
            && sess.last_seen_at_ms.is_none())
}

pub fn device_sign_out_btn_id(idx: usize) -> String {
    format!("mobile.sheet.account.device_sign_out.{idx}")
}

impl CloudShellState {
    /// Returns the active [`PendingDeviceRevoke`] only if its originating account and epoch match
    /// `scope` and its target is still valid in `active_sessions[&scope]`.
    pub fn pending_device_revoke_for(&self, scope: &AccountScope) -> Option<&PendingDeviceRevoke> {
        let pending = self.pending_device_revoke.as_ref()?;
        if pending.scope != *scope || pending.session_epoch != self.session_epoch_for(scope) {
            return None;
        }
        let valid = match &pending.target {
            PendingDeviceRevokeTarget::Single { session_id, .. } => self
                .active_sessions
                .get(scope)
                .is_some_and(|list| list.iter().any(|s| s.id == *session_id)),
            PendingDeviceRevokeTarget::All => self
                .active_sessions
                .get(scope)
                .is_some_and(|list| list.len() > 1),
        };
        valid.then_some(pending)
    }

    /// Requests inline confirmation to revoke or sign out the device row at `idx`.
    /// Both remote devices and the current device go through the same inline confirmation step.
    pub fn trigger_device_sign_out_row(&mut self, idx: usize, fallback_name: &str) -> bool {
        if self.cloud_request_in_flight {
            return false;
        }
        let Some(scope) = self.active_account.clone() else {
            return false;
        };
        let Some(sess) = self
            .active_sessions
            .get(&scope)
            .and_then(|list| list.get(idx))
            .cloned()
        else {
            return false;
        };
        let is_current = is_current_device_session(&sess, self.auth.session_id(&scope));
        if !(is_current || self.device_revoke_supported) {
            return false;
        }
        let device_name = sess
            .device_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                sess.platform
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(fallback_name)
            .to_string();
        let session_epoch = self.session_epoch_for(&scope);
        self.pending_device_revoke = Some(PendingDeviceRevoke::single(
            scope,
            session_epoch,
            sess.id,
            device_name,
            is_current,
        ));
        true
    }

    /// Requests inline confirmation to sign out all devices when more than one session is active.
    pub fn trigger_revoke_all_devices(&mut self) -> bool {
        if self.cloud_request_in_flight || !self.device_revoke_all_supported {
            return false;
        }
        let Some(scope) = self.active_account.clone() else {
            return false;
        };
        let has_multiple = self
            .active_sessions
            .get(&scope)
            .is_some_and(|list| list.len() > 1);
        if !has_multiple {
            return false;
        }
        let session_epoch = self.session_epoch_for(&scope);
        self.pending_device_revoke = Some(PendingDeviceRevoke::all(scope, session_epoch));
        true
    }

    /// Applies the async outcome of revoking `session_id` only if `req_gen` is still current
    /// and `scope` still holds an active account. Stale, signed-out, or sealed callbacks leave
    /// `active_sessions` and `sign_out_error` untouched.
    pub fn finish_device_revoke_result(
        &mut self,
        scope: &AccountScope,
        session_id: &str,
        req_gen: u64,
        revoked: bool,
        refreshed: Option<Vec<SessionInfo>>,
        err_msg: Option<String>,
    ) -> bool {
        let is_current = self.finish_cloud_request(req_gen);
        let account_active = self.accounts.contains_key(scope)
            && self.effective_access(scope) == AccountAccess::Active;
        if !is_current || !account_active {
            return false;
        }
        if !revoked {
            self.sign_out_error =
                Some(err_msg.unwrap_or_else(|| "Failed to sign out device.".to_string()));
            return true;
        }
        if let Some(mut list) = refreshed {
            list.retain(|s| s.id != session_id);
            self.active_sessions.insert(scope.clone(), list);
        } else if let Some(list) = self.active_sessions.get_mut(scope) {
            list.retain(|s| s.id != session_id);
        }
        self.sign_out_error = None;
        true
    }
}

impl MobileAppState {
    /// Initiate revoke-all for `scope` when unsynced changes require confirmation or no cloud host
    /// is connected. Without a connected host and with 0 pending changes, fails closed rather than
    /// falsely claiming other devices were signed out.
    pub fn request_revoke_all_sessions(
        &mut self,
        scope: &AccountScope,
        session_epoch: Option<u64>,
        pending_count: usize,
        now_ms: f64,
    ) {
        self.request_guarded_revoke_sessions(
            scope,
            session_epoch,
            PendingSignOutKind::RevokeAllDevices,
            pending_count,
            now_ms,
        );
    }

    pub fn request_guarded_revoke_sessions(
        &mut self,
        scope: &AccountScope,
        session_epoch: Option<u64>,
        kind: PendingSignOutKind,
        pending_count: usize,
        now_ms: f64,
    ) {
        self.cloud.pending_device_revoke = None;
        self.cloud.sign_out_error = None;
        match AuthCoordinator::sign_out_guard(pending_count) {
            SignOutGuard::Clear => {
                let locale = self.locale();
                self.cloud.sign_out_error = Some(
                    affine_i18n::Key::CloudSignInServerError
                        .t(locale)
                        .to_owned(),
                );
            }
            guard @ SignOutGuard::UnsyncedChanges { .. } => {
                self.cloud.pending_sign_out_scope = Some(scope.clone());
                self.cloud.pending_sign_out_guard = Some(guard);
                self.cloud.pending_sign_out_kind = kind;
                self.cloud.pending_sign_out_epoch = session_epoch;
                let trigger = match kind {
                    PendingSignOutKind::RevokeAllDevices => {
                        Some("mobile.sheet.account.devices_sign_out_all")
                    }
                    PendingSignOutKind::RevokeCurrentDevice | PendingSignOutKind::SignOut => {
                        Some("mobile.sheet.account.sign_out_btn")
                    }
                };
                self.open_sheet_from(MobileSheet::ConfirmSignOut, trigger, now_ms);
            }
        }
    }
}
