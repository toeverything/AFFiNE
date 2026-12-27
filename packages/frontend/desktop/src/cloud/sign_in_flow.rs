//! Drive the shared sign-in flow of a server and save the grant of a completed sign-in.

use affine_client::{
    ClientError, ClientResult,
    auth::{AuthError, SignInFlow, SignInStep},
    remote::{
        CaptchaProof, LoginExchange, LoginMethod, LoginPreflight, OAuthStart, RefreshAttempt,
        RemoteError, RemoteFuture, SessionGrant, SessionInfo, SessionPort,
    },
};
use affine_store::{AccountScope, CanonicalOrigin};

use super::{DesktopCloud, DesktopSignInAction, account_ops::services_mut, valid_sign_in_email};

impl DesktopCloud {
    pub fn begin_sign_in(
        &mut self,
        origin: CanonicalOrigin,
        required_scope: Option<AccountScope>,
    ) -> ClientResult<()> {
        self.server_entry(&origin)?;
        if required_scope
            .as_ref()
            .is_some_and(|scope| scope.origin != origin)
        {
            return Err(ClientError::ServerNotFound(origin.to_string()));
        }
        self.checked_flow = false;
        self.flow = Some(SignInFlow::new(origin, false));
        self.required_scope = required_scope;
        Ok(())
    }

    pub fn sign_in_step(&self) -> Option<(&SignInStep, &[affine_client::remote::LoginMethod])> {
        self.flow.as_ref().map(|flow| (flow.step(), flow.methods()))
    }

    pub async fn sign_in(
        &mut self,
        action: DesktopSignInAction,
        now_ms: i64,
    ) -> anyhow::Result<Option<AccountScope>> {
        use DesktopSignInAction as Action;
        if let Action::Email(email) = &action
            && !valid_sign_in_email(email)
        {
            anyhow::bail!("Enter a valid email address.");
        }
        if let Action::Code(code) = &action
            && (code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()))
        {
            anyhow::bail!("Enter a 6-digit code.");
        }
        if !self.checked_flow {
            if !matches!(action, Action::Email(_) | Action::OAuth(_)) {
                return Err(AuthError::InvalidStep.into());
            }
            let flow = self.flow.as_ref().ok_or(AuthError::InvalidStep)?;
            let origin = flow.origin().clone();
            let id = self.server_entry(&origin)?.id.clone();
            let probe = self
                .registry
                .refresh_server_config(services_mut(&mut self.services)?, &id)
                .await;
            if matches!(
                probe,
                Ok(_) | Err(ClientError::Remote(RemoteError::UnsupportedServerVersion))
            ) {
                self.probed_origins.borrow_mut().insert(origin.clone());
            }
            self.flow = Some(SignInFlow::for_probe(origin, &probe?)?);
            self.checked_flow = true;
        }
        let flow = self.flow.as_mut().ok_or(AuthError::InvalidStep)?;
        let services = services_mut(&mut self.services)?;
        let grant = match action {
            Action::Email(email) => {
                let mut port = EmailPreflightPort {
                    inner: services,
                    previous: None,
                    unavailable: false,
                };
                let result = flow.submit_email(&mut port, &email, now_ms).await;
                if port.unavailable {
                    anyhow::bail!("Email sign-in is unavailable on this server.");
                }
                result?;
                None
            }
            Action::Password(password) => Some(flow.submit_password(services, password).await?),
            Action::PasswordPage => {
                let SignInStep::EnteringCode { email, .. } = flow.step() else {
                    return Err(AuthError::InvalidStep.into());
                };
                if !flow.methods().contains(&LoginMethod::Password) {
                    return Err(AuthError::InvalidStep.into());
                }
                let email = email.clone();
                let mut port = EmailPreflightPort {
                    inner: services,
                    previous: Some(flow.methods().to_vec()),
                    unavailable: false,
                };
                flow.cancel();
                flow.submit_email(&mut port, &email, now_ms).await?;
                None
            }
            Action::Code(code) => Some(flow.submit_code(services, code).await?),
            Action::SendCode => flow.request_code(services, now_ms).await.map(|()| None)?,
            Action::MagicLink => {
                let host = self.registry.platform().host_kind();
                flow.request_magic_link_for_host(services, host, now_ms)
                    .await?;
                None
            }
            Action::Captcha(proof) => {
                flow.provide_captcha(services, proof, now_ms).await?;
                None
            }
            Action::OAuth(provider) => {
                let redirect = self.host.oauth_redirect_uri().await?;
                let url = flow.start_oauth(services, &provider, &redirect).await?;
                let SignInStep::WaitingOAuth { state, .. } = flow.step() else {
                    return Err(AuthError::InvalidStep.into());
                };
                self.host.open_authorization_url(&url, state).await?;
                None
            }
            Action::OAuthCallback { code, state } => {
                Some(flow.complete_oauth(services, code, &state).await?)
            }
            Action::MagicLinkCallback { email, code } => {
                let grant = if let SignInStep::EnteringCode {
                    email: expected, ..
                } = flow.step()
                {
                    if !expected.eq_ignore_ascii_case(email.trim()) {
                        return Err(AuthError::CallbackMismatch.into());
                    }
                    flow.submit_code(services, code).await?
                } else {
                    flow.complete_magic_link(services, &email, code).await?
                };
                Some(grant)
            }
        };
        match grant {
            Some(grant) => self.save_grant(grant, now_ms).await.map(Some),
            None => Ok(None),
        }
    }

    async fn save_grant(
        &mut self,
        grant: SessionGrant,
        now_ms: i64,
    ) -> anyhow::Result<AccountScope> {
        let scope = grant.scope.clone();
        if self
            .required_scope
            .as_ref()
            .is_some_and(|required| *required != scope)
        {
            if let Some(flow) = self.flow.as_mut() {
                flow.cancel();
            }
            return Err(AuthError::ScopeMismatch.into());
        }
        self.finish_pending_revoke_cleanup(&scope, now_ms).await?;
        let effects = self
            .coordinator
            .complete_sign_in(self.vault.as_mut(), grant)
            .await?;
        let effects = self.apply_effects(effects, now_ms).await;
        let catalog = self.load_catalog(&scope).await;
        self.notice = effects
            .err()
            .map(|error| error.to_string())
            .or_else(|| catalog.err().map(|error| error.to_string()));
        Ok(scope)
    }
}

// Keep the shared flow's code, captcha and exchange handling. The desktop form
// requires an available email method before it lets the shared flow send mail.
struct EmailPreflightPort<'a> {
    inner: &'a mut dyn SessionPort,
    previous: Option<Vec<LoginMethod>>,
    unavailable: bool,
}

impl SessionPort for EmailPreflightPort<'_> {
    fn preflight<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        login: &'a str,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(async move {
            let preflight = match self.previous.take() {
                Some(methods) => LoginPreflight {
                    attempt_id: String::new(),
                    methods,
                },
                None => self.inner.preflight(origin, login, captcha).await?,
            };
            self.unavailable = !preflight.methods.iter().any(|method| {
                matches!(
                    method,
                    LoginMethod::Password | LoginMethod::MagicLink | LoginMethod::VerificationCode
                )
            });
            if self.unavailable {
                Err(RemoteError::ReadOnly)
            } else {
                Ok(preflight)
            }
        })
    }

    fn send_verification_code<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        login: &'a str,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        self.inner.send_verification_code(origin, login, captcha)
    }

    fn send_magic_link<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        login: &'a str,
        nonce: Option<&'a str>,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        self.inner.send_magic_link(origin, login, nonce, captcha)
    }

    fn start_oauth<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        provider: &'a str,
        redirect: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        self.inner.start_oauth(origin, provider, redirect)
    }

    fn exchange<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        self.inner.exchange(origin, exchange)
    }

    fn refresh<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        attempt: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        self.inner.refresh(scope, attempt)
    }

    fn sign_out<'a>(&'a mut self, scope: &'a AccountScope, id: &'a str) -> RemoteFuture<'a, ()> {
        self.inner.sign_out(scope, id)
    }

    fn revoke_all_sessions<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, ()> {
        self.inner.revoke_all_sessions(scope)
    }

    fn sessions<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        self.inner.sessions(scope)
    }
}
