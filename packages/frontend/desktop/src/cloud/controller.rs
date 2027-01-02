//! Drive client account operations through host ports.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    future::Future,
    rc::Rc,
};

use affine_client::{
    ClientError, ClientResult, WorkspaceSyncProgress,
    auth::{AccountAccess, AuthCoordinator, AuthEffect, CredentialVault, SignInFlow},
    host::PlatformKind,
    remote::{
        CaptchaProof, RemoteError, RemoteWorkspace, ServerProbe, ensure_supported_server_version,
    },
    server::{ServerEntry, ServerRegistry},
};
use affine_store::{AccountScope, CanonicalOrigin};

use super::{
    DesktopCloudAccount, DesktopCloudServices, DesktopCloudState, DesktopCloudWorkspace,
    DesktopMigration, DesktopReleaseChannel, PendingWriteSnapshot, account_ops::services_mut,
};

/// Host work that applies account changes to storage and the running transports.
pub trait DesktopCloudHost {
    /// The account that the browser cookie of the page names. Only Web Desktop has one.
    fn web_cookie_scope(&self) -> Option<AccountScope> {
        None
    }

    /// Advance the replicas of the mounted cloud workspaces. `visible` names the bound
    /// workspace and its shown documents. A replica that `sends` refuses keeps its local writes
    /// and refreshes, connects, sends, and takes nothing in this tick. Return the account errors
    /// that the replicas met.
    fn tick_web_workspace(
        &mut self,
        _visible: Option<(&AccountScope, &str, &[String])>,
        _sends: &dyn Fn(&AccountScope, &str) -> bool,
        _now_ms: i64,
    ) -> Vec<(AccountScope, Option<String>, RemoteError)> {
        Vec::new()
    }

    /// Visit the latest progress from each mounted replica, without reading its session.
    fn visit_workspace_sync_progress(
        &self,
        _visit: &mut dyn FnMut(&AccountScope, &str, WorkspaceSyncProgress),
    ) {
    }

    #[cfg(target_arch = "wasm32")]
    fn web_workspace_storage_failed(&self) -> bool {
        false
    }

    /// Close the replica of a workspace that the account left.
    fn close_web_workspace(&mut self, _scope: &AccountScope, _id: &str) {}

    #[cfg(target_arch = "wasm32")]
    fn take_web_sign_out_copies(&mut self) -> Vec<super::web::WebSignOutCopy> {
        Vec::new()
    }

    fn apply_account_effect<'a>(
        &'a mut self,
        effect: AuthEffect,
        now_ms: i64,
    ) -> affine_client::enable_cloud::SourceFuture<'a, ()>;

    /// Count unsynced documents and blobs across all workspaces of this account.
    fn pending_changes<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> affine_client::enable_cloud::SourceFuture<'a, usize>;

    /// Monotonic write/snapshot state across all documents, editor queues, and pending blobs of
    /// `scope` so concurrent acks and new writes cannot alias to the same pending count.
    fn pending_write_snapshot<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> affine_client::enable_cloud::SourceFuture<'a, PendingWriteSnapshot> {
        Box::pin(async move {
            Ok(PendingWriteSnapshot {
                pending_count: self.pending_changes(scope).await?,
                ..PendingWriteSnapshot::default()
            })
        })
    }

    fn open_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> affine_client::enable_cloud::SourceFuture<'a, super::DesktopCloudWorkspace>;

    fn prepare_migration<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        local_workspace_id: &'a str,
        name: &'a str,
    ) -> affine_client::enable_cloud::SourceFuture<'a, DesktopMigration>;

    fn oauth_redirect_uri(&mut self) -> affine_client::enable_cloud::SourceFuture<'_, String>;

    fn open_authorization_url<'a>(
        &'a mut self,
        url: &'a str,
        expected_state: &'a str,
    ) -> affine_client::enable_cloud::SourceFuture<'a, ()>;
}

pub enum DesktopSignInAction {
    Email(String),
    Password(String),
    PasswordPage,
    Code(String),
    SendCode,
    MagicLink,
    Captcha(CaptchaProof),
    OAuth(String),
    OAuthCallback { code: String, state: String },
    MagicLinkCallback { email: String, code: String },
}

pub struct DesktopCloud {
    pub(crate) registry: ServerRegistry,
    pub(super) services: Rc<RefCell<Box<dyn DesktopCloudServices>>>,
    pub(super) vault: Box<dyn CredentialVault>,
    pub(super) host: Box<dyn DesktopCloudHost>,
    pub(super) coordinator: AuthCoordinator,
    pub(super) flow: Option<SignInFlow>,
    pub(crate) migration: Option<DesktopMigration>,
    pub(super) required_scope: Option<AccountScope>,
    pub(super) accounts: std::collections::BTreeMap<AccountScope, DesktopCloudAccount>,
    // A server can require a captcha before it sends a code or link.
    pub(super) checked_flow: bool,
    pub(crate) notice: Option<String>,
    pub(super) committed_workspace: Option<affine_client::enable_cloud::SwitchCommit>,
    pub(super) billing: Option<Box<dyn affine_client::remote::BillingPort>>,
    pub(super) license: Option<Box<dyn affine_client::remote::LicensePort>>,
    /// The server administration ports, until the shell takes them.
    pub(crate) admin: Option<crate::admin_modal::AdminPorts>,
    /// The account whose session the session endpoint answered during the current account
    /// operation.
    pub(super) web_session_answered: Option<AccountScope>,
    /// The session check that the shell sends a minute later: the start got no answer, or the
    /// server refused a catalog read of an account whose cookie session stayed live.
    pub(super) web_session_retry: Option<super::web_session::WebSessionSource>,
    /// The record port and the link of the start, until the shell takes them.
    pub(super) restore_request: Option<super::last_workspace::RestoreRequest>,
    /// The accounts whose workspace list the server answered.
    loaded_catalogs: std::collections::BTreeSet<AccountScope>,
    /// Accounts and workspaces sealed by remote errors, retained across `publish` even when
    /// absent from the current catalog.
    sealed_accounts: BTreeSet<AccountScope>,
    sealed_workspaces: BTreeSet<(AccountScope, String)>,
    pub(super) server_features_used: Rc<Cell<bool>>,
    feature_probe_pending: Cell<bool>,
    pub(super) probed_origins: Rc<RefCell<BTreeSet<CanonicalOrigin>>>,
}

impl DesktopCloud {
    pub fn new(
        platform: PlatformKind,
        official_origin: CanonicalOrigin,
        services: Box<dyn DesktopCloudServices>,
        vault: Box<dyn CredentialVault>,
        host: Box<dyn DesktopCloudHost>,
    ) -> Self {
        Self {
            registry: ServerRegistry::new(platform, official_origin.to_string()),
            services: Rc::new(RefCell::new(services)),
            vault,
            host,
            coordinator: AuthCoordinator::new(),
            flow: None,
            migration: None,
            required_scope: None,
            accounts: Default::default(),
            checked_flow: false,
            committed_workspace: None,
            notice: None,
            billing: None,
            license: None,
            admin: None,
            web_session_answered: None,
            web_session_retry: None,
            restore_request: None,
            loaded_catalogs: Default::default(),
            sealed_accounts: Default::default(),
            sealed_workspaces: Default::default(),
            server_features_used: Rc::default(),
            feature_probe_pending: Cell::default(),
            probed_origins: Rc::default(),
        }
    }

    pub fn for_release(
        platform: PlatformKind,
        channel: DesktopReleaseChannel,
        web_origin: Option<CanonicalOrigin>,
        services: Box<dyn DesktopCloudServices>,
        vault: Box<dyn CredentialVault>,
        host: Box<dyn DesktopCloudHost>,
    ) -> anyhow::Result<Self> {
        Ok(Self::new(
            platform,
            channel.origin(platform, web_origin)?,
            services,
            vault,
            host,
        ))
    }

    pub(crate) fn publish(&self, state: &mut DesktopCloudState) {
        state.restored_features_pending |= self.feature_probe_pending.replace(false);
        state.native = self.registry.can_add_self_hosted();
        state.cookie_sessions = self.registry.platform() == PlatformKind::Web;
        state.servers = self.registry.list().to_vec();
        state.has_billing_port = self.billing.is_some();
        state.has_license_port = self.license.is_some();
        state.accounts.clone_from(&self.accounts);
        state.loaded_catalogs = (self.loaded_catalogs.iter())
            .filter(|scope| self.accounts.contains_key(*scope))
            .cloned()
            .collect();
        let visible = self.coordinator.visible_accounts();
        let sealed_accounts = self
            .sealed_accounts
            .iter()
            .filter(|scope| self.coordinator.access(scope) == AccountAccess::Sealed)
            .cloned();
        state.access = affine_client::collect_btree_map(
            visible
                .iter()
                .cloned()
                .chain(self.accounts.keys().cloned())
                .chain(state.binding.iter().map(|binding| binding.scope.clone()))
                .chain(sealed_accounts)
                .map(|scope| {
                    let access = self.coordinator.access(&scope);
                    (scope, access)
                }),
        );
        state.auth_generations =
            affine_client::collect_btree_map(state.access.keys().filter_map(|scope| {
                self.coordinator
                    .generation(scope)
                    .map(|generation| (scope.clone(), generation))
            }));
        state.session_epochs = affine_client::collect_btree_map(
            (state.access.keys())
                .filter_map(|scope| Some((scope.clone(), self.coordinator.session_epoch(scope)?))),
        );
        self.publish_account_security(state);
        let access = &state.access;
        (state.billing).retain_active(|scope| access.get(scope) == Some(&AccountAccess::Active));
        let sealed_workspaces = self
            .sealed_workspaces
            .iter()
            .cloned()
            .chain(
                state
                    .binding
                    .iter()
                    .map(|binding| (binding.scope.clone(), binding.remote_id.clone())),
            )
            .chain(state.mounted_keys.keys().cloned())
            .filter(|(scope, id)| {
                self.coordinator.workspace_access(scope, id) == AccountAccess::Sealed
            })
            .map(|key| (key, AccountAccess::Sealed));
        state.workspace_access = affine_client::collect_btree_map(
            self.accounts
                .iter()
                .flat_map(|(scope, account)| {
                    account.workspaces.iter().map(|workspace| {
                        let access = self.coordinator.workspace_access(scope, &workspace.id);
                        ((scope.clone(), workspace.id.clone()), access)
                    })
                })
                .chain(sealed_workspaces),
        );
        // A cookie names one account of the page: an account that syncs takes over from one
        // whose session ended.
        let active =
            |scope: &&AccountScope| self.coordinator.access(scope) == AccountAccess::Active;
        let replaced = |scope: &AccountScope| {
            state.cookie_sessions && !active(&scope) && visible.iter().any(|v| active(&v))
        };
        if state
            .active_scope
            .as_ref()
            .is_none_or(|scope| !visible.contains(scope) || replaced(scope))
        {
            state.active_scope = (visible.iter())
                .find(|scope| state.cookie_sessions && active(scope))
                .or(visible.first())
                .cloned();
        }
        state.migration_phase = self.migration.as_ref().map(|move_| move_.phase().clone());
        state.migration_candidates = self
            .migration
            .as_ref()
            .map_or_else(Vec::new, DesktopMigration::candidates);
        state.migration_cancel = self
            .migration
            .as_ref()
            .is_some_and(DesktopMigration::requires_cancel);
    }

    pub async fn restore(&mut self, now_ms: i64) -> anyhow::Result<()> {
        let effects = self.coordinator.restore(self.vault.as_mut()).await?;
        let effects = self.web_restore_effects(effects).await;
        for effect in effects {
            let scope = match &effect {
                AuthEffect::ResumeSync { scope, .. }
                | AuthEffect::StopSync { scope, .. }
                | AuthEffect::Seal { scope, .. }
                | AuthEffect::SaveLocalCopy { scope }
                | AuthEffect::DiscardUnsynced { scope } => scope.clone(),
            };
            if let Err(error) = self.host.apply_account_effect(effect, now_ms).await {
                self.notice.get_or_insert_with(|| {
                    format!(
                        "Cannot restore sync for {} on {}. {error}",
                        scope.user_id, scope.origin
                    )
                });
            }
        }
        let startup = super::web_session::WebSessionSource::Startup;
        self.reload_catalogs(now_ms, startup).await;
        Ok(())
    }

    pub(super) async fn reload_catalogs(
        &mut self,
        now_ms: i64,
        source: super::web_session::WebSessionSource,
    ) {
        if !self.revalidate_web_session(now_ms, None, source).await {
            return;
        }
        for scope in self.coordinator.visible_accounts() {
            if self.coordinator.access(&scope) != AccountAccess::Active {
                continue;
            }
            match self.load_catalog(&scope).await {
                Ok(()) => {}
                Err(
                    error @ (RemoteError::SessionExpired
                    | RemoteError::PermissionRevoked
                    | RemoteError::AccountDeleted),
                ) => {
                    if let Err(error) = self.on_remote_error(&scope, None, error, now_ms).await {
                        self.notice.get_or_insert_with(|| error.to_string());
                    }
                }
                Err(error) => {
                    self.notice.get_or_insert_with(|| error.to_string());
                }
            }
        }
    }

    // The shell cancels this read before another operation needs the port.
    #[allow(clippy::await_holding_refcell_ref)]
    pub(super) fn restored_feature_probe(
        &self,
    ) -> Option<impl Future<Output = Option<ServerRegistry>> + use<>> {
        let probed = self.probed_origins.borrow();
        let origins: BTreeSet<_> = self
            .coordinator
            .visible_accounts()
            .into_iter()
            .filter(|scope| {
                self.coordinator.access(scope) == AccountAccess::Active
                    && !probed.contains(&scope.origin)
            })
            .map(|scope| scope.origin)
            .collect();
        let targets: Vec<_> = origins
            .into_iter()
            .filter_map(|origin| {
                let entry = self.registry.get_by_origin(&origin)?;
                Some((origin, entry.id.clone()))
            })
            .collect();
        if targets.is_empty() {
            return None;
        }
        let mut registry = self.registry.clone();
        let services = self.services.clone();
        let probed = self.probed_origins.clone();
        Some(async move {
            let mut port = services.borrow_mut();
            let mut changed = false;
            let mut terminal = Vec::new();
            for (origin, id) in targets {
                changed |= match port.probe(&origin).await {
                    Ok(probe) => registry.record_feature_probe(&id, &origin, &probe),
                    Err(RemoteError::UnsupportedServerVersion) => {
                        registry.record_unsupported_probe(&id, &origin, "")
                    }
                    Err(_) => continue,
                };
                terminal.push(origin);
            }
            probed.borrow_mut().extend(terminal);
            changed.then_some(registry)
        })
    }

    // The shell cancels this future before it uses the port for other requests.
    #[allow(clippy::await_holding_refcell_ref)]
    pub(super) fn provider_probe(
        &self,
        origin: &CanonicalOrigin,
    ) -> Option<impl Future<Output = ServerRegistry> + use<>> {
        let server = self.server_entry(origin).ok().filter(|entry| {
            entry.config.as_ref().is_none_or(|config| {
                entry.captcha_required.is_none()
                    && config.as_object().is_some_and(|fields| {
                        fields.contains_key("features")
                            && fields
                                .keys()
                                .all(|key| matches!(key.as_str(), "features" | "version"))
                    })
            })
        })?;
        let id = server.id.clone();
        let mut registry = self.registry.clone();
        let services = self.services.clone();
        Some(async move {
            let mut port = services.borrow_mut();
            let _ = registry.refresh_server_config(port.as_mut(), &id).await;
            registry
        })
    }

    pub(crate) async fn probe_server(
        &mut self,
        origin: &CanonicalOrigin,
    ) -> anyhow::Result<ServerProbe> {
        let probe = services_mut(&mut self.services)?.probe(origin).await?;
        ensure_supported_server_version(&probe.version)?;
        Ok(probe)
    }

    pub(crate) fn register_server(
        &mut self,
        origin: &CanonicalOrigin,
        probe: ServerProbe,
    ) -> ClientResult<()> {
        self.registry
            .add_probed_self_hosted_server(origin.to_string(), origin.as_str(), &probe)?;
        Ok(())
    }
    pub(super) fn server_entry(&self, origin: &CanonicalOrigin) -> ClientResult<&ServerEntry> {
        self.registry
            .get_by_origin(origin)
            .ok_or_else(|| ClientError::ServerNotFound(origin.to_string()))
    }

    pub(super) async fn load_catalog(&mut self, scope: &AccountScope) -> Result<(), RemoteError> {
        if self.registry.get_by_origin(&scope.origin).is_none() {
            let _ = self.registry.add_self_hosted_server(
                scope.origin.to_string(),
                scope.origin.as_str(),
                None,
            );
        }
        if self.server_features_used.get() && !self.probed_origins.borrow().contains(&scope.origin)
        {
            self.feature_probe_pending.set(true);
        }
        let services = services_mut(&mut self.services)?;
        self.loaded_catalogs.remove(scope);
        let account = self.accounts.entry(scope.clone()).or_default();
        account.profile = Some(services.account_profile(scope).await?);
        account.workspaces = services.list_workspaces(scope).await?;
        self.loaded_catalogs.insert(scope.clone());
        Ok(())
    }

    pub(super) async fn apply_effects(
        &mut self,
        effects: Vec<AuthEffect>,
        now_ms: i64,
    ) -> ClientResult<()> {
        for effect in effects {
            self.host.apply_account_effect(effect, now_ms).await?;
        }
        Ok(())
    }

    pub async fn open_workspace(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
    ) -> ClientResult<super::DesktopCloudWorkspace> {
        if !matches!(
            self.coordinator.workspace_access(scope, workspace_id),
            AccountAccess::Active | AccountAccess::ReauthRequired
        ) {
            return Err(RemoteError::PermissionRevoked.into());
        }
        self.host.open_workspace(scope, workspace_id).await
    }

    pub(crate) fn committed_workspace_id(&self) -> Option<String> {
        self.committed_workspace
            .as_ref()
            .map(|commit| commit.remote_workspace_id.clone())
    }

    pub async fn advance_migration(
        &mut self,
        scope: &AccountScope,
        local_id: &str,
        name: &str,
        now_ms: i64,
    ) -> ClientResult<Option<(String, DesktopCloudWorkspace)>> {
        if self.coordinator.access(scope) != AccountAccess::Active {
            return Err(RemoteError::SessionExpired.into());
        }
        if self.committed_workspace.is_none() {
            if self.migration.is_none() {
                self.migration = Some(self.host.prepare_migration(scope, local_id, name).await?);
            }
            if let Some(migration) = self.migration.as_mut() {
                self.committed_workspace = migration
                    .advance(services_mut(&mut self.services)?, now_ms)
                    .await?;
            }
        }
        let Some(commit) = &self.committed_workspace else {
            return Ok(None);
        };
        let (commit_scope, id) = (commit.scope.clone(), commit.remote_workspace_id.clone());
        let workspace = self.open_workspace(&commit_scope, &id).await?;
        if let Err(error) = self.load_catalog(scope).await {
            if matches!(
                error,
                RemoteError::SessionExpired | RemoteError::AccountDeleted
            ) {
                return Err(error.into());
            }
            self.notice = Some(error.to_string());
        }
        self.committed_workspace = None;
        self.migration = None;
        let account = self.accounts.entry(scope.clone()).or_default();
        if !account
            .workspaces
            .iter()
            .any(|workspace| workspace.id == id)
        {
            account.workspaces.push(RemoteWorkspace {
                id: id.clone(),
                name: name.to_owned(),
                read_only: false,
            });
        }
        Ok(Some((id, workspace)))
    }

    pub async fn on_remote_error(
        &mut self,
        scope: &AccountScope,
        workspace_id: Option<&str>,
        error: RemoteError,
        now_ms: i64,
    ) -> ClientResult<()> {
        if !super::remote_error::remote_error_eligible(self.coordinator.access(scope), &error) {
            return Ok(());
        }
        let workspace_id = (error != RemoteError::AccountDeleted)
            .then_some(workspace_id)
            .flatten();
        let account_sealed = workspace_id.is_none();
        match error {
            // Only the session endpoint ends a cookie session.
            RemoteError::SessionExpired if self.registry.platform() == PlatformKind::Web => {
                self.recheck_refused_web_session(scope, now_ms).await;
            }
            RemoteError::SessionExpired => {
                self.stop_migration(scope, false).await;
                self.coordinator.on_session_expired(scope);
                self.host
                    .apply_account_effect(
                        AuthEffect::StopSync {
                            scope: scope.clone(),
                            workspace_id: None,
                        },
                        now_ms,
                    )
                    .await?;
            }
            RemoteError::PermissionRevoked | RemoteError::AccountDeleted => {
                if account_sealed {
                    self.sealed_accounts.insert(scope.clone());
                    self.stop_migration(scope, true).await;
                } else if let Some(id) = workspace_id {
                    self.sealed_workspaces
                        .insert((scope.clone(), id.to_owned()));
                }
                let effects = self.coordinator.on_permission_revoked(scope, workspace_id);
                self.apply_effects(effects, now_ms).await?;
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn clear_sealed_for_scope(&mut self, scope: &AccountScope) {
        self.sealed_accounts.remove(scope);
        self.sealed_workspaces.retain(|(s, _)| s != scope);
    }

    pub(crate) fn add_workspace_for_scope(
        &mut self,
        scope: &AccountScope,
        workspace: RemoteWorkspace,
    ) {
        let account = self.accounts.entry(scope.clone()).or_default();
        if let Some(existing) = account
            .workspaces
            .iter_mut()
            .find(|entry| entry.id == workspace.id)
        {
            *existing = workspace;
        } else {
            account.workspaces.push(workspace);
        }
    }

    pub(crate) fn remove_workspace_for_scope(&mut self, scope: &AccountScope, workspace_id: &str) {
        if let Some(account) = self.accounts.get_mut(scope) {
            account
                .workspaces
                .retain(|workspace| workspace.id != workspace_id);
        }
    }
}
