//! Mobile cloud authentication, multi-server registry, workspace cloud migration,
//! account lifecycle guards (`ReauthRequired`, `VaultLocked`, 3-choice `SignOutGuard`,
//! `AccountAccess::Sealed`), and transient `AwarenessBridge` collaborator badges.

mod helpers;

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
use affine_i18n::Key;
use affine_store::{AccountScope, CanonicalOrigin, LOCAL_USER_ID, PeerSyncEvent};

use super::{
    FieldScroll, MobileSheet, TextFieldMut, WorkspaceData,
    cloud_devices::{PendingDeviceRevoke, PendingSignOutKind, PendingWaitForSyncSignOut},
};
use ui_i18n::Locale;

use helpers::short_host_label;
pub use helpers::{
    CollaboratorBadge, MobileAccountInfo, MobileOAuthProvider, PendingAuthMutation, SignInField,
    TextFieldState, WorkspaceSelectorGroup, workspace_account_scope,
};
pub(crate) use helpers::{
    avatar_initials, format_auth_error, format_client_error, format_revoke_auth_error,
};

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

/// Cloud authentication, multi-server, migration, and collaboration state for `MobileAppState`.
pub struct CloudShellState {
    pub registry: ServerRegistry,
    pub release_channel: MobileReleaseChannel,
    pub server_versions: BTreeMap<String, String>,
    pub auth: AuthCoordinator,
    pub auth_in_flight: bool,
    pub pending_auth_mutations: Vec<PendingAuthMutation>,
    pub shadow_sealed: BTreeSet<(AccountScope, Option<String>)>,
    pub(crate) native_signed_in_scopes: BTreeSet<AccountScope>,
    pub(crate) reauth_required_scopes: BTreeSet<AccountScope>,
    pub(crate) preserved_pending_updates: BTreeMap<(AccountScope, String), usize>,
    pub accounts: BTreeMap<AccountScope, MobileAccountInfo>,
    pub active_sessions: BTreeMap<AccountScope, Vec<SessionInfo>>,
    pub device_revoke_supported: bool,
    pub device_revoke_all_supported: bool,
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
    pub pending_sign_out_kind: PendingSignOutKind,
    pub pending_sign_out_epoch: Option<u64>,
    pub pending_wait_for_sync_sign_out: Option<PendingWaitForSyncSignOut>,
    pub pending_revoke_all_cleanup: BTreeMap<AccountScope, u64>,
    pub(crate) saved_local_copy_cache:
        Option<(AccountScope, Vec<(String, usize, u64)>, Vec<WorkspaceData>)>,
    pub account_session_epochs: BTreeMap<AccountScope, u64>,
    pub next_account_session_epoch: u64,
    pub awareness: AwarenessBridge,
    pub page_collaborators: Vec<CollaboratorBadge>,
    pub sealed_notice: Option<String>,
    /// Newly created cloud workspaces awaiting initial onboarding seed on first session mount:
    /// `(account_scope, workspace_id) -> root_init_v1` (with `meta.name` already set).
    pub(crate) pending_onboarding_workspaces: BTreeMap<(AccountScope, String), Vec<u8>>,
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
            native_signed_in_scopes: BTreeSet::new(),
            reauth_required_scopes: BTreeSet::new(),
            preserved_pending_updates: BTreeMap::new(),
            accounts: BTreeMap::new(),
            active_sessions: BTreeMap::new(),
            device_revoke_supported: false,
            device_revoke_all_supported: false,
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
            pending_sign_out_kind: PendingSignOutKind::SignOut,
            pending_sign_out_epoch: None,
            pending_wait_for_sync_sign_out: None,
            pending_revoke_all_cleanup: BTreeMap::new(),
            saved_local_copy_cache: None,
            account_session_epochs: BTreeMap::new(),
            next_account_session_epoch: 0,
            awareness: AwarenessBridge::new(1),
            page_collaborators: Vec::new(),
            sealed_notice: None,
            pending_onboarding_workspaces: BTreeMap::new(),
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

    pub fn session_epoch_for(&self, scope: &AccountScope) -> Option<u64> {
        if !self.auth_in_flight
            && !self.native_signed_in_scopes.contains(scope)
            && let Some(epoch) = self.auth.session_epoch(scope)
        {
            return Some(epoch);
        }
        self.account_session_epochs.get(scope).copied()
    }

    pub(crate) fn record_account_session_epoch(&mut self, scope: &AccountScope) -> u64 {
        if !self.native_signed_in_scopes.contains(scope)
            && let Some(epoch) = self.auth.session_epoch(scope)
        {
            self.account_session_epochs.insert(scope.clone(), epoch);
            return epoch;
        }
        let floor = self
            .account_session_epochs
            .get(scope)
            .copied()
            .unwrap_or(0)
            .max(self.next_account_session_epoch);
        self.next_account_session_epoch = floor.saturating_add(1);
        let epoch = self.next_account_session_epoch;
        self.account_session_epochs.insert(scope.clone(), epoch);
        epoch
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
                PendingAuthMutation::RestoreAccess(scope) => {
                    let _ = auth.restore_access(&scope, None);
                }
            }
        }
        self.auth = auth;
        self.auth_in_flight = false;
        self.sync_epochs_and_cleanup_from_auth();
    }

    pub(crate) fn sync_epochs_and_cleanup_from_auth(&mut self) {
        if self.auth_in_flight {
            return;
        }
        let scopes: Vec<AccountScope> = self.accounts.keys().cloned().collect();
        self.pending_revoke_all_cleanup.clear();
        for scope in scopes {
            if !self.native_signed_in_scopes.contains(&scope)
                && let Some(epoch) = self.auth.session_epoch(&scope)
            {
                self.account_session_epochs.insert(scope.clone(), epoch);
            }
            if let Some(pending) = self.auth.pending_local_cleanup(&scope) {
                self.pending_revoke_all_cleanup.insert(scope, pending.epoch);
            }
        }
        self.account_session_epochs
            .retain(|scope, _| self.accounts.contains_key(scope));
    }

    pub(crate) fn clear_pending_sign_out_prompt(&mut self) {
        self.pending_sign_out_scope = None;
        self.pending_sign_out_guard = None;
        self.pending_sign_out_kind = PendingSignOutKind::SignOut;
        self.pending_sign_out_epoch = None;
    }

    pub(crate) fn cancel_waiting_sign_out_for_scope(&mut self, scope: &AccountScope) {
        if self
            .pending_wait_for_sync_sign_out
            .as_ref()
            .is_some_and(|w| w.scope == *scope)
        {
            self.pending_wait_for_sync_sign_out = None;
            if !self.auth_in_flight {
                self.auth.cancel_pending_sign_out(scope);
            }
        }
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

    pub fn check_selected_server_supported(&self, locale: Locale) -> Result<(), String> {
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
            return Err(Key::MobileShellServerUnsupportedVersionError
                .t(locale)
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
        if self
            .shadow_sealed
            .iter()
            .any(|(account, workspace)| account == scope && workspace.is_none())
        {
            return AccountAccess::Sealed;
        }
        if !self.auth_in_flight {
            let coord = self.auth.access(scope);
            if coord == AccountAccess::Sealed {
                return AccountAccess::Sealed;
            }
            if coord != AccountAccess::SignedOut
                && !(self.native_signed_in_scopes.contains(scope)
                    && coord == AccountAccess::ReauthRequired)
            {
                return coord;
            }
        }
        self.accounts
            .get(scope)
            .map_or(AccountAccess::SignedOut, |info| info.access)
    }

    pub fn is_workspace_sealed(&self, scope: &AccountScope, workspace_id: &str) -> bool {
        let shadow_sealed = !self.shadow_sealed.is_empty()
            && (self.shadow_sealed.contains(&(scope.clone(), None))
                || self
                    .shadow_sealed
                    .contains(&(scope.clone(), Some(workspace_id.to_string()))));
        shadow_sealed
            || self.effective_access(scope) == AccountAccess::Sealed
            || (!self.auth_in_flight
                && self.auth.workspace_access(scope, workspace_id) == AccountAccess::Sealed)
    }

    pub fn selected_server_entry(&self) -> Option<&ServerEntry> {
        self.registry
            .get(&self.selected_server_id)
            .or_else(|| self.registry.list().first())
    }

    pub fn server_label(&self, origin: &CanonicalOrigin, locale: Locale) -> String {
        if let Some(entry) = self
            .registry
            .list()
            .iter()
            .find(|e| CanonicalOrigin::parse(&e.base_url).ok().as_ref() == Some(origin))
        {
            if entry.built_in {
                return Key::MobileShellOfficialCloudName.t(locale).to_string();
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
}
