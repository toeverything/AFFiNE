//! Check the browser cookie session of Web Desktop against the session endpoint.
//!
//! The start, the return of the network, the return of the page after an hour, a `401` of a
//! replica or another account request, and a refused catalog or profile read all ask for a
//! check. A request that comes while an account operation runs waits for it, and an answer of
//! that operation that found a live session serves it. Only an answer of the session endpoint
//! without the user, or for another user, expires the session, and a check that heals it
//! resumes sync. A refusal within a minute of an answer waits for the end of that minute and
//! then sends one check for all the refusals of the minute.

use affine_client::{
    auth::{AccountAccess, AuthEffect, AuthError},
    host::PlatformKind,
    remote::{RefreshAttempt, RefreshCredential, RemoteError},
};
use std::time::Duration;

use ui::Context;

use affine_store::{AccountScope, CanonicalOrigin};

use super::{account_ops::services_mut, controller::DesktopCloud};
use crate::DesktopShellView;

/// A refusal within this time after an answer of the session endpoint waits for its end.
const WEB_SESSION_RECHECK_MS: i64 = 60_000;

/// What asked for a check of the cookie session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WebSessionSource {
    /// The start of the page.
    Startup,
    /// The return of the network or of an idle page, or a check that waited for an account
    /// operation.
    Online,
    /// A `401` of a replica or another account request.
    Deferred401,
    /// The server refused a catalog or profile read.
    RefusedCatalog,
    /// The read again of a catalog that the server refused a minute before.
    CatalogRetry,
}

impl DesktopCloud {
    /// Check the cookie session of the page and apply the answer. Without a cookie, a probe
    /// without a user first lets the server set it from the HttpOnly session cookie, so the
    /// account of the session is checked even when it is not the first known account. The
    /// account that the cookie names is checked, or else `target`, or else the first known
    /// account. Another account of the origin expires at once: the cookie of the browser no
    /// longer belongs to it. Returns `false` when the server could not be reached: a catalog
    /// read would then risk a 401 that ends a live session without the session endpoint.
    pub(super) async fn revalidate_web_session(
        &mut self,
        now_ms: i64,
        target: Option<&AccountScope>,
        source: WebSessionSource,
    ) -> bool {
        if self.registry.platform() != PlatformKind::Web {
            return true;
        }
        let mut cookie = self.host.web_cookie_scope();
        let known = self.coordinator.visible_accounts();
        if cookie.is_none() && target.is_none() {
            if !self.discover_web_session().await {
                return self.unanswered_web_session(source, !known.is_empty());
            }
            cookie = self.host.web_cookie_scope();
        }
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
            .or_else(|| target.cloned())
            .or_else(|| known.iter().find(active).cloned())
            .or_else(|| known.first().cloned())
        else {
            return true;
        };
        let Ok(services) = services_mut(&mut self.services) else {
            return true;
        };
        let before = self.coordinator.access(&scope);
        let check = match self
            .coordinator
            .revalidate_cookie_session(self.vault.as_mut(), services, &scope)
            .await
        {
            Ok(check) => check,
            // No answer: the account and its local data stay as they are.
            Err(AuthError::Remote(error)) => {
                diagnose(
                    source,
                    false,
                    false,
                    before,
                    self.coordinator.access(&scope),
                );
                if matches!(
                    error,
                    RemoteError::TransientNetwork
                        | RemoteError::RateLimited { .. }
                        | RemoteError::Protocol(_)
                ) {
                    return self.unanswered_web_session(source, known.contains(&scope));
                }
                return true;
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
        let after = self.coordinator.access(&scope);
        let same_user = check.answered && after == AccountAccess::Active;
        diagnose(source, check.answered, same_user, before, after);
        true
    }

    /// A check that the server did not answer. A start without an answer for a known account
    /// checks again a minute later, so a server error at the start never leaves the account
    /// without sync until the network comes back. A page without a known account has no sync
    /// to wait for. Returns `false`.
    fn unanswered_web_session(&mut self, source: WebSessionSource, known: bool) -> bool {
        if known && source == WebSessionSource::Startup {
            self.web_session_retry = Some(source);
        }
        false
    }

    /// Ask the session endpoint of the page without a user: a live HttpOnly session cookie
    /// makes the server set `affine_user_id` again, and the check of that account then follows
    /// the rules of a stored record and of the sign-out mark. The probe names no user, so its
    /// answer signs nobody in. Returns `false` when the server could not be reached.
    async fn discover_web_session(&mut self) -> bool {
        let Some(origin) = (self.registry.list().iter())
            .find(|server| server.built_in)
            .and_then(|server| CanonicalOrigin::parse(&server.base_url).ok())
        else {
            return true;
        };
        let Ok(services) = services_mut(&mut self.services) else {
            return true;
        };
        let probe = AccountScope {
            origin,
            user_id: String::new(),
        };
        let attempt = RefreshAttempt {
            refresh_attempt_id: String::new(),
            credential: RefreshCredential::Cookie,
        };
        let answer = services.refresh(&probe, attempt).await;
        let answered = !matches!(
            answer,
            Err(RemoteError::TransientNetwork
                | RemoteError::RateLimited { .. }
                | RemoteError::Protocol(_))
        );
        trace(format_args!("discover answered={answered}"));
        answered
    }

    /// Ask the session endpoint about a refused catalog or profile read of `scope`, in place of
    /// an expiry. A session that stays live reads the catalog again after the next check.
    pub(super) async fn recheck_refused_web_session(&mut self, scope: &AccountScope, now_ms: i64) {
        self.revalidate_web_session(now_ms, Some(scope), WebSessionSource::RefusedCatalog)
            .await;
        if self.coordinator.access(scope) == AccountAccess::Active {
            self.web_session_retry = Some(WebSessionSource::CatalogRetry);
        }
    }

    /// Leave out the start of sync for an account that the browser cookie no longer names, and
    /// expire its stored record. Without a cookie no account starts to sync: the session check
    /// of the start resumes the account that the server names. Only Web Desktop has a cookie.
    pub(super) async fn web_restore_effects(
        &mut self,
        effects: Vec<AuthEffect>,
    ) -> Vec<AuthEffect> {
        if self.registry.platform() != PlatformKind::Web {
            return effects;
        }
        let cookie = self.host.web_cookie_scope();
        let mut kept = Vec::with_capacity(effects.len());
        for effect in effects {
            match (&effect, &cookie) {
                (AuthEffect::ResumeSync { .. }, None) => {}
                (AuthEffect::ResumeSync { scope, .. }, Some(cookie))
                    if another_account(scope, cookie) =>
                {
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
    /// Returns `false` when the accounts do not use cookies. Within a minute of an answer, and
    /// while no account operation runs, the check waits for the end of that minute, and the
    /// refusals that come in the meantime share it.
    pub(super) fn check_web_session_for_401(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.cloud.cookie_sessions {
            return false;
        }
        if self.cloud.busy {
            self.reload_web_cloud(WebSessionSource::Deferred401, cx);
        } else {
            self.defer_web_session_check(WebSessionSource::Deferred401, cx);
        }
        true
    }

    /// Check the session at once, or at the end of the minute after the last check or answer, so
    /// a session endpoint that fails and replicas that the server refuses never make a storm of
    /// checks. Only one check waits at a time.
    fn defer_web_session_check(&mut self, source: WebSessionSource, cx: &mut Context<Self>) {
        let now = self.cloud_now_ms();
        let wait = (self.cloud.web_session_checked_ms)
            .map_or(0, |at| WEB_SESSION_RECHECK_MS - now.saturating_sub(at));
        if wait <= 0 {
            self.cloud.web_session_recheck = None;
            self.cloud.web_session_checked_ms = Some(now);
            self.reload_web_cloud(source, cx);
            return;
        }
        if self.cloud.web_session_recheck.is_some() {
            return;
        }
        trace(format_args!("deferred source={source:?} wait_ms={wait}"));
        let clock = self.cloud_clock.0.clone();
        self.cloud.web_session_recheck = Some(cx.spawn(async move |shell, cx| {
            clock.timer(Duration::from_millis(wait as u64)).await;
            let _ = shell.update(cx, |this, cx| {
                this.cloud.web_session_recheck = None;
                this.cloud.web_session_checked_ms = Some(this.cloud_now_ms());
                this.reload_web_cloud(source, cx);
            });
        }));
    }

    /// An answer of the session endpoint serves every check that waited for its operation when
    /// it found a live session of the account that the browser cookie still names. Another answer
    /// keeps them. A check that came while the request was out can follow a sign-in of another
    /// tab, or a switch of the cookie to another account. The request did not see that change, so
    /// the next tick sends one more request, for the account of the cookie. No check waits for
    /// that request when it starts, so the checks never loop. A catalog read that the server
    /// refused while the session stayed live, and a start that got no answer, check again a
    /// minute later.
    pub(super) fn take_web_session_answer(
        &mut self,
        cloud: &mut DesktopCloud,
        cx: &mut Context<Self>,
    ) {
        let retry = cloud.web_session_retry.take();
        let now = self.cloud_now_ms();
        if let Some(checked) = cloud.web_session_answered.take() {
            self.cloud.web_session_checked_ms = Some(now);
            let live = cloud.coordinator.access(&checked) == AccountAccess::Active;
            let named = cloud
                .host
                .web_cookie_scope()
                .is_none_or(|cookie| cookie == checked);
            if live && named {
                self.cloud.retry_web_catalog = false;
            }
        }
        if let Some(source) = retry {
            // A start without an answer counts as a check, so the next one waits a minute.
            self.cloud.web_session_checked_ms.get_or_insert(now);
            self.defer_web_session_check(source, cx);
        }
    }
}

/// Report a session check without account data: what asked for it, whether the server
/// answered, whether the answer named the same user, and the access before and after it.
fn diagnose(
    source: WebSessionSource,
    answered: bool,
    same_user: bool,
    from: AccountAccess,
    to: AccountAccess,
) {
    trace(format_args!(
        "check source={source:?} answered={answered} same_user={same_user} \
         access={from:?}->{to:?}"
    ));
}

/// Write a Web session diagnostic to the browser console. It never holds a cookie, a token,
/// an email, or a user ID.
fn trace(message: std::fmt::Arguments<'_>) {
    #[cfg(target_arch = "wasm32")]
    console_debug(&format!("affine:web-session {message}"));
    #[cfg(not(target_arch = "wasm32"))]
    let _ = message;
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = debug)]
    fn console_debug(message: &str);
}
