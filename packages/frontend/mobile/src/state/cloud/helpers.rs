//! Cloud form field types, account/collaborator descriptors, sign-in helpers, and localized
//! error formatting for [`CloudShellState`].

use super::*;

/// Single-line editable text field value + UTF-16 selection/IME state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextFieldState {
    pub text: String,
    pub selection: Range<usize>,
    pub reversed: bool,
    pub preedit: Option<Range<usize>>,
    pub scroll: FieldScroll,
}

impl TextFieldState {
    pub fn set(&mut self, text: impl Into<String>) {
        self.text = text.into();
        let end = self.text.encode_utf16().count();
        self.selection = end..end;
        self.reversed = false;
        self.preedit = None;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.selection = 0..0;
        self.reversed = false;
        self.preedit = None;
        self.scroll = FieldScroll::default();
    }

    pub(crate) fn as_mut(&mut self, text_size: f32) -> TextFieldMut<'_> {
        TextFieldMut {
            text: &mut self.text,
            selection: &mut self.selection,
            reversed: &mut self.reversed,
            preedit: &mut self.preedit,
            text_size,
            scroll: self.scroll,
        }
    }
}

/// Which text field inside cloud auth / server sheets holds input focus.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SignInField {
    #[default]
    Email,
    Password,
    Code,
    Captcha,
    ServerUrl,
}

/// Supported OAuth quick sign-in providers shown at the top of `SignInSheet`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MobileOAuthProvider {
    Google,
    GitHub,
    Apple,
    Oidc,
}

impl MobileOAuthProvider {
    pub const ALL: [Self; 4] = [Self::Google, Self::GitHub, Self::Apple, Self::Oidc];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::GitHub => "github",
            Self::Apple => "apple",
            Self::Oidc => "oidc",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::GitHub => "GitHub",
            Self::Apple => "Apple",
            Self::Oidc => "OIDC",
        }
    }
}

/// Profile and live access state for one configured account on this device.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MobileAccountInfo {
    pub scope: AccountScope,
    pub display_name: String,
    pub email: String,
    pub server_id: String,
    pub plan_label: String,
    pub access: AccountAccess,
}

impl MobileAccountInfo {
    /// Two-letter avatar initials derived from `display_name` or `email`.
    pub fn initials(&self) -> String {
        avatar_initials(if self.display_name.trim().is_empty() {
            &self.email
        } else {
            &self.display_name
        })
    }
}

/// Grouped workspace section rendered in `WorkspaceSelector`.
#[derive(Clone, Debug)]
pub enum WorkspaceSelectorGroup {
    Local {
        workspaces: Vec<usize>,
    },
    Account {
        scope: AccountScope,
        server_id: String,
        server_label: String,
        email: String,
        access: AccountAccess,
        workspaces: Vec<usize>,
    },
}

/// Transient in-memory avatar pill for an online peer collaborator on the open document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollaboratorBadge {
    pub client_id: u64,
    pub name: String,
    pub initials: String,
    pub color: String,
}

/// Concurrent security mutation recorded while `auth` is checked out across `.await`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PendingAuthMutation {
    SessionExpired(AccountScope),
    PermissionRevoked {
        scope: AccountScope,
        workspace_id: Option<String>,
    },
}

impl CloudShellState {
    /// Synchronize transient page collaborators directly from `self.awareness.collaborators()`.
    pub fn refresh_collaborators(&mut self) {
        self.page_collaborators = self
            .awareness
            .collaborators()
            .into_iter()
            .map(|c| {
                let name = if c.payload.user.name.trim().is_empty() {
                    format!("Peer {}", c.client_id)
                } else {
                    c.payload.user.name.trim().to_string()
                };
                CollaboratorBadge {
                    client_id: c.client_id,
                    initials: avatar_initials(&name),
                    name,
                    color: c.payload.color,
                }
            })
            .collect();
    }

    pub fn clear_collaborators(&mut self) {
        self.page_collaborators.clear();
    }

    pub fn apply_awareness_event(
        &mut self,
        peer: &mut dyn DocumentPeer,
        event: &PeerSyncEvent,
        now_ms: i64,
    ) -> affine_client::ClientResult<bool> {
        let changed = self.awareness.on_event(peer, event, now_ms)?;
        if changed {
            self.refresh_collaborators();
        }
        Ok(changed)
    }

    pub fn upsert_collaborator_badge(&mut self, client_id: u64, name: &str, color: &str) {
        let clean = name.trim().to_string();
        let initials = avatar_initials(&clean);
        if let Some(existing) = self
            .page_collaborators
            .iter_mut()
            .find(|c| c.client_id == client_id)
        {
            existing.name = clean;
            existing.initials = initials;
            existing.color = color.to_string();
        } else {
            self.page_collaborators.push(CollaboratorBadge {
                client_id,
                name: clean,
                initials,
                color: color.to_string(),
            });
        }
    }

    pub fn sign_in_step(&self) -> Option<&SignInStep> {
        self.native_sign_in_step
            .as_ref()
            .or_else(|| self.sign_in_flow.as_ref().map(SignInFlow::step))
    }

    /// Remaining seconds for the active verification-code / magic-link resend cooldown.
    pub fn resend_cooldown_secs(&self, now_ms: i64) -> Option<u64> {
        let resend_at = match self.sign_in_step()? {
            SignInStep::EnteringCode { resend_at_ms, .. }
            | SignInStep::WaitingMagicLink { resend_at_ms, .. } => *resend_at_ms,
            _ => return None,
        };
        if now_ms >= resend_at {
            None
        } else {
            Some(((resend_at - now_ms + 999) / 1000) as u64)
        }
    }

    /// Live validation error for the self-hosted URL input, without touching the registry.
    pub fn validate_server_url_error(&self, locale: MobileLocale) -> Option<String> {
        let raw = self.server_url_field.text.trim();
        if raw.is_empty() {
            return None;
        }
        match self.registry.validate_endpoint(raw) {
            Ok(_) => None,
            Err(err) => Some(format_client_error(&err, locale)),
        }
    }
}

pub fn workspace_account_scope(ws: &WorkspaceData) -> Option<AccountScope> {
    if ws.scope.account_id.is_empty()
        || ws.scope.account_id == LOCAL_USER_ID
        || ws.scope.server_endpoint.trim().is_empty()
        || !ws.summary.is_cloud
    {
        return None;
    }
    let origin = CanonicalOrigin::parse(&ws.scope.server_endpoint).ok()?;
    Some(AccountScope {
        origin,
        user_id: ws.scope.account_id.clone(),
    })
}

pub(crate) fn avatar_initials(raw: &str) -> String {
    let mut parts = raw
        .split(|c: char| c.is_whitespace() || matches!(c, '@' | '.' | '_' | '-'))
        .filter(|s| !s.is_empty());
    let first = parts.next().and_then(|s| s.chars().next());
    let second = parts.next().and_then(|s| s.chars().next());
    let mut out = String::new();
    if let Some(c) = first {
        out.extend(c.to_uppercase());
    }
    if let Some(c) = second {
        out.extend(c.to_uppercase());
    }
    if out.is_empty() {
        out.push('?');
    }
    out
}

pub(super) fn short_host_label(url: &str) -> String {
    url.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}

pub(crate) fn format_client_error(err: &ClientError, locale: MobileLocale) -> String {
    let s = locale.strings();
    match err {
        ClientError::SelfHostedForbiddenOnWeb => s.self_hosted_web_forbidden.to_string(),
        ClientError::CleartextServerForbidden(_) => s.server_https_required.to_string(),
        ClientError::DuplicateServerId(_) | ClientError::DuplicateServerUrl(_) => {
            s.server_duplicate_error.to_string()
        }
        ClientError::InvalidServerUrl(_) | ClientError::ServerCredentialsForbidden(_) => {
            s.server_invalid_url_error.to_string()
        }
        ClientError::Remote(RemoteError::UnsupportedServerVersion) => {
            s.server_unsupported_version_error.to_string()
        }
        _ => err.to_string(),
    }
}

pub(crate) fn format_revoke_auth_error(
    err: &AuthError,
    now_ms: i64,
    locale: MobileLocale,
    all_devices: bool,
) -> String {
    if all_devices && matches!(err, AuthError::Remote(RemoteError::SessionExpired)) {
        return match locale {
            MobileLocale::En | MobileLocale::RtlFallback => {
                "Your session has expired. Other devices may still be signed in. Please sign in again and retry."
                    .to_string()
            }
            MobileLocale::ZhHans => {
                "会话已失效，其他设备可能仍在登录，请重新登录后再试。".to_string()
            }
            MobileLocale::Ar => {
                "انتهت صلاحية الجلسة. قد تبقى الأجهزة الأخرى مسجّلة للدخول. يرجى تسجيل الدخول مرة أخرى والمحاولة."
                    .to_string()
            }
        };
    }
    format_auth_error(err, now_ms, locale)
}

pub(crate) fn format_auth_error(err: &AuthError, now_ms: i64, locale: MobileLocale) -> String {
    let s = locale.strings();
    match err {
        AuthError::CooldownActive { retry_at_ms } => {
            let secs = ((*retry_at_ms - now_ms).max(1000) + 999) / 1000;
            s.resend_wait_label(secs as u64)
        }
        AuthError::Remote(RemoteError::UnsupportedServerVersion) => {
            s.server_unsupported_version_error.to_string()
        }
        _ => err.to_string(),
    }
}
