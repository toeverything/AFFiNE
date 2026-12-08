//! Active device session helpers and pending revocation confirmation state.

use affine_client::{AccountAccess, remote::SessionInfo};
use affine_store::AccountScope;

use super::CloudShellState;

/// Pending inline confirmation target for revoking a single device session in the `Account`
/// sheet, bound to the originating account `scope`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingDeviceRevoke {
    pub scope: AccountScope,
    pub session_id: String,
    pub device_name: String,
}

/// Returns whether `sess` represents the active signed-in session of the current device.
/// Prefers an exact `SessionInfo::id` match with `current_session_id` and falls back to the
/// server's session-marker (`expires_at_ms.is_none()`) when no session ID was captured.
pub fn is_current_device_session(sess: &SessionInfo, current_session_id: Option<&str>) -> bool {
    current_session_id == Some(sess.id.as_str())
        || (current_session_id.is_none() && sess.expires_at_ms.is_none())
}

pub fn device_sign_out_btn_id(idx: usize) -> String {
    format!("mobile.sheet.account.device_sign_out.{idx}")
}

impl CloudShellState {
    /// Returns the active [`PendingDeviceRevoke`] only if its originating account matches
    /// `scope` and its `session_id` is still present in `active_sessions[&scope]`.
    pub fn pending_device_revoke_for(&self, scope: &AccountScope) -> Option<&PendingDeviceRevoke> {
        let pending = self.pending_device_revoke.as_ref()?;
        if pending.scope != *scope {
            return None;
        }
        let exists = self
            .active_sessions
            .get(scope)
            .is_some_and(|list| list.iter().any(|s| s.id == pending.session_id));
        exists.then_some(pending)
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
            .unwrap_or(fallback_name)
            .to_string();
        self.pending_device_revoke = Some(PendingDeviceRevoke {
            scope,
            session_id: sess.id,
            device_name,
        });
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
