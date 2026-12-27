//! Sign-in flow handlers for the iOS cloud runtime worker.

use affine_client::{
    auth::{AuthError, SignInFlow, SignInStep},
    remote::{CaptchaProof, SessionGrant},
};
use affine_store::CanonicalOrigin;
use serde_json::json;

use super::{AuthCallback, SignInAction, Worker, access_name, parse_auth_callback};

impl Worker {
    pub(super) async fn finish_sign_in(&mut self, grant: SessionGrant) -> Result<(), AuthError> {
        let scope = grant.scope.clone();
        let effects = self.auth.complete_sign_in(&mut self.vault, grant).await?;
        self.flow = None;
        self.flow_attempt = None;
        self.apply(effects);
        self.emit(json!({
            "type": "signedIn", "origin": scope.origin.as_str(), "userId": scope.user_id,
            "access": access_name(self.auth.access(&scope)), "attempt": self.attempt,
        }));
        self.emit_step_for(Some(scope.origin.as_str()));
        Ok(())
    }

    /// Keep the flow of `origin`, or start a new one.
    pub(super) fn ensure_flow(&mut self, origin: CanonicalOrigin) {
        if self
            .flow
            .as_ref()
            .is_none_or(|flow| *flow.origin() != origin)
        {
            self.flow = Some(SignInFlow::new(origin, false));
        }
    }

    pub(super) async fn start_oauth(
        &mut self,
        origin: CanonicalOrigin,
        provider: &str,
    ) -> Result<(), AuthError> {
        // A later sign-in step replaces this attempt: before the preflight, it sends nothing.
        // After it, it opens no page and leaves the flow idle for the step that replaced it.
        let attempt = self.attempt;
        if self.host.auth_attempt() != attempt {
            return Ok(());
        }
        self.flow_attempt = Some((origin.clone(), attempt));
        self.ensure_flow(origin.clone());
        let Some(flow) = self.flow.as_mut() else {
            return Err(AuthError::InvalidStep);
        };
        // A new attempt starts from idle, whatever step the last one reached.
        flow.cancel();
        let started = flow.start_oauth(&mut self.adapter, provider, "").await;
        if self.host.auth_attempt() != attempt {
            flow.cancel();
            return Ok(());
        }
        let url = started?;
        let state = match flow.step() {
            SignInStep::WaitingOAuth { state, .. } => state.clone(),
            _ => String::new(),
        };
        let event = if provider.eq_ignore_ascii_case("apple") {
            json!({ "type": "appleAuthorize", "state": state, "attempt": attempt, "origin": origin.as_str() })
        } else {
            json!({ "type": "authorize", "url": url, "callbackScheme": "affine", "attempt": attempt, "origin": origin.as_str() })
        };
        self.host.post_auth(event.to_string(), attempt);
        self.emit_step();
        Ok(())
    }

    pub(super) async fn sign_in(
        &mut self,
        origin: CanonicalOrigin,
        action: SignInAction,
        now_ms: i64,
    ) -> Result<(), AuthError> {
        // An email follows the same attempt rule as an OAuth start.
        let attempt = self.attempt;
        if matches!(
            action,
            SignInAction::Email(_) | SignInAction::EmailWithCaptcha(_)
        ) && self.host.auth_attempt() != attempt
        {
            return Ok(());
        }
        if !matches!(action, SignInAction::Cancel) {
            self.flow_attempt = Some((origin.clone(), attempt));
        }
        if matches!(action, SignInAction::EmailWithCaptcha(_)) {
            self.flow = Some(SignInFlow::new(origin.clone(), true));
        } else if matches!(action, SignInAction::Email(_)) {
            self.flow = None;
        }
        self.ensure_flow(origin);
        let Some(flow) = self.flow.as_mut() else {
            return Err(AuthError::InvalidStep);
        };
        let port = &mut self.adapter;
        let grant = match action {
            SignInAction::Email(email) | SignInAction::EmailWithCaptcha(email) => {
                flow.cancel();
                let submitted = flow.submit_email(port, &email, now_ms).await;
                if self.host.auth_attempt() != attempt {
                    flow.cancel();
                    return Ok(());
                }
                submitted?;
                None
            }
            SignInAction::Password(password) => Some(flow.submit_password(port, password).await?),
            SignInAction::Code(code) => Some(flow.submit_code(port, code).await?),
            SignInAction::Captcha(token) => {
                flow.provide_captcha(port, CaptchaProof::Turnstile { token }, now_ms)
                    .await?;
                None
            }
            SignInAction::RequestCode => {
                flow.request_code(port, now_ms).await?;
                None
            }
            SignInAction::RequestMagicLink => {
                flow.request_magic_link_for_host(port, affine_client::HostKind::Native, now_ms)
                    .await?;
                None
            }
            SignInAction::Cancel => {
                flow.cancel();
                if let Some((cancelled_origin, cancelled_attempt)) = self.flow_attempt.take()
                    && cancelled_origin == *flow.origin()
                {
                    self.attempt = cancelled_attempt;
                }
                None
            }
        };
        match grant {
            Some(grant) => self.finish_sign_in(grant).await,
            None => {
                self.emit_step();
                Ok(())
            }
        }
    }

    pub(super) async fn complete_oauth(
        &mut self,
        code: String,
        state: &str,
    ) -> Result<(), AuthError> {
        let Some(flow) = self.flow.as_mut() else {
            return Err(AuthError::CallbackMismatch);
        };
        let grant = flow.complete_oauth(&mut self.adapter, code, state).await?;
        self.finish_sign_in(grant).await
    }

    pub(super) async fn open_url(&mut self, url: &str) -> Result<(), AuthError> {
        let parsed = parse_auth_callback(url).ok_or(AuthError::CallbackMismatch)?;
        let flow_origin = self.flow.as_ref().map(|flow| flow.origin().clone());
        if parsed
            .server
            .as_ref()
            .is_some_and(|server| Some(server) != flow_origin.as_ref())
        {
            return Err(AuthError::CallbackMismatch);
        }
        match parsed.callback {
            AuthCallback::OAuth { code, state, .. } => self.complete_oauth(code, &state).await,
            AuthCallback::MagicLink { email, token } => {
                let Some(flow) = self.flow.as_mut() else {
                    return Err(AuthError::CallbackMismatch);
                };
                let grant = flow
                    .complete_magic_link(&mut self.adapter, &email, token)
                    .await?;
                self.finish_sign_in(grant).await
            }
        }
    }
}
