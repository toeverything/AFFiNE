//! Check the browser cookie session of Web Desktop against the session endpoint.
//!
//! The start, the return of the network, the return of the page after an hour, and a `401` of
//! a replica all ask for a check. A request that comes while an account operation runs waits
//! for it, and an answer of that operation that found a live session serves it. Only an answer
//! without the user expires the session, and a check that heals it resumes sync.

use affine_client::{
    auth::{AccountAccess, AuthEffect, AuthError},
    host::PlatformKind,
    remote::RemoteError,
};
use ui::Context;

use affine_store::AccountScope;

use super::{account_ops::services_mut, controller::DesktopCloud};
use crate::DesktopShellView;

/// A `401` within this time after an answer of the session endpoint sends no new check.
const WEB_SESSION_RECHECK_MS: i64 = 60_000;

impl DesktopCloud {
    /// Check the cookie session of the page and apply the answer. The account that the cookie
    /// names is checked, or else the first known account. Another account of the origin
    /// expires at once: the cookie of the browser no longer belongs to it. Returns `false` when
    /// the server could not be reached: a catalog read would then risk a 401 that ends a live
    /// session without the session endpoint.
    pub(super) async fn revalidate_web_session(&mut self, now_ms: i64) -> bool {
        if self.registry.platform() != PlatformKind::Web {
            return true;
        }
        let cookie = self.host.web_cookie_scope();
        let known = self.coordinator.visible_accounts();
        if let Some(cookie) = &cookie {
            for scope in known.iter().filter(|scope| another_account(scope, cookie)) {
                let expired = self
                    .coordinator
                    .expire_cookie_session(self.vault.as_mut(), scope)
                    .await;
                self.apply_session_effects(scope, expired, now_ms).await;
            }
        }
        let active = |scope: &&_| self.coordinator.access(scope) == AccountAccess::Active;
        let Some(scope) = cookie
            .or_else(|| known.iter().find(active).cloned())
            .or_else(|| known.first().cloned())
        else {
            return true;
        };
        let Ok(services) = services_mut(&mut self.services) else {
            return true;
        };
        let check = match self
            .coordinator
            .revalidate_cookie_session(self.vault.as_mut(), services, &scope)
            .await
        {
            Ok(check) => check,
            // No answer: the account and its local data stay as they are.
            Err(AuthError::Remote(error)) => {
                return !matches!(
                    error,
                    RemoteError::TransientNetwork
                        | RemoteError::RateLimited { .. }
                        | RemoteError::Protocol(_)
                );
            }
            Err(error) => {
                self.notice.get_or_insert_with(|| error.to_string());
                return true;
            }
        };
        let mut effects = check.effects;
        if check.answered {
            self.web_session_answered = Some(scope.clone());
        }
        // A replica that a 401 paused waits for this answer: a live session resumes it.
        if check.answered
            && self.coordinator.access(&scope) == AccountAccess::Active
            && !(effects.iter()).any(|effect| matches!(effect, AuthEffect::ResumeSync { .. }))
        {
            effects.push(AuthEffect::ResumeSync {
                scope: scope.clone(),
                access_token: None,
            });
        }
        self.apply_session_effects(&scope, Ok(effects), now_ms)
            .await;
        true
    }

    /// Leave out the start of sync for an account that the browser cookie no longer names, and
    /// expire its stored record. Only Web Desktop has a cookie.
    pub(super) async fn web_restore_effects(
        &mut self,
        effects: Vec<AuthEffect>,
    ) -> Vec<AuthEffect> {
        let Some(cookie) = self.host.web_cookie_scope() else {
            return effects;
        };
        let mut kept = Vec::with_capacity(effects.len());
        for effect in effects {
            match &effect {
                AuthEffect::ResumeSync { scope, .. } if another_account(scope, &cookie) => {
                    let expired = self
                        .coordinator
                        .expire_cookie_session(self.vault.as_mut(), scope)
                        .await;
                    if let Err(error) = expired {
                        self.notice.get_or_insert_with(|| error.to_string());
                    }
                }
                _ => kept.push(effect),
            }
        }
        kept
    }

    /// Stop the move of an account that the check ended and apply the effects of the check.
    async fn apply_session_effects(
        &mut self,
        scope: &AccountScope,
        effects: Result<Vec<AuthEffect>, AuthError>,
        now_ms: i64,
    ) {
        let effects = match effects {
            Ok(effects) => effects,
            Err(error) => {
                self.notice.get_or_insert_with(|| error.to_string());
                return;
            }
        };
        match self.coordinator.access(scope) {
            AccountAccess::SignedOut => {
                self.stop_migration(scope, true).await;
                self.accounts.remove(scope);
            }
            AccountAccess::ReauthRequired => self.stop_migration(scope, false).await,
            _ => {}
        }
        if let Err(error) = self.apply_effects(effects, now_ms).await {
            self.notice.get_or_insert_with(|| error.to_string());
        }
    }
}

/// `scope` is another account of the origin of the browser cookie.
fn another_account(scope: &AccountScope, cookie: &AccountScope) -> bool {
    scope.origin == cookie.origin && scope.user_id != cookie.user_id
}

impl DesktopShellView {
    /// Let a `401` of a cookie session ask the session endpoint instead of ending the session.
    /// Returns `false` when the endpoint answered within the last minute and the shell runs no
    /// account operation: the error then ends the session as it would without a check.
    pub(super) fn check_web_session_for_401(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.cloud.cookie_sessions {
            return false;
        }
        let now = self.cloud_now_ms();
        if !self.cloud.busy
            && (self.cloud.web_session_checked_ms)
                .is_some_and(|at| now.saturating_sub(at) < WEB_SESSION_RECHECK_MS)
        {
            return false;
        }
        self.web_cloud_online(cx);
        true
    }

    /// An answer of the session endpoint serves every check that waited for its operation when
    /// it found a live session of the account that the browser cookie still names. Another answer
    /// keeps them. A check that came while the request was out can follow a sign-in of another
    /// tab, or a switch of the cookie to another account. The request did not see that change, so
    /// the next tick sends one more request, for the account of the cookie. No check waits for
    /// that request when it starts, so the checks never loop.
    pub(super) fn take_web_session_answer(&mut self, cloud: &mut DesktopCloud) {
        let Some(checked) = cloud.web_session_answered.take() else {
            return;
        };
        self.cloud.web_session_checked_ms = Some(self.cloud_now_ms());
        let live = cloud.coordinator.access(&checked) == AccountAccess::Active;
        let named = cloud
            .host
            .web_cookie_scope()
            .is_none_or(|cookie| cookie == checked);
        if live && named {
            self.cloud.retry_web_catalog = false;
        }
    }
}
