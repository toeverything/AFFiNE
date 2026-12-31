//! Real async `cx.spawn` drivers bridging `MobileShellView` sign-in / server-probe / session
//! actions and `MobileCloudHost` without `mem::replace` state hollowing or locks across `.await`.

use std::sync::{Arc, Mutex};

use affine_client::{
    AuthError, ClientError, SignInFlow, SignInStep,
    remote::{CaptchaProof, RemoteError, ServerProbe, SessionInfo},
};
use affine_i18n::Key;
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

pub(crate) async fn probe_server_config(
    host: &mut dyn MobileCloudHost,
    origin: &CanonicalOrigin,
) -> Result<Option<ServerProbe>, String> {
    let Some(port) = host.probe_port() else {
        return Ok(None);
    };
    match port.probe(origin).await {
        Ok(probe) if !is_supported_server_version(&probe.version) => Err(probe.version),
        Ok(probe) => Ok(Some(probe)),
        Err(RemoteError::UnsupportedServerVersion) => Err(String::new()),
        Err(_) => Ok(None),
    }
}

fn selected_server_captcha(state: &crate::MobileAppState) -> bool {
    state
        .cloud
        .selected_server_entry()
        .is_some_and(affine_client::ServerEntry::captcha_required)
}

impl MobileShellView {
    pub(crate) fn store_server_features(
        &mut self,
        id: &str,
        origin: &CanonicalOrigin,
        probe: &ServerProbe,
    ) -> bool {
        let cloud = &mut self.state.cloud;
        if !cloud.registry.record_feature_probe(id, origin, probe) {
            return false;
        }
        if cloud
            .server_versions
            .get(id)
            .is_some_and(|version| !is_supported_server_version(version))
        {
            cloud.server_versions.remove(id);
        }
        self.persist_native_servers();
        true
    }

    pub(crate) fn apply_server_probe(
        &mut self,
        id: &str,
        origin: &CanonicalOrigin,
        result: &Result<Option<ServerProbe>, String>,
        clear_idle_flow: bool,
    ) {
        let cloud = &mut self.state.cloud;
        let changed = match result {
            Ok(Some(probe)) => cloud.record_server_probe(id, origin, probe, clear_idle_flow),
            Ok(None) => false,
            Err(version) => {
                if cloud.registry.record_unsupported_probe(id, origin, version) {
                    cloud.record_server_version(id, version.clone());
                    true
                } else {
                    false
                }
            }
        };
        if changed {
            self.native_auth.probed_origins.insert(origin.clone());
            self.persist_native_servers();
        }
    }

    pub fn set_cloud_host(&mut self, mut host: Box<dyn MobileCloudHost>) {
        self.native_auth.host_has_probe = host.probe_port().is_some();
        self.state.cloud.device_revoke_supported = host.session_port().is_some();
        self.state.cloud.device_revoke_all_supported = host.session_and_vault().is_some();
        self.state.discussion.comments_supported = host.comments_port().is_some();
        self.state.discussion.inbox.supported = host.notifications_port().is_some();
        self.cloud_host = Some(Arc::new(Mutex::new(Some(host))));
    }

    fn set_sign_in_error(&mut self, key: Key) {
        self.state.cloud.sign_in_error = Some(key.t(self.state.locale()).to_owned());
    }

    fn dispatch_native_auth_with_version_probe(
        &mut self,
        action: NativeAuthAction,
        cx: &mut ui::Context<Self>,
    ) {
        self.reconcile_native_auth();
        if self.state.cloud.native_sign_in_busy || self.state.cloud.cloud_request_in_flight {
            return;
        }
        let locale = self.state.locale();
        let Some(selected) = self.state.cloud.selected_server_entry().cloned() else {
            self.set_sign_in_error(Key::CloudSignInSelectServer);
            return;
        };
        let Ok(selected_origin) = CanonicalOrigin::parse(&selected.base_url) else {
            self.state.cloud.sign_in_error =
                Some(Key::MobileShellServerInvalidUrlError.t(locale).to_string());
            return;
        };
        let selected_id = selected.id;
        let already_verified = self.state.cloud.server_versions.contains_key(&selected_id);
        let should_probe = !already_verified && self.native_auth.host_has_probe;
        if !should_probe {
            self.dispatch_native_auth(action);
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            self.set_sign_in_error(Key::CloudSignInServerError);
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.sign_in_error =
                Some(Key::SettingsCloudErrBusy.t(self.state.locale()).to_owned());
            return;
        };
        let Some((probe_gen, session_gen)) = self.begin_native_auth_probe(selected_origin.clone())
        else {
            return;
        };
        cx.spawn(async move |view, cx| {
            let probe_res = match checkout.as_mut() {
                Some(host) => probe_server_config(host, &selected_origin).await,
                None => Ok(None),
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.apply_server_probe(&selected_id, &selected_origin, &probe_res, true);
                if shell.finish_native_auth_probe(&selected_origin, probe_gen, session_gen) {
                    match probe_res {
                        Err(_) => {
                            shell.state.cloud.sign_in_error = Some(
                                Key::MobileShellServerUnsupportedVersionError
                                    .t(locale)
                                    .to_string(),
                            );
                        }
                        Ok(_) => {
                            let resolved_captcha = selected_server_captcha(&shell.state);
                            let action = match action {
                                NativeAuthAction::Email {
                                    email,
                                    captcha_required,
                                } => NativeAuthAction::Email {
                                    email,
                                    captcha_required: captcha_required || resolved_captcha,
                                },
                                other => other,
                            };
                            shell.dispatch_native_auth(action);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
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
            self.dispatch_native_auth_with_version_probe(
                NativeAuthAction::OAuth(provider.id().to_owned()),
                cx,
            );
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            self.set_sign_in_error(Key::CloudSignInServerError);
            return;
        };
        let Some(selected) = self.state.cloud.selected_server_entry().cloned() else {
            self.set_sign_in_error(Key::CloudSignInSelectServer);
            return;
        };
        let Ok(selected_origin) = CanonicalOrigin::parse(&selected.base_url) else {
            self.state.cloud.sign_in_error =
                Some(Key::MobileShellServerInvalidUrlError.t(locale).to_string());
            return;
        };
        let selected_captcha = selected.captcha_required();
        let selected_id = selected.id;
        let already_verified = self.state.cloud.server_versions.contains_key(&selected_id);
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_in_error =
                Some(Key::SettingsCloudErrBusy.t(self.state.locale()).to_owned());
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
        flow = SignInFlow::new(selected_origin.clone(), selected_captcha);

        let session_gen = self.state.cloud.sign_in_session_gen;
        cx.spawn(async move |view, cx| {
            let probed = if !already_verified && let Some(host) = checkout.as_mut() {
                probe_server_config(host, &selected_origin).await
            } else {
                Ok(None)
            };
            if let Ok(Some(probe)) = &probed
                && let Ok(rebuilt) = SignInFlow::for_probe(selected_origin.clone(), probe)
            {
                flow = rebuilt;
            }
            let res = match &probed {
                Err(_) => Err(Key::MobileShellServerUnsupportedVersionError
                    .t(locale)
                    .to_string()),
                Ok(_) => match checkout.as_mut().and_then(|h| h.session_port()) {
                    Some(port) => flow
                        .start_oauth(port, provider.id(), "")
                        .await
                        .map_err(|e| e.to_string()),
                    None => Err(Key::CloudSignInServerError.t(locale).to_owned()),
                },
            };
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.finish_sign_in_request(req_gen, session_gen);
                shell.apply_server_probe(&selected_id, &selected_origin, &probed, !is_current);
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
            self.state.cloud.sign_in_error =
                Some(Key::MobileAuthEmailInvalidInline.t(locale).to_string());
            return;
        }
        if self.uses_native_auth() {
            let captcha_required = selected_server_captcha(&self.state);
            self.dispatch_native_auth_with_version_probe(
                NativeAuthAction::Email {
                    email,
                    captcha_required,
                },
                cx,
            );
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            self.set_sign_in_error(Key::CloudSignInServerError);
            return;
        };
        let Some(selected) = self.state.cloud.selected_server_entry().cloned() else {
            self.set_sign_in_error(Key::CloudSignInSelectServer);
            return;
        };
        let Ok(selected_origin) = CanonicalOrigin::parse(&selected.base_url) else {
            self.state.cloud.sign_in_error =
                Some(Key::MobileShellServerInvalidUrlError.t(locale).to_string());
            return;
        };
        let selected_captcha = selected.captcha_required();
        let selected_id = selected.id;
        let already_verified = self.state.cloud.server_versions.contains_key(&selected_id);
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.set_sign_in_error(Key::CloudSignInServerError);
            return;
        };
        if self.state.cloud.ensure_sign_in_flow().is_none() {
            self.state.cloud.finish_cloud_request(req_gen);
            self.set_sign_in_error(Key::CloudSignInSelectServer);
            return;
        }
        let Some(mut flow) = self.state.cloud.sign_in_flow.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        flow.cancel();
        flow = SignInFlow::new(selected_origin.clone(), selected_captcha);

        let session_gen = self.state.cloud.sign_in_session_gen;
        cx.spawn(async move |view, cx| {
            let probed = if !already_verified && let Some(host) = checkout.as_mut() {
                probe_server_config(host, &selected_origin).await
            } else {
                Ok(None)
            };
            if let Ok(Some(probe)) = &probed
                && let Ok(rebuilt) = SignInFlow::for_probe(selected_origin.clone(), probe)
            {
                flow = rebuilt;
            }
            let res = match &probed {
                Err(_) => Some(Err(AuthError::Remote(
                    RemoteError::UnsupportedServerVersion,
                ))),
                Ok(_) => match checkout.as_mut().and_then(|h| h.session_port()) {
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
                shell.apply_server_probe(&selected_id, &selected_origin, &probed, !is_current);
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
                            shell.state.cloud.sign_in_error = Some(
                                Key::CloudSignInServerError
                                    .t(shell.state.locale())
                                    .to_owned(),
                            );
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
            self.set_sign_in_error(Key::CloudSignInServerError);
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.set_sign_in_error(Key::CloudSignInServerError);
            return;
        };
        let Some(mut flow) = self.state.cloud.sign_in_flow.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.set_sign_in_error(Key::CloudSignInSignInFailed);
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
                        shell.state.cloud.sign_in_error = Some(
                            Key::CloudSignInServerError
                                .t(shell.state.locale())
                                .to_owned(),
                        );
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
        let host_kind = self.state.cloud.registry.platform().host_kind();
        self.spawn_flow_step(now_ms, cx, move |flow, port| {
            Box::pin(async move {
                let res = flow
                    .request_magic_link_for_host(port, host_kind, now_ms)
                    .await;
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
            self.set_sign_in_error(Key::CloudSignInServerError);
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
                Some(Key::MobileShellSelfHostedWebForbidden.t(locale).to_string());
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
                            let add_res = shell
                                .state
                                .cloud
                                .registry
                                .add_probed_self_hosted_server(&id, origin.as_str(), &probe)
                                .map(|entry| entry.id.clone());
                            if let Ok(added_id) =
                                shell.state.apply_add_server_result(add_res, now_ms)
                            {
                                shell
                                    .state
                                    .cloud
                                    .record_server_version(&added_id, probe.version);
                                shell.persist_native_servers();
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
}

#[cfg(test)]
mod tests {
    use affine_client::{
        DEFAULT_CLOUD_SERVER_ID, PlatformKind, ServerEntry,
        remote::{
            OAuthProvider, ServerCapabilities, ServerDeployment, ServerProbe, ServerProbePort,
        },
    };
    use affine_store::CanonicalOrigin;
    use serde_json::json;
    use ui_tokens::ThemeMode;

    use super::selected_server_captcha;
    use crate::{Locale, showcase::seed_showcase_state, state::MobileReleaseChannel};

    struct StaticProbe(ServerProbe);

    impl ServerProbePort for StaticProbe {
        fn probe<'a>(
            &'a mut self,
            _origin: &'a affine_store::CanonicalOrigin,
        ) -> affine_client::remote::RemoteFuture<'a, ServerProbe> {
            let probe = self.0.clone();
            Box::pin(std::future::ready(Ok(probe)))
        }
    }

    #[test]
    fn selected_server_captcha_reads_cached_entry_and_defaults_legacy_to_false() {
        let legacy_json = json!({
            "id": "legacy",
            "baseUrl": "https://legacy.example.com",
            "isSelfHosted": true,
            "builtIn": false,
            "config": { "version": "0.28.0", "features": ["Captcha"], "turnstile": true }
        });
        let legacy_entry: ServerEntry = serde_json::from_value(legacy_json).unwrap();
        assert_eq!(legacy_entry.cached_capabilities(), None);
        assert!(!legacy_entry.captcha_required());

        let mut cached_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
        let mut probe_true = StaticProbe(ServerProbe {
            name: "Cached Captcha".into(),
            version: "0.28.0".into(),
            captcha_required: true,
            capabilities: Some(ServerCapabilities {
                deployment: ServerDeployment::Selfhosted,
                has_payment: false,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            }),
            oauth_providers: Some(vec![OAuthProvider::Google]),
            config: Some(json!({ "name": "Cached Captcha" })),
        });
        let (_, cached_true_id) = {
            let (probe, entry) = ui::block_on(cached_state.cloud.registry.probe_and_add(
                &mut probe_true,
                "cached-true",
                "https://cached-true.example.com",
            ))
            .unwrap();
            (probe.version, entry.id.clone())
        };

        let mut probe_false = StaticProbe(ServerProbe {
            name: "Cached Open".into(),
            version: "0.28.0".into(),
            captcha_required: false,
            capabilities: Some(ServerCapabilities {
                deployment: ServerDeployment::Cloud,
                has_payment: true,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            }),
            oauth_providers: None,
            config: None,
        });
        let (_, cached_false_id) = {
            let (probe, entry) = ui::block_on(cached_state.cloud.registry.probe_and_add(
                &mut probe_false,
                "cached-false",
                "https://cached-false.example.com",
            ))
            .unwrap();
            (probe.version, entry.id.clone())
        };

        for (server_id, expected, label) in [
            (
                cached_true_id.as_str(),
                true,
                "cached capabilities + captcha=true",
            ),
            (
                cached_false_id.as_str(),
                false,
                "cached capabilities + captcha=false",
            ),
        ] {
            cached_state.cloud.selected_server_id = server_id.to_owned();
            assert_eq!(selected_server_captcha(&cached_state), expected, "{label}");
        }

        // Legacy entries with `capabilities: None` and `captcha_required: None` default to `false`
        // until a probe writes typed state via `ServerRegistry::record_probe`.
        let mut legacy_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
        legacy_state
            .cloud
            .registry
            .add_self_hosted_server(
                "legacy-srv",
                "https://legacy.example.com",
                legacy_entry.config,
            )
            .unwrap();
        legacy_state.cloud.selected_server_id = "legacy-srv".into();
        assert_eq!(
            legacy_state
                .cloud
                .selected_server_entry()
                .and_then(|e| e.cached_capabilities()),
            None
        );
        assert!(!selected_server_captcha(&legacy_state));
        assert!(
            legacy_state
                .cloud
                .registry
                .record_probe("legacy-srv", &probe_true.0)
        );
        assert!(selected_server_captcha(&legacy_state));
    }

    #[test]
    fn record_server_probe_rejects_cross_origin_and_refreshes_matching_idle_flow() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-08");
        state
            .cloud
            .set_platform_and_channel(PlatformKind::Android, MobileReleaseChannel::Stable);
        let stable_origin = CanonicalOrigin::parse(
            state
                .cloud
                .registry
                .get(DEFAULT_CLOUD_SERVER_ID)
                .unwrap()
                .base_url
                .as_str(),
        )
        .unwrap();
        state
            .cloud
            .set_platform_and_channel(PlatformKind::Android, MobileReleaseChannel::Canary);
        let canary_origin = CanonicalOrigin::parse(
            state
                .cloud
                .registry
                .get(DEFAULT_CLOUD_SERVER_ID)
                .unwrap()
                .base_url
                .as_str(),
        )
        .unwrap();
        assert_ne!(stable_origin, canary_origin);

        // Open sign-in sheet on Canary (creates an idle flow with captcha = false).
        state.open_sign_in_sheet(None, None, None, 0.0);
        assert!(state.cloud.sign_in_flow.is_some());

        // Late probe from the previous Stable origin must be dropped without mutating Canary.
        let stable_probe = ServerProbe {
            name: "Stable Cloud".into(),
            version: "0.27.5".into(),
            captcha_required: true,
            capabilities: Some(ServerCapabilities {
                deployment: ServerDeployment::Cloud,
                has_payment: true,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            }),
            oauth_providers: Some(vec![OAuthProvider::Google]),
            config: Some(json!({ "name": "Stable Cloud" })),
        };
        assert!(!state.cloud.record_server_probe(
            DEFAULT_CLOUD_SERVER_ID,
            &stable_origin,
            &stable_probe,
            true,
        ));
        assert!(
            !state
                .cloud
                .server_versions
                .contains_key(DEFAULT_CLOUD_SERVER_ID)
        );
        let canary_entry = state.cloud.registry.get(DEFAULT_CLOUD_SERVER_ID).unwrap();
        assert_eq!(canary_entry.cached_capabilities(), None);
        assert_eq!(canary_entry.oauth_providers(), None);
        assert!(!canary_entry.captcha_required());
        assert!(state.cloud.sign_in_flow.is_some());

        // Matching Canary probe records typed fields and clears the stale idle flow.
        let canary_probe = ServerProbe {
            name: "Canary Cloud".into(),
            version: "0.28.0".into(),
            captcha_required: true,
            capabilities: Some(ServerCapabilities {
                deployment: ServerDeployment::Cloud,
                has_payment: false,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            }),
            oauth_providers: Some(vec![OAuthProvider::GitHub, OAuthProvider::Oidc]),
            config: Some(json!({ "name": "Canary Cloud" })),
        };
        assert!(state.cloud.record_server_probe(
            DEFAULT_CLOUD_SERVER_ID,
            &canary_origin,
            &canary_probe,
            true,
        ));
        assert_eq!(
            state.cloud.server_versions.get(DEFAULT_CLOUD_SERVER_ID),
            Some(&"0.28.0".to_string())
        );
        let updated = state.cloud.registry.get(DEFAULT_CLOUD_SERVER_ID).unwrap();
        assert_eq!(
            updated.oauth_providers(),
            Some(&[OAuthProvider::GitHub, OAuthProvider::Oidc][..])
        );
        assert!(updated.captcha_required());
        assert!(state.cloud.sign_in_flow.is_none());
    }
}
