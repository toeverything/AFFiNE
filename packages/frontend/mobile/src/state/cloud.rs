//! Mobile cloud authentication, multi-server registry, workspace cloud migration,
//! account lifecycle guards (`ReauthRequired`, `VaultLocked`, 3-choice `SignOutGuard`,
//! `AccountAccess::Sealed`), and transient `AwarenessBridge` collaborator badges.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Future, ready},
    ops::Range,
    pin::Pin,
};

use affine_client::{
    AccountAccess, AuthCoordinator, AuthError, ClientError, CredentialVault,
    DEFAULT_CLOUD_SERVER_ID, EnableCloud, PlatformKind, ServerEntry, ServerRegistry, SignInFlow,
    SignInStep, SignOutGuard,
    enable_cloud::{EnableCloudSnapshot, TargetView},
    remote::{
        BlobPort, CatalogPort, CommentsPort, DocHistoryPort, DocPublicationPort, DocumentPeer,
        NotificationsPort, RemoteError, ServerProbePort, SessionInfo, SessionPort,
        WorkspaceMembersPort,
    },
    space_sync::AwarenessBridge,
};
use affine_store::{AccountScope, CanonicalOrigin, LOCAL_USER_ID, PeerSyncEvent};

use super::{
    FieldScroll, MobileSheet, TextFieldMut, WorkspaceData, cloud_devices::PendingDeviceRevoke,
};
use crate::strings::MobileLocale;

pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// Optional platform/test host port bundle driving cloud auth, server probe, and EnableCloud.
pub trait MobileCloudHost: Send {
    fn session_port(&mut self) -> Option<&mut dyn SessionPort> {
        None
    }
    fn account_sessions<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> HostFuture<'a, Result<Vec<SessionInfo>, RemoteError>> {
        Box::pin(async move {
            self.session_port()
                .ok_or(RemoteError::TransientNetwork)?
                .sessions(scope)
                .await
        })
    }
    fn revoke_account_session<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        session_id: &'a str,
    ) -> HostFuture<'a, Result<(), RemoteError>> {
        Box::pin(async move {
            self.session_port()
                .ok_or(RemoteError::TransientNetwork)?
                .sign_out(scope, session_id)
                .await
        })
    }
    fn probe_port(&mut self) -> Option<&mut dyn ServerProbePort> {
        None
    }
    fn catalog_port(&mut self) -> Option<&mut dyn CatalogPort> {
        None
    }
    fn session_and_vault(&mut self) -> Option<(&mut dyn SessionPort, &mut dyn CredentialVault)> {
        None
    }
    /// Ports driving `Copying` / `CatchingUp` / `Switching` once the cloud workspace exists.
    fn migration_ports(&mut self) -> Option<(&mut dyn DocumentPeer, &mut dyn BlobPort)> {
        None
    }
    /// Advance transport / await acks and read back the target workspace view for `try_commit`.
    fn drive_migration_target<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _remote_workspace_id: &'a str,
    ) -> HostFuture<'a, Result<TargetView, String>> {
        Box::pin(ready(Err(
            "Cloud migration target driver is not configured on host.".to_string(),
        )))
    }
    fn on_oauth_authorize(&mut self, _provider: &str, _url: &str) {}
    /// Members, invitations, and invitation links of cloud workspaces.
    fn members_port(&mut self) -> Option<&mut dyn WorkspaceMembersPort> {
        None
    }
    /// Publication of cloud documents.
    fn publication_port(&mut self) -> Option<&mut dyn DocPublicationPort> {
        None
    }
    /// History of cloud documents.
    fn history_port(&mut self) -> Option<&mut dyn DocHistoryPort> {
        None
    }
    /// Comments of cloud documents.
    fn comments_port(&mut self) -> Option<&mut dyn CommentsPort> {
        None
    }
    /// The notification inbox of a cloud account.
    fn notifications_port(&mut self) -> Option<&mut dyn NotificationsPort> {
        None
    }
    /// Durably persist `EnableCloudSnapshot` before `create_remote` sends any create request.
    fn persist_enable_cloud_snapshot<'a>(
        &'a mut self,
        _snapshot: &'a EnableCloudSnapshot,
    ) -> HostFuture<'a, Result<(), String>> {
        Box::pin(ready(Err(
            "EnableCloud snapshot persistence is not configured on host.".to_string(),
        )))
    }
    /// Durably persist decoupled offline local copies before ending a `SavingLocalCopy` session.
    fn persist_local_copy<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _copies: &'a [WorkspaceData],
    ) -> HostFuture<'a, Result<(), String>> {
        Box::pin(ready(Err(
            "Local copy persistence is not configured on host.".to_string(),
        )))
    }
}

/// Release channel of a mobile build. It selects the official cloud server.
pub use affine_client::BuildChannel as MobileReleaseChannel;
/// Official cloud server of `(platform, channel)`.
pub use affine_client::official_cloud_base_url as official_cloud_url;
/// Server version gate of self-hosted additions and pre-login probes (`>= 0.27.5`).
pub use affine_client::remote::is_supported_server_version;

/// Font size for `SignInSheet` and `AddServer` single-line fields.
pub(crate) const CLOUD_FIELD_TEXT_SIZE: f32 = 14.0;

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

/// Cloud authentication, multi-server, migration, and collaboration state for `MobileAppState`.
pub struct CloudShellState {
    pub registry: ServerRegistry,
    pub release_channel: MobileReleaseChannel,
    pub server_versions: BTreeMap<String, String>,
    pub auth: AuthCoordinator,
    pub auth_in_flight: bool,
    pub pending_auth_mutations: Vec<PendingAuthMutation>,
    pub shadow_sealed: BTreeSet<(AccountScope, Option<String>)>,
    pub accounts: BTreeMap<AccountScope, MobileAccountInfo>,
    pub active_sessions: BTreeMap<AccountScope, Vec<SessionInfo>>,
    pub device_revoke_supported: bool,
    pub pending_device_revoke: Option<PendingDeviceRevoke>,
    pub active_account: Option<AccountScope>,
    pub selected_server_id: String,
    pub native_sign_in_step: Option<SignInStep>,
    pub native_sign_in_busy: bool,
    pub sign_in_flow: Option<SignInFlow>,
    pub(crate) sign_in_session_gen: u64,
    pub sign_in_focused_field: SignInField,
    pub sign_in_password_visible: bool,
    pub email_field: TextFieldState,
    pub password_field: TextFieldState,
    pub code_field: TextFieldState,
    pub captcha_field: TextFieldState,
    pub server_url_field: TextFieldState,
    pub sign_in_error: Option<String>,
    pub add_server_error: Option<String>,
    pub sign_out_error: Option<String>,
    pub sign_in_return_sheet: Option<MobileSheet>,
    pub pending_enable_cloud_ws_id: Option<String>,
    pub local_write_fenced_ws_id: Option<String>,
    pub enable_cloud_cancel_requested: bool,
    pub enable_cloud: Option<EnableCloud>,
    pub enable_cloud_snapshot: Option<EnableCloudSnapshot>,
    pub enable_cloud_candidates: Vec<String>,
    pub enable_cloud_candidate_labels: BTreeMap<String, String>,
    pub enable_cloud_selected_candidate: Option<String>,
    pub enable_cloud_error: Option<String>,
    pub pending_sign_out_scope: Option<AccountScope>,
    pub pending_sign_out_guard: Option<SignOutGuard>,
    pub awareness: AwarenessBridge,
    pub page_collaborators: Vec<CollaboratorBadge>,
    pub sealed_notice: Option<String>,
    pub cloud_request_in_flight: bool,
    pub cloud_request_generation: u64,
    pub active_cloud_request_gen: Option<u64>,
}

impl Default for CloudShellState {
    fn default() -> Self {
        Self::new(PlatformKind::Ios)
    }
}

impl CloudShellState {
    pub fn new(platform: PlatformKind) -> Self {
        Self::new_with_channel(platform, MobileReleaseChannel::Stable)
    }

    pub fn new_with_channel(platform: PlatformKind, channel: MobileReleaseChannel) -> Self {
        Self {
            registry: ServerRegistry::for_channel(platform, channel),
            release_channel: channel,
            server_versions: BTreeMap::new(),
            auth: AuthCoordinator::new(),
            auth_in_flight: false,
            pending_auth_mutations: Vec::new(),
            shadow_sealed: BTreeSet::new(),
            accounts: BTreeMap::new(),
            active_sessions: BTreeMap::new(),
            device_revoke_supported: false,
            pending_device_revoke: None,
            active_account: None,
            selected_server_id: DEFAULT_CLOUD_SERVER_ID.to_string(),
            native_sign_in_step: None,
            native_sign_in_busy: false,
            sign_in_flow: None,
            sign_in_session_gen: 0,
            sign_in_focused_field: SignInField::Email,
            sign_in_password_visible: false,
            email_field: TextFieldState::default(),
            password_field: TextFieldState::default(),
            code_field: TextFieldState::default(),
            captcha_field: TextFieldState::default(),
            server_url_field: TextFieldState::default(),
            sign_in_error: None,
            add_server_error: None,
            sign_out_error: None,
            sign_in_return_sheet: None,
            pending_enable_cloud_ws_id: None,
            local_write_fenced_ws_id: None,
            enable_cloud_cancel_requested: false,
            enable_cloud: None,
            enable_cloud_snapshot: None,
            enable_cloud_candidates: Vec::new(),
            enable_cloud_candidate_labels: BTreeMap::new(),
            enable_cloud_selected_candidate: None,
            enable_cloud_error: None,
            pending_sign_out_scope: None,
            pending_sign_out_guard: None,
            awareness: AwarenessBridge::new(1),
            page_collaborators: Vec::new(),
            sealed_notice: None,
            cloud_request_in_flight: false,
            cloud_request_generation: 0,
            active_cloud_request_gen: None,
        }
    }

    pub const fn official_cloud_url(&self) -> &'static str {
        official_cloud_url(self.registry.platform(), self.release_channel)
    }

    pub fn begin_cloud_request(&mut self) -> Option<u64> {
        if self.cloud_request_in_flight {
            return None;
        }
        self.cloud_request_generation = self.cloud_request_generation.wrapping_add(1);
        self.cloud_request_in_flight = true;
        self.active_cloud_request_gen = Some(self.cloud_request_generation);
        Some(self.cloud_request_generation)
    }

    pub fn finish_cloud_request(&mut self, req_gen: u64) -> bool {
        if self.active_cloud_request_gen == Some(req_gen) {
            self.active_cloud_request_gen = None;
            self.cloud_request_in_flight = false;
        }
        self.cloud_request_generation == req_gen
    }

    pub fn bump_cloud_generation(&mut self) {
        self.cloud_request_generation = self.cloud_request_generation.wrapping_add(1);
    }

    /// Borrow ownership of `self.auth` across an `.await` while queuing concurrent revocations/expiries.
    pub(crate) fn checkout_auth(&mut self) -> AuthCoordinator {
        self.auth_in_flight = true;
        std::mem::take(&mut self.auth)
    }

    /// Return `auth` after `.await` and replay any security events recorded while it was checked out.
    pub(crate) fn return_auth(&mut self, mut auth: AuthCoordinator) {
        for mutation in self.pending_auth_mutations.drain(..) {
            match mutation {
                PendingAuthMutation::SessionExpired(scope) => {
                    let _ = auth.on_session_expired(&scope);
                }
                PendingAuthMutation::PermissionRevoked {
                    scope,
                    workspace_id,
                } => {
                    let _ = auth.on_permission_revoked(&scope, workspace_id.as_deref());
                }
            }
        }
        self.auth = auth;
        self.auth_in_flight = false;
    }

    pub fn clear_enable_cloud_state(&mut self) {
        self.enable_cloud = None;
        self.enable_cloud_snapshot = None;
        self.enable_cloud_error = None;
        self.enable_cloud_candidates.clear();
        self.enable_cloud_candidate_labels.clear();
        self.enable_cloud_selected_candidate = None;
        self.enable_cloud_cancel_requested = false;
        self.local_write_fenced_ws_id = None;
    }

    pub fn can_add_self_hosted(&self) -> bool {
        self.registry.can_add_self_hosted()
    }

    pub fn is_native_host(&self) -> bool {
        matches!(
            self.registry.platform().host_kind(),
            affine_client::HostKind::Native
        )
    }

    pub fn candidate_display_label(&self, id: &str) -> String {
        let short: String = id.chars().take(12).collect();
        if let Some(name) = self.enable_cloud_candidate_labels.get(id)
            && !name.trim().is_empty()
        {
            return format!("{name} ({short})");
        }
        format!("Workspace ({short})")
    }

    pub fn set_platform(&mut self, platform: PlatformKind) {
        self.set_platform_and_channel(platform, self.release_channel);
    }

    pub fn set_platform_and_channel(
        &mut self,
        platform: PlatformKind,
        channel: MobileReleaseChannel,
    ) {
        let old_selected = self
            .selected_server_entry()
            .map(|e| (e.id.clone(), e.base_url.clone()));
        self.release_channel = channel;
        let mut next = ServerRegistry::for_channel(platform, channel);
        next.preserve_entries_from(self.registry.list());
        self.server_versions.retain(|server_id, _| {
            let Some(old_entry) = self.registry.get(server_id) else {
                return false;
            };
            let Some(new_entry) = next.get(server_id) else {
                return false;
            };
            old_entry.base_url.eq_ignore_ascii_case(&new_entry.base_url)
        });
        self.registry = next;
        if self.registry.get(&self.selected_server_id).is_none() {
            self.selected_server_id = DEFAULT_CLOUD_SERVER_ID.to_string();
        }
        let new_selected = self
            .selected_server_entry()
            .map(|e| (e.id.as_str(), e.base_url.as_str()));
        let selected_changed = match (old_selected.as_ref(), new_selected) {
            (Some((old_id, old_url)), Some((new_id, new_url))) => {
                old_id != new_id || !old_url.eq_ignore_ascii_case(new_url)
            }
            (None, None) => false,
            _ => true,
        };
        if selected_changed {
            self.sign_in_flow = None;
            self.sign_in_error = None;
            self.sign_in_session_gen = self.sign_in_session_gen.wrapping_add(1);
        }
    }

    pub fn record_server_version(&mut self, server_id: &str, version: String) {
        self.server_versions.insert(server_id.to_string(), version);
    }

    pub fn check_selected_server_supported(&self, locale: MobileLocale) -> Result<(), String> {
        let Some(entry) = self.selected_server_entry() else {
            return Ok(());
        };
        let recorded = self
            .server_versions
            .get(&entry.id)
            .map(String::as_str)
            .or_else(|| {
                entry
                    .config
                    .as_ref()
                    .and_then(|v| v.get("version"))
                    .and_then(|v| v.as_str())
            });
        if let Some(ver) = recorded
            && !is_supported_server_version(ver)
        {
            return Err(locale
                .strings()
                .server_unsupported_version_error
                .to_string());
        }
        Ok(())
    }

    pub fn active_account_info(&self) -> Option<&MobileAccountInfo> {
        self.active_account
            .as_ref()
            .and_then(|scope| self.accounts.get(scope))
    }

    /// Any non-sealed account that requires re-authentication (`AccountAccess::ReauthRequired`).
    pub fn first_reauth_account(&self) -> Option<&MobileAccountInfo> {
        if let Some(active) = self.active_account_info()
            && self.effective_access(&active.scope) == AccountAccess::ReauthRequired
        {
            return Some(active);
        }
        self.accounts
            .values()
            .find(|info| self.effective_access(&info.scope) == AccountAccess::ReauthRequired)
    }

    pub fn effective_access(&self, scope: &AccountScope) -> AccountAccess {
        if self.shadow_sealed.contains(&(scope.clone(), None)) {
            return AccountAccess::Sealed;
        }
        if !self.auth_in_flight {
            let coord = self.auth.access(scope);
            if coord == AccountAccess::Sealed {
                return AccountAccess::Sealed;
            }
            if coord != AccountAccess::SignedOut {
                return coord;
            }
        }
        self.accounts
            .get(scope)
            .map_or(AccountAccess::SignedOut, |info| info.access)
    }

    pub fn is_workspace_sealed(&self, scope: &AccountScope, workspace_id: &str) -> bool {
        self.shadow_sealed.contains(&(scope.clone(), None))
            || self
                .shadow_sealed
                .contains(&(scope.clone(), Some(workspace_id.to_string())))
            || self.effective_access(scope) == AccountAccess::Sealed
            || (!self.auth_in_flight
                && self.auth.workspace_access(scope, workspace_id) == AccountAccess::Sealed)
    }

    pub fn selected_server_entry(&self) -> Option<&ServerEntry> {
        self.registry
            .get(&self.selected_server_id)
            .or_else(|| self.registry.list().first())
    }

    pub fn server_label(&self, origin: &CanonicalOrigin, locale: MobileLocale) -> String {
        if let Some(entry) = self
            .registry
            .list()
            .iter()
            .find(|e| CanonicalOrigin::parse(&e.base_url).ok().as_ref() == Some(origin))
        {
            if entry.built_in {
                return locale.strings().official_cloud_name.to_string();
            }
            return short_host_label(&entry.base_url);
        }
        short_host_label(origin.as_str())
    }

    pub fn ensure_sign_in_flow(&mut self) -> Option<&mut SignInFlow> {
        if self.sign_in_flow.is_none() {
            let entry = self.selected_server_entry()?.clone();
            let origin = CanonicalOrigin::parse(&entry.base_url).ok()?;
            self.sign_in_flow = Some(SignInFlow::new(origin, entry.captcha_required()));
        }
        self.sign_in_flow.as_mut()
    }

    pub fn select_server(&mut self, server_id: &str) {
        if self.registry.get(server_id).is_some() && self.selected_server_id != server_id {
            self.selected_server_id = server_id.to_string();
            self.sign_in_session_gen = self.sign_in_session_gen.wrapping_add(1);
            self.sign_in_flow = None;
            self.sign_in_error = None;
            self.sign_in_focused_field = SignInField::Email;
        }
    }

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
        peer: &mut dyn affine_client::remote::DocumentPeer,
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

fn short_host_label(url: &str) -> String {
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
