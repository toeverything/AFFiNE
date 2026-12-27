//! Native catalog bootstrap, preferences persistence, and server-feature probes.

use std::time::Duration;

use affine_client::{
    AccountAccess, PlatformKind,
    remote::{RemoteError, RemoteWorkspace},
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{AsyncApp, Context, WeakEntity};

use crate::{
    MobileShellView, ShellPreferencesStore,
    cloud_actions::{HostCheckout, probe_server_config},
    collab_actions::{HostTurn, wait_for_host},
};

/// The wait before the second read of a workspace list after a transient failure. Each
/// further read waits twice as long, up to `CATALOG_LONGEST_WAIT`.
const CATALOG_RETRY: Duration = Duration::from_secs(1);
/// The longest wait between two reads, also for a longer `Retry-After` of the server.
const CATALOG_LONGEST_WAIT: Duration = Duration::from_secs(30);
/// How many times a sign-in reads the workspace list before it waits for the next sign-in or
/// launch.
const CATALOG_READS: u32 = 5;
/// How many host waits (3 s each) a sign-in spends on the host that other requests hold,
/// apart from the reads.
const CATALOG_HOST_WAITS: u32 = 10;

impl MobileShellView {
    /// Notify the host when bootstrap, account restore, or the active workspace list changes.
    pub fn on_native_catalog_changed(&mut self, callback: impl Fn() + 'static) {
        self.native_auth.catalog_changed = Some(Box::new(callback));
    }

    /// Whether the first account restore has reported an outcome.
    pub fn native_account_restore_settled(&self) -> bool {
        self.native_auth.account_restore == Some(false)
    }

    /// The Android bootstrap has reported whether its local workspace list is ready.
    pub fn native_local_catalog_ready(&self) -> Option<bool> {
        self.native_auth
            .android_bootstrap
            .as_ref()
            .map(|catalog| catalog.local_ready)
    }

    /// Whether the Android legacy probe can still identify an unknown server of a workspace link.
    pub fn native_legacy_probe_pending(&self, origin: Option<&CanonicalOrigin>) -> bool {
        let Some(origin) = origin else { return false };
        let probing = self.native_auth.android_bootstrap.as_ref().map_or_else(
            || self.native_accounts_restoring(),
            |catalog| catalog.legacy_probe_pending,
        );
        probing && !self.native_server_is_known(origin.as_str())
    }

    /// Stop waiting for a retry after Android mounts a cloud workspace.
    pub fn finish_native_legacy_probe(&mut self) -> bool {
        self.native_auth
            .android_bootstrap
            .as_mut()
            .is_some_and(|catalog| std::mem::take(&mut catalog.legacy_probe_pending))
    }

    /// Whether the vault is still reporting the accounts of the first restore.
    pub fn native_accounts_restoring(&self) -> bool {
        self.native_auth.account_restore == Some(true)
    }

    /// Whether the cold-start workspace list for the link's server can still arrive.
    pub fn native_catalog_pending(&self, origin: Option<&CanonicalOrigin>) -> bool {
        let cloud = &self.state.cloud;
        let origin = origin.map_or_else(|| cloud.official_cloud_url(), CanonicalOrigin::as_str);
        let active = cloud.active_account.as_ref();
        if self.native_accounts_restoring() {
            let active =
                active.filter(|scope| cloud.effective_access(scope) == AccountAccess::Active);
            let preferred = self.native_auth.preferred_account.as_ref();
            return active.is_some_and(|scope| scope.origin.as_str() == origin)
                || preferred.is_some_and(|scope| scope.origin.as_str() == origin)
                || (active.is_none() && self.native_server_is_known(origin));
        }
        self.native_auth
            .restored_catalog
            .as_ref()
            .is_some_and(|(scope, epoch)| {
                scope.origin.as_str() == origin
                    && active == Some(scope)
                    && self.catalog_reader_current(scope, *epoch)
            })
    }

    fn native_server_is_known(&self, origin: &str) -> bool {
        self.state.cloud.registry.list().iter().any(|server| {
            CanonicalOrigin::parse(&server.base_url).is_ok_and(|known| known.as_str() == origin)
        })
    }

    pub(super) fn notify_native_catalog(&self) {
        if let Some(callback) = &self.native_auth.catalog_changed {
            callback();
        }
    }

    /// Load the server IDs of the Android shell before the vault publishes its accounts.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn restore_android_cloud_preferences(&mut self, path: std::path::PathBuf) {
        use affine_client::ServerEntry;

        let prefs = ShellPreferencesStore::in_memory();
        prefs.bind_path(path);
        if let Some(entries) = prefs
            .get_extension_pref("cloud", "servers")
            .and_then(|json| serde_json::from_str::<Vec<ServerEntry>>(&json).ok())
        {
            self.state.cloud.registry.preserve_entries_from(&entries);
        }
        self.native_auth.preferred_account = prefs
            .get_extension_pref("cloud", "account")
            .and_then(|json| serde_json::from_str::<(String, String)>(&json).ok())
            .and_then(|(origin, user_id)| {
                Some(AccountScope {
                    origin: CanonicalOrigin::parse(&origin).ok()?,
                    user_id,
                })
            });
        self.native_auth.preferences = Some(prefs);
    }

    /// Save server metadata when the host has a native preferences file.
    pub fn persist_native_servers(&self) {
        if let Some(prefs) = &self.native_auth.preferences
            && let Ok(entries) = serde_json::to_string(self.state.cloud.registry.list())
        {
            prefs.set_extension_pref("cloud", "servers", &entries);
        }
    }

    pub(super) fn persist_native_account(&mut self) {
        if let Some(prefs) = &self.native_auth.preferences {
            self.native_auth.preferred_account = self.state.cloud.active_account.clone();
            if let Some(scope) = &self.native_auth.preferred_account {
                if let Ok(account) = serde_json::to_string(&(scope.origin.as_str(), &scope.user_id))
                {
                    prefs.set_extension_pref("cloud", "account", &account);
                }
            } else {
                prefs.remove_extension_pref("cloud", "account");
            }
        }
    }

    pub(super) fn register_restored_server(&mut self, origin: &CanonicalOrigin) -> bool {
        let registry = &mut self.state.cloud.registry;
        if !registry.can_add_self_hosted() || registry.get_by_origin(origin).is_some() {
            return true;
        }
        // Old vaults store the origin. The hash gives the server a stable ID.
        let id = format!(
            "srv-{}",
            affine_store::blob::compute_sha256_hex(origin.as_str().as_bytes())
        );
        if registry
            .add_self_hosted_server(id, origin.as_str(), None)
            .is_err()
        {
            return false;
        }
        self.persist_native_servers();
        true
    }

    /// Read the workspace list of `scope` and add its workspaces beside the ones the shell lists.
    /// A sign-in starts other reads (the inbox, a second account event), so the read waits for
    /// the host that one of them holds, and reads again after a transient failure, while the
    /// same sign-in of the account stays active. A late answer of an earlier sign-in changes
    /// nothing.
    pub(super) fn refresh_native_catalog(
        &mut self,
        scope: AccountScope,
        restored: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let epoch = self.state.cloud.session_epoch_for(&scope);
        let read_profile = self.state.cloud.registry.platform() == PlatformKind::Android;
        if read_profile
            && restored
            && self.state.cloud.active_account.as_ref() == Some(&scope)
            && self.catalog_reader_current(&scope, epoch)
        {
            self.native_auth.restored_catalog = Some((scope.clone(), epoch));
        }
        let mut first = HostCheckout::take(&shared);
        cx.spawn(async move |view, cx| {
            let current = |shell: &mut MobileShellView| shell.catalog_reader_current(&scope, epoch);
            let (mut host_waits, mut reads, mut backoff) = (0, 0, CATALOG_RETRY);
            loop {
                if !view.update(cx, |shell, _| current(shell)).unwrap_or(false) {
                    break;
                }
                let mut checkout =
                    match wait_for_host(first.take(), &shared, &view, cx, current).await {
                        HostTurn::Ready(checkout) => checkout,
                        HostTurn::Stale => break,
                        HostTurn::Busy => {
                            host_waits += 1;
                            if host_waits == CATALOG_HOST_WAITS {
                                break;
                            }
                            first = HostCheckout::take(&shared);
                            continue;
                        }
                    };
                let Some(port) = checkout.as_mut().and_then(|host| host.catalog_port()) else {
                    break;
                };
                let wait = match port.list_workspaces(&scope).await {
                    Ok(workspaces) => {
                        let _ = view.update(cx, |shell, cx| {
                            if shell.catalog_reader_current(&scope, epoch) {
                                shell.add_catalog_workspaces(&scope, workspaces, cx);
                                shell.finish_restored_catalog(&scope, epoch, cx);
                            }
                        });
                        None
                    }
                    Err(RemoteError::TransientNetwork) => Some(backoff),
                    Err(RemoteError::RateLimited { retry_after_ms }) => {
                        Some(retry_after_ms.map_or(backoff, |ms| {
                            Duration::from_millis(ms).min(CATALOG_LONGEST_WAIT)
                        }))
                    }
                    // The authentication worker reports an expired, revoked, or deleted
                    // account; another failure does not pass with a retry.
                    Err(_) => break,
                };
                if read_profile
                    && wait.is_none()
                    && view.update(cx, |shell, _| current(shell)).unwrap_or(false)
                    && let Ok(profile) = port.account_profile(&scope).await
                    && profile.id == scope.user_id
                {
                    let _ = view.update(cx, |shell, cx| {
                        if current(shell)
                            && let Some(account) = shell.state.cloud.accounts.get_mut(&scope)
                        {
                            if let Some(email) = profile.email.filter(|email| !email.is_empty()) {
                                account.email = email;
                            }
                            if let Some(name) = profile.name.filter(|name| !name.is_empty()) {
                                account.display_name = name;
                            } else if let Some((name, _)) = account.email.split_once('@') {
                                account.display_name = name.to_owned();
                            }
                            shell.state.sync_account_settings();
                            cx.notify();
                        }
                    });
                }
                if wait.is_none() {
                    let ready = view
                        .update(cx, |shell, _| {
                            if current(shell) {
                                shell
                                    .native_auth
                                    .feature_catalogs
                                    .insert(scope.clone(), epoch);
                                shell.server_features_used()
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if ready {
                        Self::read_account_server_features(&mut checkout, &scope, epoch, &view, cx)
                            .await;
                    }
                }
                drop(checkout);
                reads += 1;
                let Some(wait) = wait else { break };
                if reads == CATALOG_READS {
                    break;
                }
                cx.background_executor().timer(wait).await;
                backoff = (backoff * 2).min(CATALOG_LONGEST_WAIT);
                first = HostCheckout::take(&shared);
            }
            let _ = view.update(cx, |shell, cx| {
                shell.finish_restored_catalog(&scope, epoch, cx)
            });
        })
        .detach();
    }

    pub(crate) fn ensure_account_server_features(
        &mut self,
        scope: AccountScope,
        cx: &mut Context<Self>,
    ) {
        let epoch = self.state.cloud.session_epoch_for(&scope);
        if self.native_auth.feature_catalogs.get(&scope) != Some(&epoch)
            || !self.needs_account_server_features(&scope, epoch)
        {
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let first = HostCheckout::take(&shared);
        cx.spawn(async move |view, cx| {
            let current = |shell: &mut Self| shell.needs_account_server_features(&scope, epoch);
            if let HostTurn::Ready(mut checkout) =
                wait_for_host(first, &shared, &view, cx, current).await
            {
                Self::read_account_server_features(&mut checkout, &scope, epoch, &view, cx).await;
            }
        })
        .detach();
    }

    fn needs_account_server_features(&self, scope: &AccountScope, epoch: Option<u64>) -> bool {
        self.native_auth.host_has_probe
            && self.catalog_reader_current(scope, epoch)
            && !self.native_auth.probed_origins.contains(&scope.origin)
    }

    async fn read_account_server_features(
        checkout: &mut HostCheckout,
        scope: &AccountScope,
        epoch: Option<u64>,
        view: &WeakEntity<Self>,
        cx: &mut AsyncApp,
    ) {
        let Ok(Some(id)) = view.update(cx, |shell, _| {
            if !shell.needs_account_server_features(scope, epoch) {
                return None;
            }
            shell
                .state
                .cloud
                .registry
                .get_by_origin(&scope.origin)
                .map(|entry| entry.id.clone())
        }) else {
            return;
        };
        let Some(host) = checkout.as_mut() else {
            return;
        };
        let result = probe_server_config(host, &scope.origin).await;
        let _ = view.update(cx, |shell, cx| {
            if !shell.catalog_reader_current(scope, epoch) || matches!(result, Ok(None)) {
                return;
            }
            if let Ok(Some(probe)) = result {
                shell
                    .native_auth
                    .probed_origins
                    .insert(scope.origin.clone());
                if shell.store_server_features(&id, &scope.origin, &probe) {
                    cx.notify();
                }
            } else {
                shell.apply_server_probe(&id, &scope.origin, &result, true);
                cx.notify();
            }
        });
    }

    fn finish_restored_catalog(
        &mut self,
        scope: &AccountScope,
        epoch: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self
            .native_auth
            .restored_catalog
            .as_ref()
            .map(|(scope, epoch)| (scope, *epoch))
            == Some((scope, epoch))
        {
            self.native_auth.restored_catalog = None;
            self.notify_native_catalog();
            cx.notify();
        }
    }

    /// Whether a workspace list read for the sign-in `epoch` of `scope` still applies.
    fn catalog_reader_current(&self, scope: &AccountScope, epoch: Option<u64>) -> bool {
        self.state.cloud.effective_access(scope) == AccountAccess::Active
            && self.state.cloud.session_epoch_for(scope) == epoch
    }

    fn add_catalog_workspaces(
        &mut self,
        scope: &AccountScope,
        workspaces: Vec<RemoteWorkspace>,
        cx: &mut Context<Self>,
    ) {
        for workspace in workspaces {
            self.state
                .add_joined_workspace(scope, &workspace.id, Some(workspace.name));
            if let Some(stored) = self.state.workspace_store.iter_mut().find(|stored| {
                stored.scope.workspace_id == workspace.id
                    && crate::state::workspace_account_scope(stored).as_ref() == Some(scope)
            }) {
                stored.catalog_read_only = workspace.read_only;
            }
        }
        cx.notify();
    }
}
