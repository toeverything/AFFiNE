//! The sign-in flow behind the desktop sign-in modal and the mobile sign-in sheet.
//!
//! An email goes through a preflight first. An account with a password asks for it. Other
//! accounts get a 6-digit code or a magic link, which can be sent again after
//! [`RESEND_COOLDOWN_MS`]. OAuth opens the system browser and returns through a callback whose
//! `state` must match. A server that requires a captcha gets one before each email it sends.
//! A flow that starts from a probe or from a stored server entry with a version requires
//! [`MIN_SUPPORTED_SERVER_VERSION`](crate::remote::MIN_SUPPORTED_SERVER_VERSION), so an older
//! server never receives a sign-in request.

use affine_store::CanonicalOrigin;

use super::AuthError;
use crate::{
    ClientError, ClientResult, HostKind,
    remote::{
        CaptchaProof, LoginExchange, LoginMethod, RemoteError, ServerProbe, SessionGrant,
        SessionPort, ensure_supported_server_version,
    },
    server::ServerEntry,
};

/// The time before the same email can receive another code or magic link.
pub const RESEND_COOLDOWN_MS: i64 = 60_000;

/// An email that waits for a captcha before it is sent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CaptchaGate {
    VerificationCode,
    MagicLink { client_nonce: Option<String> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignInStep {
    Idle,
    EnteringPassword {
        email: String,
    },
    EnteringCode {
        email: String,
        attempt_id: String,
        resend_at_ms: i64,
    },
    WaitingMagicLink {
        email: String,
        client_nonce: Option<String>,
        resend_at_ms: i64,
    },
    WaitingOAuth {
        provider: String,
        state: String,
    },
    SolvingCaptcha {
        email: String,
        gate: CaptchaGate,
    },
    Authenticated,
}

/// The callback `state` must equal the started one. Apple may start with a JSON object whose
/// `state` field is the value that the callback carries; that field must then match exactly.
fn oauth_state_matches(provider: &str, expected: &str, state: &str) -> bool {
    if expected == state {
        return true;
    }
    provider.eq_ignore_ascii_case("apple")
        && serde_json::from_str::<serde_json::Value>(expected)
            .ok()
            .as_ref()
            .and_then(|value| value.get("state"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|inner| inner == state)
}

pub struct SignInFlow {
    origin: CanonicalOrigin,
    captcha_required: bool,
    step: SignInStep,
    methods: Vec<LoginMethod>,
}

impl SignInFlow {
    pub fn new(origin: CanonicalOrigin, captcha_required: bool) -> Self {
        Self {
            origin,
            captcha_required,
            step: SignInStep::Idle,
            methods: Vec::new(),
        }
    }

    /// Start a sign-in on the server at `origin` that reported `probe`. A server older than the
    /// minimum version returns [`RemoteError::UnsupportedServerVersion`](crate::remote::RemoteError).
    pub fn for_probe(origin: CanonicalOrigin, probe: &ServerProbe) -> ClientResult<Self> {
        ensure_supported_server_version(&probe.version)?;
        Ok(Self::new(origin, probe.captcha_required))
    }

    /// Start a sign-in on a registered server. The stored config must report a supported
    /// `version`; only the built-in official server can start before its first probe. The
    /// cached `captcha_required` flag from the latest probe turns on the captcha gate. Refresh
    /// an entry without a version with
    /// [`ServerRegistry::refresh_server_config`](crate::ServerRegistry) first.
    pub fn for_server_entry(entry: &ServerEntry) -> ClientResult<Self> {
        let origin = CanonicalOrigin::parse(&entry.base_url)
            .map_err(|_| ClientError::InvalidServerUrl(entry.base_url.clone()))?;
        let config = entry.config.as_ref();
        match config.and_then(|config| config.get("version")) {
            Some(version) => ensure_supported_server_version(version.as_str().unwrap_or_default())?,
            None if entry.built_in && !entry.is_self_hosted => {}
            None => return Err(RemoteError::UnsupportedServerVersion.into()),
        }
        Ok(Self::new(origin, entry.captcha_required()))
    }

    pub fn step(&self) -> &SignInStep {
        &self.step
    }

    pub fn origin(&self) -> &CanonicalOrigin {
        &self.origin
    }

    /// The methods that the last preflight offered.
    pub fn methods(&self) -> &[LoginMethod] {
        &self.methods
    }

    pub fn cancel(&mut self) {
        self.step = SignInStep::Idle;
        self.methods.clear();
    }

    /// Run the preflight for `email`. An account with a password asks for it; any other account
    /// continues with a verification code.
    pub async fn submit_email(
        &mut self,
        port: &mut dyn SessionPort,
        email: &str,
        now_ms: i64,
    ) -> Result<(), AuthError> {
        if !matches!(self.step, SignInStep::Idle) {
            return Err(AuthError::InvalidStep);
        }
        let email = email.trim().to_string();
        let preflight = port.preflight(&self.origin, &email, None).await?;
        self.methods = preflight.methods;
        if self.methods.contains(&LoginMethod::Password) {
            self.step = SignInStep::EnteringPassword { email };
            return Ok(());
        }
        self.send_or_gate(port, email, CaptchaGate::VerificationCode, None, now_ms)
            .await
    }

    /// Send a verification code. From the password step this switches to a code; from the code
    /// step it sends the code again after the cooldown.
    pub async fn request_code(
        &mut self,
        port: &mut dyn SessionPort,
        now_ms: i64,
    ) -> Result<(), AuthError> {
        let email = self.email_for_resend(now_ms)?;
        self.send_or_gate(port, email, CaptchaGate::VerificationCode, None, now_ms)
            .await
    }

    pub async fn request_magic_link(
        &mut self,
        port: &mut dyn SessionPort,
        client_nonce: Option<String>,
        now_ms: i64,
    ) -> Result<(), AuthError> {
        let email = self.email_for_resend(now_ms)?;
        let gate = CaptchaGate::MagicLink { client_nonce };
        self.send_or_gate(port, email, gate, None, now_ms).await
    }

    /// Send a magic link for `host_kind`. Native hosts generate a UUIDv4 `client_nonce`
    /// that is preserved across a captcha gate, while Web hosts send no nonce.
    pub async fn request_magic_link_for_host(
        &mut self,
        port: &mut dyn SessionPort,
        host_kind: HostKind,
        now_ms: i64,
    ) -> Result<(), AuthError> {
        let email = self.email_for_resend(now_ms)?;
        let client_nonce = match host_kind {
            HostKind::Native => Some(crate::random_uuid_v4().map_err(AuthError::Random)?),
            HostKind::Web => None,
        };
        let gate = CaptchaGate::MagicLink { client_nonce };
        self.send_or_gate(port, email, gate, None, now_ms).await
    }

    /// Continue the email that waits for a captcha.
    pub async fn provide_captcha(
        &mut self,
        port: &mut dyn SessionPort,
        proof: CaptchaProof,
        now_ms: i64,
    ) -> Result<(), AuthError> {
        let SignInStep::SolvingCaptcha { email, gate } = self.step.clone() else {
            return Err(AuthError::InvalidStep);
        };
        self.send(port, email, gate, Some(proof), now_ms).await
    }

    fn email_for_resend(&self, now_ms: i64) -> Result<String, AuthError> {
        match &self.step {
            SignInStep::EnteringPassword { email } => Ok(email.clone()),
            SignInStep::EnteringCode {
                email,
                resend_at_ms,
                ..
            }
            | SignInStep::WaitingMagicLink {
                email,
                resend_at_ms,
                ..
            } => {
                if now_ms < *resend_at_ms {
                    Err(AuthError::CooldownActive {
                        retry_at_ms: *resend_at_ms,
                    })
                } else {
                    Ok(email.clone())
                }
            }
            _ => Err(AuthError::InvalidStep),
        }
    }

    async fn send_or_gate(
        &mut self,
        port: &mut dyn SessionPort,
        email: String,
        gate: CaptchaGate,
        proof: Option<CaptchaProof>,
        now_ms: i64,
    ) -> Result<(), AuthError> {
        if self.captcha_required && proof.is_none() {
            self.step = SignInStep::SolvingCaptcha { email, gate };
            return Ok(());
        }
        self.send(port, email, gate, proof, now_ms).await
    }

    async fn send(
        &mut self,
        port: &mut dyn SessionPort,
        email: String,
        gate: CaptchaGate,
        proof: Option<CaptchaProof>,
        now_ms: i64,
    ) -> Result<(), AuthError> {
        let resend_at_ms = now_ms.saturating_add(RESEND_COOLDOWN_MS);
        self.step = match gate {
            CaptchaGate::VerificationCode => {
                let attempt_id = port
                    .send_verification_code(&self.origin, &email, proof)
                    .await?;
                SignInStep::EnteringCode {
                    email,
                    attempt_id,
                    resend_at_ms,
                }
            }
            CaptchaGate::MagicLink { client_nonce } => {
                port.send_magic_link(&self.origin, &email, client_nonce.as_deref(), proof)
                    .await?;
                SignInStep::WaitingMagicLink {
                    email,
                    client_nonce,
                    resend_at_ms,
                }
            }
        };
        Ok(())
    }

    pub async fn submit_password(
        &mut self,
        port: &mut dyn SessionPort,
        password: String,
    ) -> Result<SessionGrant, AuthError> {
        let SignInStep::EnteringPassword { email } = &self.step else {
            return Err(AuthError::InvalidStep);
        };
        let exchange = LoginExchange::Password {
            login: email.clone(),
            password,
        };
        self.exchange(port, exchange).await
    }

    pub async fn submit_code(
        &mut self,
        port: &mut dyn SessionPort,
        code: String,
    ) -> Result<SessionGrant, AuthError> {
        let SignInStep::EnteringCode { attempt_id, .. } = &self.step else {
            return Err(AuthError::InvalidStep);
        };
        let exchange = LoginExchange::VerificationCode {
            attempt_id: attempt_id.clone(),
            code: code.trim().to_string(),
        };
        self.exchange(port, exchange).await
    }

    /// Complete a magic link that the mail opened. The link must carry the same email.
    pub async fn complete_magic_link(
        &mut self,
        port: &mut dyn SessionPort,
        email: &str,
        code: String,
    ) -> Result<SessionGrant, AuthError> {
        let SignInStep::WaitingMagicLink {
            email: expected,
            client_nonce,
            ..
        } = &self.step
        else {
            return Err(AuthError::InvalidStep);
        };
        if !expected.eq_ignore_ascii_case(email.trim()) {
            return Err(AuthError::CallbackMismatch);
        }
        let exchange = LoginExchange::MagicLink {
            login: expected.clone(),
            code,
            client_nonce: client_nonce.clone(),
        };
        self.exchange(port, exchange).await
    }

    /// Start OAuth and return the URL for the system browser.
    pub async fn start_oauth(
        &mut self,
        port: &mut dyn SessionPort,
        provider: &str,
        redirect_uri: &str,
    ) -> Result<String, AuthError> {
        if !matches!(
            self.step,
            SignInStep::Idle
                | SignInStep::EnteringPassword { .. }
                | SignInStep::WaitingOAuth { .. }
        ) {
            return Err(AuthError::InvalidStep);
        }
        let start = port
            .start_oauth(&self.origin, provider, redirect_uri)
            .await?;
        self.step = SignInStep::WaitingOAuth {
            provider: provider.to_string(),
            state: start.state,
        };
        Ok(start.authorization_url)
    }

    /// Complete OAuth with the callback parameters. A callback with another `state` is refused
    /// and the flow keeps waiting.
    pub async fn complete_oauth(
        &mut self,
        port: &mut dyn SessionPort,
        code: String,
        state: &str,
    ) -> Result<SessionGrant, AuthError> {
        let SignInStep::WaitingOAuth {
            provider,
            state: expected,
        } = &self.step
        else {
            return Err(AuthError::InvalidStep);
        };
        if !oauth_state_matches(provider, expected, state) {
            return Err(AuthError::CallbackMismatch);
        }
        let exchange = LoginExchange::OAuth {
            provider: provider.clone(),
            code,
            state: state.to_string(),
        };
        self.exchange(port, exchange).await
    }

    async fn exchange(
        &mut self,
        port: &mut dyn SessionPort,
        exchange: LoginExchange,
    ) -> Result<SessionGrant, AuthError> {
        let grant = port.exchange(&self.origin, exchange).await?;
        if grant.scope.origin != self.origin {
            return Err(AuthError::ScopeMismatch);
        }
        self.step = SignInStep::Authenticated;
        Ok(grant)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_ports::{ScriptedSessionPort, block_on};

    fn probe(version: &str, captcha_required: bool) -> ServerProbe {
        ServerProbe {
            name: "AFFiNE Cloud".into(),
            version: version.into(),
            captcha_required,
            capabilities: None,
            oauth_providers: None,
            config: None,
        }
    }

    fn flow(captcha_required: bool) -> SignInFlow {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
        SignInFlow::new(origin, captcha_required)
    }

    #[test]
    fn probed_and_stored_servers_start_a_sign_in_only_on_a_supported_version() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
        let entry =
            |config: Option<serde_json::Value>, captcha_required: Option<bool>| ServerEntry {
                id: "team".into(),
                base_url: "https://app.affine.pro".into(),
                is_self_hosted: true,
                built_in: false,
                capabilities: None,
                captcha_required,
                oauth_providers: None,
                config,
            };
        let unsupported =
            || ClientError::Remote(crate::remote::RemoteError::UnsupportedServerVersion);
        for (version, supported) in [
            ("0.27.5", true),
            ("0.27.5-beta.5", true),
            ("0.27.5-canary.1", true),
            ("0.28.0", true),
            ("canary", true),
            ("0.27.4", false),
            ("0.27.4-beta.9", false),
            ("0.26.0", false),
            ("", false),
        ] {
            let probed = SignInFlow::for_probe(origin.clone(), &probe(version, true))
                .map(|flow| (flow.captcha_required, flow.step().clone()));
            let stored = SignInFlow::for_server_entry(&entry(
                Some(serde_json::json!({ "version": version })),
                Some(true),
            ))
            .map(|flow| (flow.captcha_required, flow.step().clone()));
            let expected = if supported {
                Ok((true, SignInStep::Idle))
            } else {
                Err(unsupported())
            };
            assert_eq!(probed, expected, "{version:?}");
            assert_eq!(stored, expected, "{version:?}");
        }
        let official = |config, captcha_required| ServerEntry {
            id: crate::DEFAULT_CLOUD_SERVER_ID.into(),
            built_in: true,
            is_self_hosted: false,
            ..entry(config, captcha_required)
        };
        for (entry, expected) in [
            (official(None, None), Ok(false)),
            (official(None, Some(true)), Ok(true)),
            (official(None, Some(false)), Ok(false)),
            (
                official(Some(serde_json::json!({ "version": "0.28.0" })), None),
                Ok(false),
            ),
            (
                official(Some(serde_json::json!({ "version": "0.27.4" })), Some(true)),
                Err(unsupported()),
            ),
            (entry(None, None), Err(unsupported())),
            (entry(None, Some(true)), Err(unsupported())),
            (
                entry(Some(serde_json::json!({ "version": null })), Some(true)),
                Err(unsupported()),
            ),
        ] {
            let started = SignInFlow::for_server_entry(&entry).map(|flow| flow.captcha_required);
            assert_eq!(started, expected, "{entry:?}");
        }
        let mut invalid = entry(None, None);
        invalid.base_url = "notes.example.com".into();
        assert_eq!(
            SignInFlow::for_server_entry(&invalid).map(|_| ()),
            Err(ClientError::InvalidServerUrl("notes.example.com".into()))
        );
    }

    #[test]
    fn a_registered_server_signs_in_only_while_its_last_probe_is_supported() {
        struct Probe(Result<&'static str, RemoteError>);
        impl crate::remote::ServerProbePort for Probe {
            fn probe<'a>(
                &'a mut self,
                _origin: &'a CanonicalOrigin,
            ) -> crate::remote::RemoteFuture<'a, ServerProbe> {
                let reply = self.0.clone().map(|version| ServerProbe {
                    name: "Team".into(),
                    version: version.into(),
                    captcha_required: true,
                    capabilities: Some(crate::remote::ServerCapabilities {
                        deployment: crate::remote::ServerDeployment::Selfhosted,
                        has_payment: false,
                        has_selfhosted_oss: false,
                        has_selfhosted_pro: false,
                    }),
                    oauth_providers: None,
                    config: None,
                });
                Box::pin(async move { reply })
            }
        }
        let mut registry =
            crate::ServerRegistry::new(crate::PlatformKind::Desktop, "https://app.affine.pro");
        registry.hydrate_from_legacy(&affine_legacy_import::LegacyLocalStorageSnapshot {
            server_list: vec![affine_legacy_import::LegacyServerMetadata {
                id: "team".into(),
                base_url: "https://team.example.com".into(),
            }],
            ..Default::default()
        });
        let unsupported = || ClientError::Remote(RemoteError::UnsupportedServerVersion);
        let started = || {
            Ok((
                CanonicalOrigin::parse("https://team.example.com").unwrap(),
                true,
            ))
        };
        assert_eq!(
            SignInFlow::for_server_entry(registry.get("team").unwrap()).map(|_| ()),
            Err(unsupported())
        );
        // (probe reply, refresh result, stored version, sign-in result)
        let steps = [
            (
                Ok("0.27.4"),
                Err(unsupported()),
                Some("0.27.4"),
                Err(unsupported()),
            ),
            (Ok("0.27.5"), Ok(()), Some("0.27.5"), started()),
            (
                Err(RemoteError::TransientNetwork),
                Err(ClientError::Remote(RemoteError::TransientNetwork)),
                Some("0.27.5"),
                started(),
            ),
            (
                Ok("0.27.4"),
                Err(unsupported()),
                Some("0.27.4"),
                Err(unsupported()),
            ),
            (Ok("0.27.5"), Ok(()), Some("0.27.5"), started()),
            (
                Err(RemoteError::UnsupportedServerVersion),
                Err(unsupported()),
                Some(""),
                Err(unsupported()),
            ),
        ];
        for (reply, refreshed, version, sign_in) in steps {
            let step = format!("{reply:?}");
            assert_eq!(
                block_on(registry.refresh_server_config(&mut Probe(reply), "team")).map(|_| ()),
                refreshed,
                "{step}"
            );
            let entry = registry.get("team").unwrap();
            let stored = entry
                .config
                .as_ref()
                .and_then(|config| config["version"].as_str());
            assert_eq!(stored, version, "{step}");
            let flow = SignInFlow::for_server_entry(entry)
                .map(|flow| (flow.origin, flow.captcha_required));
            assert_eq!(flow, sign_in, "{step}");
        }
        assert_eq!(
            block_on(registry.refresh_server_config(&mut Probe(Ok("0.27.5")), "missing"))
                .map(|_| ()),
            Err(ClientError::ServerNotFound("missing".into()))
        );
    }

    #[test]
    fn a_probed_version_survives_a_reopened_registry_without_a_reported_config() {
        struct Probe;
        impl crate::remote::ServerProbePort for Probe {
            fn probe<'a>(
                &'a mut self,
                _origin: &'a CanonicalOrigin,
            ) -> crate::remote::RemoteFuture<'a, ServerProbe> {
                Box::pin(async {
                    Ok(ServerProbe {
                        name: "Team".into(),
                        version: "0.27.5-beta.5".into(),
                        captcha_required: true,
                        capabilities: Some(crate::remote::ServerCapabilities {
                            deployment: crate::remote::ServerDeployment::Selfhosted,
                            has_payment: false,
                            has_selfhosted_oss: false,
                            has_selfhosted_pro: false,
                        }),
                        oauth_providers: None,
                        config: None,
                    })
                })
            }
        }
        let mut registry =
            crate::ServerRegistry::new(crate::PlatformKind::Android, "https://app.affine.pro");
        let (_, entry) =
            block_on(registry.probe_and_add(&mut Probe, "team", "https://team.example.com"))
                .unwrap();
        let stored = serde_json::to_string(entry).unwrap();
        let reopened: ServerEntry = serde_json::from_str(&stored).unwrap();
        assert_eq!(
            reopened.config,
            Some(serde_json::json!({ "version": "0.27.5-beta.5" }))
        );
        assert_eq!(
            reopened.cached_capabilities(),
            Some(&crate::remote::ServerCapabilities {
                deployment: crate::remote::ServerDeployment::Selfhosted,
                has_payment: false,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            })
        );
        assert_eq!(
            SignInFlow::for_server_entry(&reopened)
                .map(|flow| (flow.origin, flow.captcha_required)),
            Ok((
                CanonicalOrigin::parse("https://team.example.com").unwrap(),
                true
            ))
        );
    }

    fn port(methods: Vec<LoginMethod>) -> ScriptedSessionPort {
        ScriptedSessionPort {
            preflight_methods: methods,
            exchange_user: "alice".into(),
            ..Default::default()
        }
    }

    #[test]
    fn password_accounts_ask_for_the_password_and_can_switch_to_a_code() {
        let mut port = port(vec![LoginMethod::Password, LoginMethod::VerificationCode]);
        let mut flow = flow(false);
        block_on(flow.submit_email(&mut port, " alice@example.com ", 0)).unwrap();
        assert_eq!(
            flow.step(),
            &SignInStep::EnteringPassword {
                email: "alice@example.com".into()
            }
        );
        block_on(flow.request_code(&mut port, 10)).unwrap();
        assert_eq!(
            flow.step(),
            &SignInStep::EnteringCode {
                email: "alice@example.com".into(),
                attempt_id: "code-1".into(),
                resend_at_ms: 10 + RESEND_COOLDOWN_MS,
            }
        );
        let grant = block_on(flow.submit_code(&mut port, " 123456 ".into())).unwrap();
        assert_eq!(grant.scope.user_id, "alice");
        assert_eq!(port.exchanges, vec!["code:code-1:123456".to_string()]);
        assert_eq!(flow.step(), &SignInStep::Authenticated);

        let mut flow = self::flow(false);
        block_on(flow.submit_email(&mut port, "alice@example.com", 0)).unwrap();
        block_on(flow.submit_password(&mut port, "hunter2".into())).unwrap();
        assert_eq!(port.exchanges.last().unwrap(), "password:hunter2");
    }

    #[test]
    fn codes_and_magic_links_respect_the_resend_cooldown() {
        for magic_link in [false, true] {
            let mut port = port(vec![LoginMethod::VerificationCode, LoginMethod::MagicLink]);
            let mut flow = flow(false);
            block_on(flow.submit_email(&mut port, "alice@example.com", 1_000)).unwrap();
            let resend = |flow: &mut SignInFlow, port: &mut ScriptedSessionPort, now| {
                if magic_link {
                    block_on(flow.request_magic_link(port, Some("nonce".into()), now))
                } else {
                    block_on(flow.request_code(port, now))
                }
            };
            if magic_link {
                // The code step accepts a switch to a magic link only after the cooldown.
                assert_eq!(
                    resend(&mut flow, &mut port, 1_001),
                    Err(AuthError::CooldownActive {
                        retry_at_ms: 1_000 + RESEND_COOLDOWN_MS
                    })
                );
            }
            let first_ready = 1_000 + RESEND_COOLDOWN_MS;
            resend(&mut flow, &mut port, first_ready).unwrap();
            let next_ready = first_ready + RESEND_COOLDOWN_MS;
            assert_eq!(
                resend(&mut flow, &mut port, next_ready - 1),
                Err(AuthError::CooldownActive {
                    retry_at_ms: next_ready
                })
            );
            resend(&mut flow, &mut port, next_ready).unwrap();
            assert_eq!(
                port.sent_codes + port.sent_links,
                3,
                "magic_link={magic_link}"
            );
        }
    }

    #[test]
    fn a_required_captcha_gates_every_email_it_sends() {
        let mut port = port(vec![LoginMethod::VerificationCode]);
        let mut flow = flow(true);
        block_on(flow.submit_email(&mut port, "alice@example.com", 0)).unwrap();
        assert_eq!(
            flow.step(),
            &SignInStep::SolvingCaptcha {
                email: "alice@example.com".into(),
                gate: CaptchaGate::VerificationCode
            }
        );
        assert_eq!(port.sent_codes, 0);
        let proof = || CaptchaProof::Turnstile {
            token: "turnstile".into(),
        };
        block_on(flow.provide_captcha(&mut port, proof(), 0)).unwrap();
        assert!(matches!(flow.step(), SignInStep::EnteringCode { .. }));
        block_on(flow.request_code(&mut port, RESEND_COOLDOWN_MS)).unwrap();
        assert!(matches!(flow.step(), SignInStep::SolvingCaptcha { .. }));
        block_on(flow.provide_captcha(&mut port, proof(), RESEND_COOLDOWN_MS)).unwrap();
        assert_eq!((port.sent_codes, port.captchas), (2, 2));
        assert_eq!(
            block_on(flow.provide_captcha(&mut port, proof(), 0)),
            Err(AuthError::InvalidStep)
        );
    }

    #[test]
    fn apple_callbacks_may_match_the_state_inside_a_json_start_state() {
        let wrapped = r#"{"state":"inner-1","client":"ios"}"#;
        for (provider, expected, state, matches) in [
            ("apple", wrapped, "inner-1", true),
            ("Apple", wrapped, "inner-1", true),
            ("apple", wrapped, "inner-2", false),
            ("apple", wrapped, wrapped, true),
            ("github", wrapped, "inner-1", false),
            ("apple", r#"{"state":1}"#, "1", false),
            ("apple", "not-json", "inner-1", false),
        ] {
            assert_eq!(
                oauth_state_matches(provider, expected, state),
                matches,
                "{provider} {expected} {state}"
            );
        }
    }

    #[test]
    fn callbacks_must_match_the_started_sign_in() {
        let mut port = port(vec![LoginMethod::MagicLink]);
        let mut flow = flow(false);
        let url = block_on(flow.start_oauth(&mut port, "github", "affine://callback")).unwrap();
        assert_eq!(url, "https://idp.example.com/github");
        assert_eq!(
            block_on(flow.complete_oauth(&mut port, "code".into(), "forged")).map(|_| ()),
            Err(AuthError::CallbackMismatch)
        );
        assert!(matches!(flow.step(), SignInStep::WaitingOAuth { .. }));
        block_on(flow.complete_oauth(&mut port, "code".into(), "state-github")).unwrap();
        assert_eq!(port.exchanges, vec!["oauth:github:code".to_string()]);

        let mut flow = self::flow(false);
        block_on(flow.submit_email(&mut port, "alice@example.com", 0)).unwrap();
        block_on(flow.request_magic_link(&mut port, None, RESEND_COOLDOWN_MS)).unwrap();
        assert_eq!(
            block_on(flow.complete_magic_link(&mut port, "bob@example.com", "c".into()))
                .map(|_| ()),
            Err(AuthError::CallbackMismatch)
        );
        block_on(flow.complete_magic_link(&mut port, "Alice@Example.com", "c".into())).unwrap();
        assert_eq!(flow.step(), &SignInStep::Authenticated);
        assert_eq!(
            block_on(flow.submit_password(&mut port, "x".into())).map(|_| ()),
            Err(AuthError::InvalidStep)
        );
    }

    #[test]
    fn request_magic_link_for_host_generates_native_uuid_v4_nonce_and_preserves_across_captcha() {
        #[derive(Default)]
        struct NonceRecordingPort {
            sent_nonces: Vec<Option<String>>,
            exchanged_nonces: Vec<Option<String>>,
        }

        impl SessionPort for NonceRecordingPort {
            fn preflight<'a>(
                &'a mut self,
                _origin: &'a CanonicalOrigin,
                _login: &'a str,
                _captcha: Option<CaptchaProof>,
            ) -> crate::remote::RemoteFuture<'a, crate::remote::LoginPreflight> {
                Box::pin(async {
                    Ok(crate::remote::LoginPreflight {
                        attempt_id: "preflight".into(),
                        methods: vec![LoginMethod::Password, LoginMethod::MagicLink],
                    })
                })
            }

            fn send_verification_code<'a>(
                &'a mut self,
                _origin: &'a CanonicalOrigin,
                _login: &'a str,
                _captcha: Option<CaptchaProof>,
            ) -> crate::remote::RemoteFuture<'a, String> {
                Box::pin(async { Ok("code-1".into()) })
            }

            fn send_magic_link<'a>(
                &'a mut self,
                _origin: &'a CanonicalOrigin,
                _login: &'a str,
                client_nonce: Option<&'a str>,
                _captcha: Option<CaptchaProof>,
            ) -> crate::remote::RemoteFuture<'a, ()> {
                self.sent_nonces.push(client_nonce.map(str::to_owned));
                Box::pin(async { Ok(()) })
            }

            fn start_oauth<'a>(
                &'a mut self,
                _origin: &'a CanonicalOrigin,
                _provider: &'a str,
                _redirect_uri: &'a str,
            ) -> crate::remote::RemoteFuture<'a, crate::remote::OAuthStart> {
                Box::pin(async { Err(RemoteError::TransientNetwork) })
            }

            fn exchange<'a>(
                &'a mut self,
                origin: &'a CanonicalOrigin,
                exchange: LoginExchange,
            ) -> crate::remote::RemoteFuture<'a, SessionGrant> {
                if let LoginExchange::MagicLink { client_nonce, .. } = exchange {
                    self.exchanged_nonces.push(client_nonce);
                }
                let origin = origin.clone();
                Box::pin(async move {
                    Ok(SessionGrant {
                        scope: affine_store::AccountScope {
                            origin,
                            user_id: "lin".into(),
                        },
                        session: crate::remote::SessionInfo {
                            id: "session-1".into(),
                            device_name: None,
                            platform: None,
                            app_version: None,
                            last_seen_at_ms: None,
                            expires_at_ms: None,
                            current: true,
                        },
                        credentials: crate::remote::SessionCredentials::Cookie,
                    })
                })
            }

            fn refresh<'a>(
                &'a mut self,
                _scope: &'a affine_store::AccountScope,
                _attempt: crate::remote::RefreshAttempt,
            ) -> crate::remote::RemoteFuture<'a, SessionGrant> {
                Box::pin(async { Err(RemoteError::TransientNetwork) })
            }

            fn sign_out<'a>(
                &'a mut self,
                _scope: &'a affine_store::AccountScope,
                _session_id: &'a str,
            ) -> crate::remote::RemoteFuture<'a, ()> {
                Box::pin(async { Ok(()) })
            }

            fn revoke_all_sessions<'a>(
                &'a mut self,
                _scope: &'a affine_store::AccountScope,
            ) -> crate::remote::RemoteFuture<'a, ()> {
                Box::pin(async { Ok(()) })
            }

            fn sessions<'a>(
                &'a mut self,
                _scope: &'a affine_store::AccountScope,
            ) -> crate::remote::RemoteFuture<'a, Vec<crate::remote::SessionInfo>> {
                Box::pin(async { Ok(Vec::new()) })
            }
        }

        fn is_lowercase_uuid_v4(value: &str) -> bool {
            let bytes = value.as_bytes();
            bytes.len() == 36
                && bytes[8] == b'-'
                && bytes[13] == b'-'
                && bytes[18] == b'-'
                && bytes[23] == b'-'
                && bytes[14] == b'4'
                && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
                && bytes.iter().enumerate().all(|(idx, b)| {
                    matches!(idx, 8 | 13 | 18 | 23) || matches!(b, b'0'..=b'9' | b'a'..=b'f')
                })
        }

        for (host_kind, captcha_required) in [
            (HostKind::Native, false),
            (HostKind::Native, true),
            (HostKind::Web, false),
            (HostKind::Web, true),
        ] {
            let mut port = NonceRecordingPort::default();
            let mut flow = flow(captcha_required);
            block_on(flow.submit_email(&mut port, "lin@example.com", 0)).unwrap();
            block_on(flow.request_magic_link_for_host(&mut port, host_kind, 10)).unwrap();
            let expected_nonce = if captcha_required {
                let SignInStep::SolvingCaptcha {
                    gate: CaptchaGate::MagicLink { client_nonce },
                    ..
                } = flow.step().clone()
                else {
                    panic!("expected captcha gate for {host_kind:?}");
                };
                assert!(port.sent_nonces.is_empty());
                block_on(flow.provide_captcha(
                    &mut port,
                    CaptchaProof::Turnstile {
                        token: "turnstile-ok".into(),
                    },
                    20,
                ))
                .unwrap();
                client_nonce
            } else {
                let SignInStep::WaitingMagicLink { client_nonce, .. } = flow.step().clone() else {
                    panic!("expected waiting magic link for {host_kind:?}");
                };
                client_nonce
            };

            match host_kind {
                HostKind::Native => {
                    let nonce = expected_nonce.as_deref().expect("native nonce");
                    assert!(is_lowercase_uuid_v4(nonce), "invalid UUIDv4: {nonce}");
                }
                HostKind::Web => assert_eq!(expected_nonce, None),
            }
            assert_eq!(port.sent_nonces, vec![expected_nonce.clone()]);
            assert!(matches!(
                flow.step(),
                SignInStep::WaitingMagicLink { client_nonce, .. } if client_nonce == &expected_nonce
            ));
            block_on(flow.complete_magic_link(&mut port, "lin@example.com", "tok".into())).unwrap();
            assert_eq!(port.exchanged_nonces, vec![expected_nonce]);
        }
    }
}
