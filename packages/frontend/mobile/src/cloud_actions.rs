//! Real async `cx.spawn` drivers bridging `MobileShellView` sign-in / server-probe / session
//! actions and `MobileCloudHost` without `mem::replace` state hollowing or locks across `.await`.

use std::sync::{Arc, Mutex};

use affine_client::{
    AuthError, ClientError, SignInStep,
    remote::{CaptchaProof, RemoteError, SessionInfo},
};
use affine_store::{AccountScope, CanonicalOrigin};

use crate::{
    MobileShellView, NativeAuthAction,
    state::{
        MobileCloudHost, MobileOAuthProvider, SignInField, format_auth_error,
        is_supported_server_version,
    },
};

pub(crate) struct HostCheckout {
    slot: Arc<Mutex<Option<Box<dyn MobileCloudHost>>>>,
    host: Option<Box<dyn MobileCloudHost>>,
}

impl HostCheckout {
    pub(crate) fn take(slot: &Arc<Mutex<Option<Box<dyn MobileCloudHost>>>>) -> Option<Self> {
        let host = slot.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        Some(Self {
            slot: Arc::clone(slot),
            host: Some(host),
        })
    }

    pub(crate) fn as_mut(&mut self) -> Option<&mut (dyn MobileCloudHost + 'static)> {
        self.host.as_deref_mut()
    }
}

impl Drop for HostCheckout {
    fn drop(&mut self) {
        if let Some(host) = self.host.take() {
            *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(host);
        }
    }
}

async fn verify_server_version_before_login(
    host: &mut dyn MobileCloudHost,
    origin: &CanonicalOrigin,
) -> Result<Option<String>, RemoteError> {
    let Some(probe_port) = host.probe_port() else {
        return Ok(None);
    };
    let probe = probe_port.probe(origin).await?;
    if !is_supported_server_version(&probe.version) {
        return Err(RemoteError::UnsupportedServerVersion);
    }
    Ok(Some(probe.version))
}

fn selected_server_captcha(state: &crate::MobileAppState) -> bool {
    state
        .cloud
        .selected_server_entry()
        .and_then(|entry| entry.config.as_ref())
        .and_then(|config| config.get("turnstile"))
        .is_some()
}

impl MobileShellView {
    pub fn set_cloud_host(&mut self, host: Box<dyn MobileCloudHost>) {
        self.cloud_host = Some(Arc::new(Mutex::new(Some(host))));
    }

    pub(crate) fn trigger_oauth_sign_in(
        &mut self,
        provider: MobileOAuthProvider,
        cx: &mut ui::Context<Self>,
    ) {
        let locale = self.state.locale();
        if let Err(msg) = self.state.cloud.check_selected_server_supported(locale) {
            self.state.cloud.sign_in_error = Some(msg);
            return;
        }
        if self.uses_native_auth() {
            self.dispatch_native_auth(NativeAuthAction::OAuth(provider.id().to_owned()));
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        let Some(selected) = self.state.cloud.selected_server_entry().cloned() else {
            self.state.cloud.sign_in_error = Some("missing server".to_string());
            return;
        };
        let Ok(selected_origin) = CanonicalOrigin::parse(&selected.base_url) else {
            self.state.cloud.sign_in_error =
                Some(locale.strings().server_invalid_url_error.to_string());
            return;
        };
        let selected_id = selected.id;
        let already_verified = self.state.cloud.server_versions.contains_key(&selected_id);
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error = Some("Server port is busy.".to_string());
            return;
        };
        if self.state.cloud.ensure_sign_in_flow().is_none() {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        }
        let Some(mut flow) = self.state.cloud.sign_in_flow.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        flow.cancel();

        let session_gen = self.state.cloud.sign_in_session_gen;
        cx.spawn(async move |view, cx| {
            let mut probed_version = None;
            let version_check = if already_verified {
                Ok(())
            } else if let Some(host) = checkout.as_mut() {
                match verify_server_version_before_login(host, &selected_origin).await {
                    Ok(v) => {
                        probed_version = v;
                        Ok(())
                    }
                    Err(RemoteError::UnsupportedServerVersion) => Err(locale
                        .strings()
                        .server_unsupported_version_error
                        .to_string()),
                    Err(_) => Ok(()),
                }
            } else {
                Ok(())
            };
            let res = match version_check {
                Err(msg) => Err(msg),
                Ok(()) => match checkout.as_mut().and_then(|h| h.session_port()) {
                    Some(port) => flow
                        .start_oauth(port, provider.id(), "affine://auth-callback")
                        .await
                        .map_err(|e| e.to_string()),
                    None => Err("Server port is not connected.".to_string()),
                },
            };
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.finish_sign_in_request(req_gen, session_gen);
                if let Some(ver) = probed_version {
                    shell.state.cloud.record_server_version(&selected_id, ver);
                }
                if is_current {
                    if let Ok(ref url) = res
                        && let Some(host) = checkout.as_mut()
                    {
                        host.on_oauth_authorize(provider.id(), url);
                    }
                    shell.state.cloud.sign_in_flow = Some(flow);
                    match res {
                        Ok(_) => shell.state.cloud.sign_in_error = None,
                        Err(err) => shell.state.cloud.sign_in_error = Some(err),
                    }
                }
                drop(checkout);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn submit_email_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx) as i64;
        let locale = self.state.locale();
        if let Err(msg) = self.state.cloud.check_selected_server_supported(locale) {
            self.state.cloud.sign_in_error = Some(msg);
            return;
        }
        let email = self.state.cloud.email_field.text.trim().to_string();
        if !crate::state::CloudShellState::is_valid_email(&email) {
            self.state.cloud.sign_in_error = Some(
                crate::strings::auth_settings::AuthSettingsStrings::for_locale(locale)
                    .email_invalid_inline
                    .to_string(),
            );
            return;
        }
        if self.uses_native_auth() {
            let captcha_required = selected_server_captcha(&self.state);
            self.dispatch_native_auth(NativeAuthAction::Email {
                email,
                captcha_required,
            });
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        let Some(selected) = self.state.cloud.selected_server_entry().cloned() else {
            self.state.cloud.sign_in_error = Some("missing server".to_string());
            return;
        };
        let Ok(selected_origin) = CanonicalOrigin::parse(&selected.base_url) else {
            self.state.cloud.sign_in_error =
                Some(locale.strings().server_invalid_url_error.to_string());
            return;
        };
        let selected_id = selected.id;
        let already_verified = self.state.cloud.server_versions.contains_key(&selected_id);
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        if self.state.cloud.ensure_sign_in_flow().is_none() {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error = Some("missing server".to_string());
            return;
        }
        let Some(mut flow) = self.state.cloud.sign_in_flow.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        flow.cancel();

        let session_gen = self.state.cloud.sign_in_session_gen;
        cx.spawn(async move |view, cx| {
            let mut probed_version = None;
            let version_check = if already_verified {
                Ok(())
            } else if let Some(host) = checkout.as_mut() {
                match verify_server_version_before_login(host, &selected_origin).await {
                    Ok(v) => {
                        probed_version = v;
                        Ok(())
                    }
                    Err(RemoteError::UnsupportedServerVersion) => {
                        Err(AuthError::Remote(RemoteError::UnsupportedServerVersion))
                    }
                    Err(_) => Ok(()),
                }
            } else {
                Ok(())
            };
            let res = match version_check {
                Err(auth_err) => Some(Err(auth_err)),
                Ok(()) => match checkout.as_mut().and_then(|h| h.session_port()) {
                    Some(port) => Some(flow.submit_email(port, &email, now_ms).await),
                    None => None,
                },
            };
            let next_field = match flow.step() {
                SignInStep::EnteringPassword { .. } => Some(SignInField::Password),
                SignInStep::EnteringCode { .. } => Some(SignInField::Code),
                SignInStep::SolvingCaptcha { .. } => Some(SignInField::Captcha),
                _ => None,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.finish_sign_in_request(req_gen, session_gen);
                if let Some(ver) = probed_version {
                    shell.state.cloud.record_server_version(&selected_id, ver);
                }
                if is_current {
                    shell.state.cloud.sign_in_flow = Some(flow);
                    match res {
                        Some(step_res) => {
                            let _ = shell
                                .state
                                .apply_sign_in_step_result(step_res, next_field, now_ms);
                            if let Some(wait_secs) = shell.state.cloud.resend_cooldown_secs(now_ms)
                            {
                                shell.schedule_resend_cooldown_refresh(wait_secs, cx);
                            }
                        }
                        None => {
                            shell.state.cloud.sign_in_error =
                                Some("Server port is not connected.".to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn submit_sign_in_secret_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx);
        let locale = self.state.locale();
        if self.uses_native_auth() {
            let action = match self.state.cloud.sign_in_step() {
                Some(SignInStep::EnteringPassword { .. }) => {
                    NativeAuthAction::Password(self.state.cloud.password_field.text.clone())
                }
                Some(SignInStep::EnteringCode { .. }) => {
                    NativeAuthAction::Code(self.state.cloud.code_field.text.trim().to_owned())
                }
                _ => return,
            };
            self.dispatch_native_auth(action);
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        let Some(mut flow) = self.state.cloud.sign_in_flow.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error = Some("no active sign-in flow".to_string());
            return;
        };
        let password = self.state.cloud.password_field.text.clone();
        let code = self.state.cloud.code_field.text.trim().to_string();
        let email = self.state.cloud.email_field.text.trim().to_string();
        let mut auth = self.state.cloud.checkout_auth();

        let session_gen = self.state.cloud.sign_in_session_gen;
        cx.spawn(async move |view, cx| {
            enum SecretOutcome {
                NoPort,
                SignedIn(AccountScope, SessionInfo),
                Err(String),
            }
            let outcome = match checkout.as_mut().and_then(|h| h.session_and_vault()) {
                None => SecretOutcome::NoPort,
                Some((port, vault)) => {
                    let step = flow.step().clone();
                    let grant_res = match step {
                        SignInStep::EnteringPassword { .. } => {
                            flow.submit_password(port, password).await
                        }
                        SignInStep::EnteringCode { .. } => flow.submit_code(port, code).await,
                        _ => Err(AuthError::InvalidStep),
                    };
                    match grant_res {
                        Ok(grant) => {
                            let scope = grant.scope.clone();
                            let session = grant.session.clone();
                            match auth.complete_sign_in(vault, grant).await {
                                Ok(_) => SecretOutcome::SignedIn(scope, session),
                                Err(err) => SecretOutcome::Err(format_auth_error(
                                    &err,
                                    now_ms as i64,
                                    locale,
                                )),
                            }
                        }
                        Err(err) => {
                            SecretOutcome::Err(format_auth_error(&err, now_ms as i64, locale))
                        }
                    }
                }
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.state.cloud.return_auth(auth);
                let is_current = shell.state.finish_sign_in_request(req_gen, session_gen);
                match outcome {
                    SecretOutcome::SignedIn(scope, session) => {
                        shell.state.apply_signed_in_account(
                            scope,
                            &email,
                            "Cloud",
                            Some(session),
                            now_ms,
                            is_current,
                        );
                    }
                    SecretOutcome::NoPort if is_current => {
                        if shell.state.cloud.sign_in_flow.is_none() {
                            shell.state.cloud.sign_in_flow = Some(flow);
                        }
                        shell.state.cloud.sign_in_error =
                            Some("Server port is not connected.".to_string());
                    }
                    SecretOutcome::Err(msg) if is_current => {
                        if shell.state.cloud.sign_in_flow.is_none() {
                            shell.state.cloud.sign_in_flow = Some(flow);
                        }
                        shell.state.cloud.sign_in_error = Some(msg);
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn resend_code_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx) as i64;
        if self.state.cloud.resend_cooldown_secs(now_ms).is_some() {
            return;
        }
        if self.uses_native_auth() {
            self.dispatch_native_auth(NativeAuthAction::RequestCode);
            return;
        }
        self.spawn_flow_step(now_ms, cx, move |flow, port| {
            Box::pin(async move {
                let res = flow.request_code(port, now_ms).await;
                let next_field = match flow.step() {
                    SignInStep::EnteringCode { .. } => Some(SignInField::Code),
                    SignInStep::SolvingCaptcha { .. } => Some(SignInField::Captcha),
                    _ => None,
                };
                (res, next_field)
            })
        });
    }

    pub(crate) fn resend_magic_link_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx) as i64;
        if self.state.cloud.resend_cooldown_secs(now_ms).is_some() {
            return;
        }
        if self.uses_native_auth() {
            self.dispatch_native_auth(NativeAuthAction::RequestMagicLink);
            return;
        }
        self.spawn_flow_step(now_ms, cx, move |flow, port| {
            Box::pin(async move {
                let res = flow.request_magic_link(port, None, now_ms).await;
                let next_field = matches!(flow.step(), SignInStep::SolvingCaptcha { .. })
                    .then_some(SignInField::Captcha);
                (res, next_field)
            })
        });
    }

    pub(crate) fn submit_captcha_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx) as i64;
        let token = self.state.cloud.captcha_field.text.trim().to_string();
        if token.is_empty() {
            return;
        }
        if self.uses_native_auth() {
            self.dispatch_native_auth(NativeAuthAction::Captcha(token));
            return;
        }
        let proof = CaptchaProof::Turnstile { token };
        self.spawn_flow_step(now_ms, cx, move |flow, port| {
            Box::pin(async move {
                let res = flow.provide_captcha(port, proof, now_ms).await;
                let next_field = matches!(flow.step(), SignInStep::EnteringCode { .. })
                    .then_some(SignInField::Code);
                (res, next_field)
            })
        });
    }

    fn spawn_flow_step<F>(&mut self, now_ms: i64, cx: &mut ui::Context<Self>, run: F)
    where
        F: for<'a> FnOnce(
                &'a mut affine_client::SignInFlow,
                &'a mut dyn affine_client::remote::SessionPort,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = (Result<(), AuthError>, Option<SignInField>)>
                        + 'a,
                >,
            > + 'static,
    {
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.sign_in_error = Some("Server port is not connected.".to_string());
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        let Some(mut flow) = self.state.cloud.sign_in_flow.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        let session_gen = self.state.cloud.sign_in_session_gen;
        cx.spawn(async move |view, cx| {
            let res = match checkout.as_mut().and_then(|h| h.session_port()) {
                Some(port) => Some(run(&mut flow, port).await),
                None => None,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.finish_sign_in_request(req_gen, session_gen);
                if is_current {
                    if shell.state.cloud.sign_in_flow.is_none() {
                        shell.state.cloud.sign_in_flow = Some(flow);
                    }
                    if let Some((step_res, next_field)) = res {
                        let _ = shell
                            .state
                            .apply_sign_in_step_result(step_res, next_field, now_ms);
                        if let Some(wait_secs) = shell.state.cloud.resend_cooldown_secs(now_ms) {
                            shell.schedule_resend_cooldown_refresh(wait_secs, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn schedule_resend_cooldown_refresh(
        &self,
        wait_secs: u64,
        cx: &mut ui::Context<Self>,
    ) {
        let clock = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            clock
                .timer(std::time::Duration::from_secs(wait_secs.max(1)))
                .await;
            let _ = view.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    pub(crate) fn submit_add_server_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx);
        let locale = self.state.locale();
        let raw = self.state.cloud.server_url_field.text.trim().to_string();
        if !self.state.cloud.can_add_self_hosted() {
            self.state.cloud.add_server_error =
                Some(locale.strings().self_hosted_web_forbidden.to_string());
            return;
        }
        let origin = match self.state.cloud.registry.validate_endpoint(&raw) {
            Ok(origin) => origin,
            Err(err) => {
                let _ = self.state.apply_add_server_result(Err(err), now_ms);
                return;
            }
        };
        let Some(shared) = self.cloud_host.clone() else {
            let _ = self.state.submit_add_server_local(now_ms);
            return;
        };
        let has_probe = shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .is_some_and(|h| h.probe_port().is_some());
        if !has_probe {
            let _ = self.state.submit_add_server_local(now_ms);
            return;
        }
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };

        cx.spawn(async move |view, cx| {
            let res = match checkout.as_mut().and_then(|h| h.probe_port()) {
                Some(port) => Some(port.probe(&origin).await),
                None => None,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                if is_current && let Some(probe_res) = res {
                    match probe_res {
                        Ok(probe) if !is_supported_server_version(&probe.version) => {
                            let _ = shell.state.apply_add_server_result(
                                Err(ClientError::Remote(RemoteError::UnsupportedServerVersion)),
                                now_ms,
                            );
                        }
                        Ok(probe) => {
                            let id = shell.state.next_self_hosted_server_id();
                            let version = probe.version.clone();
                            let add_res = shell
                                .state
                                .cloud
                                .registry
                                .add_self_hosted_server(&id, origin.as_str(), probe.config)
                                .map(|entry| entry.id.clone());
                            if let Ok(added_id) =
                                shell.state.apply_add_server_result(add_res, now_ms)
                            {
                                shell.state.cloud.record_server_version(&added_id, version);
                            }
                        }
                        Err(remote_err) => {
                            let _ = shell.state.apply_add_server_result(
                                Err(ClientError::Remote(remote_err)),
                                now_ms,
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn refresh_account_sessions_action(
        &mut self,
        scope: AccountScope,
        cx: &mut ui::Context<Self>,
    ) {
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        cx.spawn(async move |view, cx| {
            let sessions = match checkout.as_mut() {
                Some(host) => host.account_sessions(&scope).await.ok(),
                None => None,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.state.cloud.finish_cloud_request(req_gen);
                if let Some(list) = sessions
                    && shell.state.cloud.effective_access(&scope)
                        == affine_client::AccountAccess::Active
                {
                    shell.state.cloud.active_sessions.insert(scope, list);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
