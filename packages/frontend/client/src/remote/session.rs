use affine_store::{AccountScope, CanonicalOrigin};

use super::RemoteFuture;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoginMethod {
    Password,
    VerificationCode,
    MagicLink,
    OAuth { provider: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoginPreflight {
    pub attempt_id: String,
    pub methods: Vec<LoginMethod>,
}

pub enum CaptchaProof {
    Turnstile { token: String },
    Hashcash { token: String, challenge: String },
}

pub enum LoginExchange {
    Password {
        login: String,
        password: String,
    },
    VerificationCode {
        attempt_id: String,
        code: String,
    },
    MagicLink {
        login: String,
        code: String,
        client_nonce: Option<String>,
    },
    OpenAppCode {
        code: String,
        device_name: Option<String>,
        installation_id: Option<String>,
    },
    OAuth {
        provider: String,
        code: String,
        state: String,
    },
}

pub struct RefreshAttempt {
    pub refresh_attempt_id: String,
    pub credential: RefreshCredential,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionInfo {
    pub id: String,
    pub device_name: Option<String>,
    pub platform: Option<String>,
    pub app_version: Option<String>,
    pub last_seen_at_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    pub current: bool,
}

pub enum RefreshCredential {
    Cookie,
    RefreshToken(String),
}

pub enum SessionCredentials {
    Cookie,
    Tokens {
        access_token: String,
        refresh_token: String,
        access_expires_at_ms: Option<i64>,
    },
}

pub struct SessionGrant {
    pub scope: AccountScope,
    pub session: SessionInfo,
    pub credentials: SessionCredentials,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OAuthStart {
    pub authorization_url: String,
    pub state: String,
}

pub trait SessionPort {
    fn preflight<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        login: &'a str,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight>;

    fn send_verification_code<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        login: &'a str,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String>;

    fn send_magic_link<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        login: &'a str,
        client_nonce: Option<&'a str>,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()>;

    fn start_oauth<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        provider: &'a str,
        redirect_uri: &'a str,
    ) -> RemoteFuture<'a, OAuthStart>;

    fn exchange<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant>;

    /// Retry a lost response with the same attempt ID and credential.
    fn refresh<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        attempt: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant>;

    fn sign_out<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        session_id: &'a str,
    ) -> RemoteFuture<'a, ()>;

    fn revoke_all_sessions<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, ()>;

    fn sessions<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>>;
}
