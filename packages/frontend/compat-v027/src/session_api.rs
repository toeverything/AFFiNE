use affine_client::remote::{
    CaptchaProof, LoginExchange, LoginMethod, LoginPreflight, OAuthStart, RefreshAttempt,
    RefreshCredential, RemoteError, RemoteFuture, RemoteResult, SessionCredentials, SessionGrant,
    SessionInfo, SessionPort,
};
use affine_store::{AccountScope, CanonicalOrigin, address::ParsedUrl};
use serde_json::{Value, json};

use crate::{
    api_client::{
        ApiHttpMethod, ApiHttpRequest, ApiRequestContext, AuthSessionExchangeRequest,
        build_auth_session_exchange_request, build_auth_session_refresh_request,
        build_get_auth_session_request, decode_auth_session_value, decode_auth_token_pair_value,
        is_valid_lowercase_uuid,
    },
    blob_api::encode_uri_component,
    client_auth::StoredAuthTokenPair,
    http::{
        CompatV027Adapter, HttpClient, RawHttpTransport, decode_json_value, protocol,
        require_native, rest, wire_error,
    },
    json_decode::{
        as_object, default_bool, opt_string, req_bool, req_object, req_string, req_string_vec,
        val_array,
    },
};

#[derive(Default)]
pub(crate) struct SessionFlow {
    otp: Option<(CanonicalOrigin, String, Option<String>)>,
    oauth: Option<PendingOAuth>,
    password_proof: Option<(CanonicalOrigin, String, CaptchaProof)>,
}

struct PendingOAuth {
    origin: CanonicalOrigin,
    provider: String,
    state: String,
    nonce: String,
}

fn decode_login_reply(body: &[u8]) -> RemoteResult<(String, Option<String>)> {
    let value = decode_json_value(body)?;
    let obj = as_object(&value)?;
    Ok((req_string(obj, "id")?, opt_string(obj, "exchangeCode")?))
}

impl<T> CompatV027Adapter<T> {
    /// Supply a fresh proof before a password exchange if the server requires one.
    pub fn set_password_proof(
        &mut self,
        origin: CanonicalOrigin,
        login: String,
        proof: CaptchaProof,
    ) {
        self.session_flow.password_proof = Some((origin, login, proof));
    }
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    async fn request_login_code(
        &mut self,
        origin: &CanonicalOrigin,
        login: &str,
        nonce: Option<&str>,
        captcha: Option<CaptchaProof>,
    ) -> RemoteResult<String> {
        let mut body = json!({ "email": login });
        if let Some(nonce) = nonce {
            body["client_nonce"] = json!(nonce);
        }
        let mut request = rest(
            &self.context(),
            ApiHttpMethod::Post,
            "/api/auth/sign-in",
            Some(body),
        );
        add_captcha(&mut request, captcha);
        let response = self.checked(origin, request).await?;
        let value = decode_json_value(&response.body)?;
        req_string(as_object(&value)?, "email")
    }

    async fn native_exchange(
        &mut self,
        origin: &CanonicalOrigin,
        code: String,
        installation_id: Option<String>,
        device_name: Option<String>,
        expected_user: Option<&str>,
    ) -> RemoteResult<SessionGrant> {
        let HttpClient::Native(native) = &self.client else {
            return Err(RemoteError::PermissionRevoked);
        };
        let installation_id = installation_id.unwrap_or_else(|| native.installation_id.clone());
        if !is_valid_lowercase_uuid(&installation_id) {
            return Err(protocol("Invalid installation ID"));
        }
        let device_name = device_name.or_else(|| native.device_name.clone());
        let request = build_auth_session_exchange_request(
            &self.context(),
            &AuthSessionExchangeRequest {
                code,
                installation_id,
                platform: native.platform.as_str().into(),
                device_name: device_name.clone(),
            },
        )
        .map_err(wire_error)?;
        let response = self.checked(origin, request).await?;
        self.token_grant(origin, &response.body, expected_user, device_name)
            .await
    }

    async fn token_grant(
        &mut self,
        origin: &CanonicalOrigin,
        body: &[u8],
        expected_user: Option<&str>,
        device_name: Option<String>,
    ) -> RemoteResult<SessionGrant> {
        let value = decode_json_value(body)?;
        let wire = decode_auth_token_pair_value(&value)?;
        let pair = StoredAuthTokenPair::from_wire(wire, self.now_ms)
            .map_err(|_| protocol("Invalid session token pair"))?;
        let context = ApiRequestContext::native(Some(pair.access_token.clone()));
        let scope = self.session_scope(origin, &context, expected_user).await?;
        grant_from_pair(scope, pair, device_name)
    }

    async fn session_scope(
        &mut self,
        origin: &CanonicalOrigin,
        context: &ApiRequestContext,
        expected: Option<&str>,
    ) -> RemoteResult<AccountScope> {
        let response = self
            .checked(origin, build_get_auth_session_request(context))
            .await?;
        let value = decode_json_value(&response.body)?;
        let wire = decode_auth_session_value(&value)?;
        let user = wire.user.ok_or(RemoteError::SessionExpired)?;
        if user.id.is_empty() || expected.is_some_and(|id| id != user.id) {
            return Err(RemoteError::SessionExpired);
        }
        Ok(AccountScope {
            origin: origin.clone(),
            user_id: user.id,
        })
    }

    async fn cookie_grant(
        &mut self,
        origin: &CanonicalOrigin,
        expected_user: Option<&str>,
    ) -> RemoteResult<SessionGrant> {
        let scope = self
            .session_scope(origin, &self.context(), expected_user)
            .await?;
        Ok(SessionGrant {
            scope,
            // The web cookie session has no ID in the REST session response.
            session: SessionInfo {
                id: String::new(),
                device_name: None,
                platform: None,
                app_version: None,
                last_seen_at_ms: None,
                expires_at_ms: None,
                current: true,
            },
            credentials: SessionCredentials::Cookie,
        })
    }

    async fn finish_login(
        &mut self,
        origin: &CanonicalOrigin,
        request: ApiHttpRequest,
    ) -> RemoteResult<SessionGrant> {
        let response = self.checked(origin, request).await?;
        let (id, exchange_code) = decode_login_reply(&response.body)?;
        match &self.client {
            HttpClient::Web { .. } => self.cookie_grant(origin, Some(&id)).await,
            HttpClient::Native(_) => {
                let code = exchange_code.ok_or_else(|| protocol("Missing exchange code"))?;
                self.native_exchange(origin, code, None, None, Some(&id))
                    .await
            }
        }
    }
}

impl<T: RawHttpTransport> SessionPort for CompatV027Adapter<T> {
    fn preflight<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        login: &'a str,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        Box::pin(async move {
            let request = rest(
                &self.context(),
                ApiHttpMethod::Post,
                "/api/auth/preflight",
                Some(json!({ "email": login })),
            );
            let response = self.checked(origin, request).await?;
            let value = decode_json_value(&response.body)?;
            let methods = req_object(as_object(&value)?, "methods")?;
            let password_available = req_bool(req_object(methods, "password")?, "available")?;
            let magic_link_available = req_bool(req_object(methods, "magicLink")?, "available")?;
            let oauth = req_object(methods, "oauth")?;
            let oauth_available = req_bool(oauth, "available")?;
            let oauth_providers = req_string_vec(oauth, "providers")?;
            let mut available = Vec::new();
            if password_available {
                available.push(LoginMethod::Password);
                if let Some(proof) = captcha {
                    self.set_password_proof(origin.clone(), login.to_owned(), proof);
                }
            }
            if magic_link_available {
                available.extend([LoginMethod::VerificationCode, LoginMethod::MagicLink]);
            }
            if oauth_available {
                available.extend(
                    oauth_providers
                        .into_iter()
                        .map(|provider| LoginMethod::OAuth { provider }),
                );
            }
            Ok(LoginPreflight {
                // The legacy server identifies the challenge by email.
                attempt_id: login.into(),
                methods: available,
            })
        })
    }

    fn send_verification_code<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        login: &'a str,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async move {
            let nonce = if matches!(self.client, HttpClient::Native(_)) {
                Some(client_nonce()?)
            } else {
                None
            };
            let email = self
                .request_login_code(origin, login, nonce.as_deref(), captcha)
                .await?;
            self.session_flow.otp = Some((origin.clone(), email.clone(), nonce));
            Ok(email)
        })
    }

    fn send_magic_link<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        login: &'a str,
        client_nonce: Option<&'a str>,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            self.request_login_code(origin, login, client_nonce, captcha)
                .await?;
            Ok(())
        })
    }

    fn start_oauth<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        provider: &'a str,
        redirect_uri: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        Box::pin(async move {
            let nonce = client_nonce()?;
            let provider = oauth_provider(provider)?;
            let client = match self.client {
                HttpClient::Web { .. } => "web",
                HttpClient::Native(_) => "affine",
            };
            let body = json!({
                "provider": provider,
                "redirect_uri": (!redirect_uri.is_empty()).then_some(redirect_uri),
                "client": client,
                "client_nonce": nonce,
            });
            let request = rest(
                &self.context(),
                ApiHttpMethod::Post,
                "/api/oauth/preflight",
                Some(body),
            );
            let response = self.checked(origin, request).await?;
            let reply_val = decode_json_value(&response.body)?;
            let reply_url = req_string(as_object(&reply_val)?, "url")?;
            let url = ParsedUrl::parse(&reply_url).ok_or_else(|| protocol("Invalid OAuth URL"))?;
            if !matches!(url.scheme().as_str(), "http" | "https")
                || url.host().is_none()
                || url.has_credentials()
            {
                return Err(protocol("Invalid OAuth URL"));
            }
            let state = url
                .query_value("state")
                .filter(|value| !value.is_empty())
                .ok_or_else(|| protocol("Missing OAuth state"))?;
            let state = if provider == "Apple" && matches!(self.client, HttpClient::Native(_)) {
                let apple_val = decode_json_value(state.as_bytes())?;
                let state = req_string(as_object(&apple_val)?, "state")?;
                if state.is_empty() {
                    return Err(protocol("Missing OAuth state"));
                }
                state
            } else {
                state
            };
            self.session_flow.oauth = Some(PendingOAuth {
                origin: origin.clone(),
                provider: provider.into(),
                state: state.clone(),
                nonce,
            });
            Ok(OAuthStart {
                authorization_url: reply_url,
                state,
            })
        })
    }

    fn exchange<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(async move {
            let (path, body, proof) = match exchange {
                LoginExchange::Password { login, password } => {
                    let proof = self
                        .session_flow
                        .password_proof
                        .take()
                        .filter(|(bound, email, _)| bound == origin && email == &login)
                        .map(|(_, _, proof)| proof);
                    (
                        "/api/auth/sign-in",
                        json!({ "email": login, "password": password }),
                        proof,
                    )
                }
                LoginExchange::VerificationCode { attempt_id, code } => {
                    let (bound, email, nonce) = self
                        .session_flow
                        .otp
                        .as_ref()
                        .ok_or_else(|| protocol("Unknown verification attempt"))?;
                    if bound != origin || email != &attempt_id {
                        return Err(protocol("Unknown verification attempt"));
                    }
                    (
                        "/api/auth/magic-link",
                        magic_link_body(email, &code, nonce.as_deref()),
                        None,
                    )
                }
                LoginExchange::MagicLink {
                    login,
                    code,
                    client_nonce,
                } => (
                    "/api/auth/magic-link",
                    magic_link_body(&login, &code, client_nonce.as_deref()),
                    None,
                ),
                LoginExchange::OpenAppCode {
                    code,
                    device_name,
                    installation_id,
                } => {
                    if matches!(self.client, HttpClient::Native(_)) {
                        let request = rest(
                            &self.context(),
                            ApiHttpMethod::Post,
                            "/api/auth/open-app/sign-in",
                            Some(json!({ "code": code })),
                        );
                        let response = self.checked(origin, request).await?;
                        let (id, exchange_code) = decode_login_reply(&response.body)?;
                        let exchange =
                            exchange_code.ok_or_else(|| protocol("Missing exchange code"))?;
                        return self
                            .native_exchange(
                                origin,
                                exchange,
                                installation_id,
                                device_name,
                                Some(&id),
                            )
                            .await;
                    }
                    ("/api/auth/open-app/sign-in", json!({ "code": code }), None)
                }
                LoginExchange::OAuth {
                    provider,
                    code,
                    state,
                } => {
                    let provider = oauth_provider(&provider)?;
                    let pending = self
                        .session_flow
                        .oauth
                        .as_ref()
                        .ok_or_else(|| protocol("Unknown OAuth state"))?;
                    if &pending.origin != origin
                        || pending.provider != provider
                        || pending.state != state
                    {
                        return Err(protocol("Unknown OAuth state"));
                    }
                    let body =
                        json!({ "code": code, "state": state, "client_nonce": pending.nonce });
                    let request = rest(
                        &self.context(),
                        ApiHttpMethod::Post,
                        "/api/oauth/callback",
                        Some(body),
                    );
                    let grant =
                        if provider == "Apple" && matches!(self.client, HttpClient::Web { .. }) {
                            let response = self.send(origin, request).await?;
                            if response.status != 302 {
                                crate::http::check_status(&response, self.now_ms)?;
                                return Err(protocol("Invalid Apple callback response"));
                            }
                            self.cookie_grant(origin, None).await?
                        } else {
                            self.finish_login(origin, request).await?
                        };
                    self.session_flow.oauth = None;
                    return Ok(grant);
                }
            };
            let mut request = rest(&self.context(), ApiHttpMethod::Post, path, Some(body));
            add_captcha(&mut request, proof);
            let grant = self.finish_login(origin, request).await?;
            if path == "/api/auth/magic-link" {
                self.session_flow.otp = None;
            }
            Ok(grant)
        })
    }

    fn refresh<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        attempt: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        Box::pin(async move {
            let ctx = self.context();
            match attempt.credential {
                RefreshCredential::Cookie if matches!(self.client, HttpClient::Web { .. }) => {
                    self.cookie_grant(&scope.origin, Some(&scope.user_id)).await
                }
                RefreshCredential::Cookie => Err(RemoteError::SessionExpired),
                RefreshCredential::RefreshToken(token) => {
                    require_native(&ctx)?;
                    let request = build_auth_session_refresh_request(
                        &ctx,
                        &token,
                        Some(&attempt.refresh_attempt_id),
                    )
                    .map_err(wire_error)?;
                    let response = self.checked(&scope.origin, request).await?;
                    self.token_grant(&scope.origin, &response.body, Some(&scope.user_id), None)
                        .await
                }
            }
        })
    }

    fn sign_out<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        session_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request = if session_id.is_empty() && matches!(self.client, HttpClient::Web { .. })
            {
                rest(
                    &ctx,
                    ApiHttpMethod::Post,
                    format!(
                        "/api/auth/sign-out?user_id={}",
                        encode_uri_component(&scope.user_id)
                    ),
                    None,
                )
            } else if session_id.is_empty() {
                rest(&ctx, ApiHttpMethod::Post, "/api/auth/sign-out", None)
            } else if is_valid_lowercase_uuid(session_id) {
                rest(
                    &ctx,
                    ApiHttpMethod::Delete,
                    format!("/api/auth/sessions/{session_id}"),
                    None,
                )
            } else {
                return Err(protocol("Invalid session ID"));
            };
            self.checked(&scope.origin, request).await?;
            Ok(())
        })
    }

    fn revoke_all_sessions<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            let request = rest(
                &self.scoped_context(scope)?,
                ApiHttpMethod::Post,
                "/api/auth/sessions/revoke-all",
                None,
            );
            self.checked(&scope.origin, request).await?;
            Ok(())
        })
    }

    fn sessions<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(async move {
            let request = rest(
                &self.scoped_context(scope)?,
                ApiHttpMethod::Get,
                "/api/auth/sessions",
                None,
            );
            let response = self.checked(&scope.origin, request).await?;
            let body = decode_json_value(&response.body)?;
            val_array(&body)?
                .iter()
                .map(|item| {
                    let obj = as_object(item)?;
                    let id = req_string(obj, "id")?;
                    let platform = opt_string(obj, "platform")?;
                    let device_name = opt_string(obj, "deviceName")?;
                    let app_version = opt_string(obj, "appVersion")?;
                    let last_seen_at = opt_string(obj, "lastSeenAt")?;
                    let current = default_bool(obj, "current")?;
                    let absolute_expires_at = opt_string(obj, "absoluteExpiresAt")?;
                    let idle_expires_at = opt_string(obj, "idleExpiresAt")?;
                    let expires_at_ms = match (
                        parse_time(non_blank_str(absolute_expires_at.as_deref()))?,
                        parse_time(non_blank_str(idle_expires_at.as_deref()))?,
                    ) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                    let last_seen_at_ms = parse_time(non_blank_str(last_seen_at.as_deref()))?;
                    Ok(SessionInfo {
                        id,
                        device_name: non_blank(device_name),
                        platform: non_blank(platform),
                        app_version: non_blank(app_version),
                        last_seen_at_ms,
                        expires_at_ms,
                        current,
                    })
                })
                .collect()
        })
    }
}

/// Make the client nonce of one OAuth start or native code request.
/// The server accepts the callback or code only with the same nonce.
fn client_nonce() -> RemoteResult<String> {
    affine_client::random_uuid_v4()
        .map_err(|err| protocol(&format!("Cannot make a client nonce: {err}")))
}

fn oauth_provider(provider: &str) -> RemoteResult<&'static str> {
    ["Google", "GitHub", "Apple", "OIDC"]
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(provider))
        .ok_or_else(|| protocol("Unknown OAuth provider"))
}

fn add_captcha(request: &mut ApiHttpRequest, proof: Option<CaptchaProof>) {
    let (provider, token) = match proof {
        Some(CaptchaProof::Turnstile { token }) => ("turnstile", token),
        Some(CaptchaProof::Hashcash { token, challenge }) => {
            request
                .headers
                .push(("x-captcha-challenge".into(), challenge));
            ("hashcash", token)
        }
        None => return,
    };
    request.headers.extend([
        ("x-captcha-provider".into(), provider.into()),
        ("x-captcha-token".into(), token),
    ]);
}

fn magic_link_body(email: &str, token: &str, nonce: Option<&str>) -> Value {
    let mut body = json!({ "email": email, "token": token });
    if let Some(nonce) = nonce {
        body["client_nonce"] = json!(nonce);
    }
    body
}

fn non_blank(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn non_blank_str(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn parse_time(value: Option<&str>) -> RemoteResult<Option<i64>> {
    value
        .map(|text| {
            chrono::DateTime::parse_from_rfc3339(text)
                .map(|t| t.timestamp_millis())
                .map_err(|_| protocol("Invalid session expiration"))
        })
        .transpose()
}

pub(crate) fn grant_from_pair(
    scope: AccountScope,
    pair: StoredAuthTokenPair,
    device_name: Option<String>,
) -> RemoteResult<SessionGrant> {
    let expires_at_ms = parse_time(
        pair.session
            .as_ref()
            .and_then(|meta| meta.absolute_expires_at.as_deref()),
    )?;
    let id = pair.session.map_or_else(String::new, |meta| meta.id);
    Ok(SessionGrant {
        scope,
        session: SessionInfo {
            id,
            device_name: non_blank(device_name),
            platform: None,
            app_version: None,
            last_seen_at_ms: None,
            expires_at_ms,
            current: true,
        },
        credentials: SessionCredentials::Tokens {
            access_token: pair.access_token,
            refresh_token: pair.refresh_token,
            access_expires_at_ms: Some(pair.access_expires_at),
        },
    })
}
