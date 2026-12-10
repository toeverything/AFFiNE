//! Drive client account operations through host ports.

use std::{cell::RefCell, future::Future, rc::Rc};

use affine_client::{
    ClientError, ClientResult,
    auth::{
        AccountAccess, AuthCoordinator, AuthEffect, AuthError, CredentialVault, SignInFlow,
        SignInStep,
    },
    host::PlatformKind,
    remote::{
        CaptchaProof, LoginExchange, LoginMethod, LoginPreflight, OAuthStart, RefreshAttempt,
        RemoteError, RemoteFuture, RemoteWorkspace, ServerProbe, SessionGrant, SessionInfo,
        SessionPort, ensure_supported_server_version,
    },
    server::{ServerEntry, ServerRegistry},
};
use affine_store::{AccountScope, CanonicalOrigin};

use super::{
    DesktopCloudAccount, DesktopCloudServices, DesktopCloudState, DesktopCloudWorkspace,
    DesktopMigration, DesktopReleaseChannel, PendingWriteSnapshot, account_ops::services_mut,
    valid_sign_in_email,
};

/// Host work that applies account changes to storage and the running transports.
pub trait DesktopCloudHost {
    /// The account that the browser cookie of the page names. Only Web Desktop has one.
    fn web_cookie_scope(&self) -> Option<AccountScope> {
        None
    }

    /// Advance the replicas of the mounted cloud workspaces. `visible` names the bound
    /// workspace and its shown documents. Return the account errors that the replicas met.
    fn tick_web_workspace(
        &mut self,
        _visible: Option<(&AccountScope, &str, &[String])>,
        _now_ms: i64,
    ) -> Vec<(AccountScope, Option<String>, RemoteError)> {
        Vec::new()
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
    flow: Option<SignInFlow>,
    pub(crate) migration: Option<DesktopMigration>,
    required_scope: Option<AccountScope>,
    pub(super) accounts: std::collections::BTreeMap<AccountScope, DesktopCloudAccount>,
    // A server can require a captcha before it sends a code or link.
    checked_flow: bool,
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
        state.access = visible
            .iter()
            .cloned()
            .chain(self.accounts.keys().cloned())
            .chain(state.binding.iter().map(|binding| binding.scope.clone()))
            .map(|scope| {
                let access = self.coordinator.access(&scope);
                (scope, access)
            })
            .collect();
        state.auth_generations = state
            .access
            .keys()
            .filter_map(|scope| {
                self.coordinator
                    .generation(scope)
                    .map(|generation| (scope.clone(), generation))
            })
            .collect();
        state.session_epochs = (state.access.keys())
            .filter_map(|scope| Some((scope.clone(), self.coordinator.session_epoch(scope)?)))
            .collect();
        self.publish_account_security(state);
        let access = &state.access;
        (state.billing).retain_active(|scope| access.get(scope) == Some(&AccountAccess::Active));
        state.workspace_access = self
            .accounts
            .iter()
            .flat_map(|(scope, account)| {
                account.workspaces.iter().map(|workspace| {
                    let access = self.coordinator.workspace_access(scope, &workspace.id);
                    ((scope.clone(), workspace.id.clone()), access)
                })
            })
            .collect();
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

    // The shell cancels this future before it uses the port for other requests.
    #[allow(clippy::await_holding_refcell_ref)]
    pub(super) fn provider_probe(
        &self,
        origin: &CanonicalOrigin,
    ) -> Option<impl Future<Output = ServerRegistry> + use<>> {
        let server = self
            .server_entry(origin)
            .ok()
            .filter(|entry| entry.config.is_none())?;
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
            .add_self_hosted_server(origin.to_string(), origin.as_str(), probe.config)?;
        Ok(())
    }
    fn server_entry(&self, origin: &CanonicalOrigin) -> ClientResult<&ServerEntry> {
        self.registry
            .list()
            .iter()
            .find(|entry| entry.base_url == origin.as_str())
            .ok_or_else(|| ClientError::ServerNotFound(origin.to_string()))
    }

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
                .await?;
            self.flow = Some(SignInFlow::for_probe(origin, &probe)?);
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

    async fn load_catalog(&mut self, scope: &AccountScope) -> Result<(), RemoteError> {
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
        let workspace = self
            .host
            .open_workspace(&commit.scope, &commit.remote_workspace_id)
            .await?;
        let id = commit.remote_workspace_id.clone();
        self.committed_workspace = None;
        self.migration = None;
        if let Err(error) = self.load_catalog(scope).await {
            self.notice = Some(error.to_string());
        }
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
        let account_sealed = workspace_id.is_none() || error == RemoteError::AccountDeleted;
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
                    self.stop_migration(scope, true).await;
                }
                let effects = self.coordinator.on_permission_revoked(scope, workspace_id);
                self.apply_effects(effects, now_ms).await?;
            }
            _ => {}
        }
        Ok(())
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
