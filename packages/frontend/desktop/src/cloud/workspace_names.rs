//! Resolve, cache, and synchronize cloud workspace display names from root documents (`meta.name`).

use std::{
    collections::{BTreeMap, BTreeSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
};

use affine_client::AccountAccess;
use affine_store::{AccountScope, workspace_db::WorkspaceRootDoc};
use ui::Context;

use super::cloud_shell_workspace_id;
use crate::{DesktopShellView, doc_store::read_root_workspace_profile};

pub(crate) const UNTITLED_WORKSPACE_NAME: &str = "Untitled";
const MAX_CONCURRENT_NAME_FETCHES: usize = 8;

/// Host-provided persistent cache for resolved cloud workspace names (for example `localStorage`
/// on Web Desktop or a JSON cache under the native desktop cloud directory).
pub trait WorkspaceNameStore {
    fn load_scope(&self, scope: &AccountScope) -> BTreeMap<String, String>;
    fn save_name(&mut self, scope: &AccountScope, workspace_id: &str, name: &str);
    fn remove_name(&mut self, scope: &AccountScope, workspace_id: &str);
    fn clear_scope(&mut self, scope: &AccountScope);
}

#[derive(Default)]
pub(crate) struct WorkspaceNameCache {
    names: BTreeMap<(AccountScope, String), String>,
    loaded_stores: BTreeSet<AccountScope>,
    tracked_scopes: BTreeSet<AccountScope>,
    scope_epochs: BTreeMap<AccountScope, Option<u64>>,
    next_request_id: u64,
    in_flight: Vec<((AccountScope, String), u64)>,
    fetched: BTreeSet<(AccountScope, String)>,
    failed: BTreeSet<(AccountScope, String)>,
    state_epoch: u64,
    last_synced_signature: Option<u64>,
}

impl WorkspaceNameCache {
    fn in_flight_index(&self, key: &(AccountScope, String)) -> Option<usize> {
        self.in_flight
            .iter()
            .position(|(current, _)| current == key)
    }

    #[cfg(test)]
    fn in_flight_request(&self, key: &(AccountScope, String)) -> Option<&u64> {
        self.in_flight_index(key)
            .map(|index| &self.in_flight[index].1)
    }

    pub(crate) fn get(&self, scope: &AccountScope, workspace_id: &str) -> Option<&str> {
        self.names
            .get(&(scope.clone(), workspace_id.to_owned()))
            .map(String::as_str)
    }

    pub(crate) fn clear_scope(&mut self, scope: &AccountScope) {
        self.names
            .retain(|(entry_scope, _), _| entry_scope != scope);
        self.loaded_stores.remove(scope);
        self.tracked_scopes.remove(scope);
        self.scope_epochs.remove(scope);
        self.in_flight
            .retain(|((entry_scope, _), _)| entry_scope != scope);
        self.fetched.retain(|(entry_scope, _)| entry_scope != scope);
        self.failed.retain(|(entry_scope, _)| entry_scope != scope);
        self.bump_state_epoch();
    }

    pub(crate) fn reset_fetches(&mut self) {
        self.fetched.clear();
        self.failed.clear();
        self.bump_state_epoch();
    }

    fn bump_state_epoch(&mut self) {
        self.state_epoch = self.state_epoch.wrapping_add(1);
        self.last_synced_signature = None;
    }

    fn allocate_request_id(&mut self) -> u64 {
        self.next_request_id = self.next_request_id.wrapping_add(1);
        self.next_request_id
    }
}

pub(crate) fn is_placeholder_workspace_name(name: &str, workspace_id: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty() || trimmed == UNTITLED_WORKSPACE_NAME || trimmed == workspace_id
}

pub(crate) fn normalize_workspace_name(name: &str, workspace_id: &str) -> String {
    if is_placeholder_workspace_name(name, workspace_id) {
        UNTITLED_WORKSPACE_NAME.to_owned()
    } else {
        name.trim().to_owned()
    }
}

impl DesktopShellView {
    pub(crate) fn clear_cloud_workspace_names_for_scope(
        &mut self,
        scope: &AccountScope,
        cx: &mut Context<Self>,
    ) {
        self.cloud.workspace_names.clear_scope(scope);
        self.cloud.workspace_avatars.clear_scope(scope, cx);
        if let Some(store) = self.collab_runtime.workspace_name_store.as_mut() {
            store.clear_scope(scope);
        }
    }

    pub(crate) fn prune_cloud_workspace_names(&mut self, cx: &mut Context<Self>) {
        let removed: Vec<AccountScope> = self
            .cloud
            .workspace_names
            .tracked_scopes
            .iter()
            .filter(|scope| {
                !self.cloud.accounts.contains_key(*scope)
                    || matches!(
                        self.cloud.access(scope),
                        AccountAccess::SignedOut | AccountAccess::Sealed
                    )
            })
            .cloned()
            .collect();
        for scope in removed {
            self.clear_cloud_workspace_names_for_scope(&scope, cx);
        }
        self.cloud.prune_cloud_avatar_images(&self.state.store, cx);
    }

    fn ensure_workspace_name_store_loaded(&mut self, scope: &AccountScope) {
        let Some(store) = self.collab_runtime.workspace_name_store.as_ref() else {
            return;
        };
        if self
            .cloud
            .workspace_names
            .loaded_stores
            .insert(scope.clone())
        {
            for (workspace_id, name) in store.load_scope(scope) {
                if !is_placeholder_workspace_name(&name, &workspace_id) {
                    self.cloud
                        .workspace_names
                        .names
                        .entry((scope.clone(), workspace_id))
                        .or_insert_with(|| name.trim().to_owned());
                }
            }
        }
    }

    pub(crate) fn apply_cached_workspace_names(&mut self) -> bool {
        let scopes: Vec<AccountScope> = self.cloud.accounts.keys().cloned().collect();
        for scope in &scopes {
            self.cloud
                .workspace_names
                .tracked_scopes
                .insert(scope.clone());
            self.ensure_workspace_name_store_loaded(scope);
        }
        let mut changed = false;
        let mut discovered = Vec::new();
        for (scope, account) in &mut self.cloud.accounts {
            for workspace in &mut account.workspaces {
                let key = (scope.clone(), workspace.id.clone());
                if let Some(cached) = self.cloud.workspace_names.names.get(&key) {
                    if workspace.name != *cached {
                        workspace.name = cached.clone();
                        changed = true;
                    }
                } else if !is_placeholder_workspace_name(&workspace.name, &workspace.id) {
                    let trimmed = workspace.name.trim().to_owned();
                    if workspace.name != trimmed {
                        workspace.name = trimmed.clone();
                        changed = true;
                    }
                    discovered.push((scope.clone(), workspace.id.clone(), trimmed));
                } else if workspace.name != UNTITLED_WORKSPACE_NAME {
                    workspace.name = UNTITLED_WORKSPACE_NAME.to_owned();
                    changed = true;
                }
            }
        }
        for (scope, workspace_id, name) in discovered {
            self.cloud
                .workspace_names
                .names
                .insert((scope.clone(), workspace_id.clone()), name.clone());
            if let Some(store) = self.collab_runtime.workspace_name_store.as_mut() {
                store.save_name(&scope, &workspace_id, &name);
            }
        }
        if let Some(runtime) = self.cloud_runtime.as_mut() {
            for (scope, account) in &mut runtime.accounts {
                for workspace in &mut account.workspaces {
                    let key = (scope.clone(), workspace.id.clone());
                    if let Some(cached) = self.cloud.workspace_names.names.get(&key) {
                        if workspace.name != *cached {
                            workspace.name = cached.clone();
                        }
                    } else if is_placeholder_workspace_name(&workspace.name, &workspace.id) {
                        workspace.name = UNTITLED_WORKSPACE_NAME.to_owned();
                    }
                }
            }
        }
        changed
    }

    pub(crate) fn record_cloud_workspace_name(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
        name: &str,
    ) -> bool {
        if is_placeholder_workspace_name(name, workspace_id) {
            return false;
        }
        self.ensure_workspace_name_store_loaded(scope);
        let trimmed = name.trim().to_owned();
        let key = (scope.clone(), workspace_id.to_owned());
        let cache_changed = self.cloud.workspace_names.names.get(&key) != Some(&trimmed);
        let mut changed = cache_changed;
        if cache_changed {
            self.cloud
                .workspace_names
                .names
                .insert(key, trimmed.clone());
            self.cloud.workspace_names.bump_state_epoch();
            if let Some(store) = self.collab_runtime.workspace_name_store.as_mut() {
                store.save_name(scope, workspace_id, &trimmed);
            }
        }
        if let Some(account) = self.cloud.accounts.get_mut(scope)
            && let Some(workspace) = account
                .workspaces
                .iter_mut()
                .find(|entry| entry.id == workspace_id)
            && workspace.name != trimmed
        {
            workspace.name = trimmed.clone();
            changed = true;
        }
        if let Some(runtime) = self.cloud_runtime.as_mut()
            && let Some(account) = runtime.accounts.get_mut(scope)
            && let Some(workspace) = account
                .workspaces
                .iter_mut()
                .find(|entry| entry.id == workspace_id)
            && workspace.name != trimmed
        {
            workspace.name = trimmed.clone();
        }
        let shell_id = cloud_shell_workspace_id(scope, workspace_id);
        if let Some(workspace) = self
            .state
            .store
            .workspaces
            .iter_mut()
            .find(|entry| entry.id == shell_id)
            && workspace.name != trimmed
        {
            workspace.name = trimmed;
            changed = true;
        }
        changed
    }

    pub(crate) fn clear_cloud_workspace_name(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
    ) -> bool {
        self.ensure_workspace_name_store_loaded(scope);
        let key = (scope.clone(), workspace_id.to_owned());
        let cache_changed = self.cloud.workspace_names.names.remove(&key).is_some();
        let mut changed = cache_changed;
        if cache_changed {
            self.cloud.workspace_names.bump_state_epoch();
            if let Some(store) = self.collab_runtime.workspace_name_store.as_mut() {
                store.remove_name(scope, workspace_id);
            }
        }
        if let Some(account) = self.cloud.accounts.get_mut(scope)
            && let Some(workspace) = account
                .workspaces
                .iter_mut()
                .find(|entry| entry.id == workspace_id)
            && workspace.name != UNTITLED_WORKSPACE_NAME
        {
            workspace.name = UNTITLED_WORKSPACE_NAME.to_owned();
            changed = true;
        }
        if let Some(runtime) = self.cloud_runtime.as_mut()
            && let Some(account) = runtime.accounts.get_mut(scope)
            && let Some(workspace) = account
                .workspaces
                .iter_mut()
                .find(|entry| entry.id == workspace_id)
            && workspace.name != UNTITLED_WORKSPACE_NAME
        {
            workspace.name = UNTITLED_WORKSPACE_NAME.to_owned();
        }
        let shell_id = cloud_shell_workspace_id(scope, workspace_id);
        if let Some(workspace) = self
            .state
            .store
            .workspaces
            .iter_mut()
            .find(|entry| entry.id == shell_id)
            && workspace.name != UNTITLED_WORKSPACE_NAME
        {
            workspace.name = UNTITLED_WORKSPACE_NAME.to_owned();
            changed = true;
        }
        changed
    }

    pub(crate) fn sync_active_cloud_workspace_name(&mut self) -> bool {
        let Some((scope, remote_id, _, active_name)) = self.active_cloud_workspace() else {
            return false;
        };
        let avatar_changed = self.state.store.directory.db().root().revision() != 0
            && self.cloud.workspace_avatars.record_root(
                &scope,
                &remote_id,
                self.cloud.auth_generations.get(&scope).copied(),
                self.state.store.derived.active_workspace_avatar_key.clone(),
            );
        let name_changed = if is_placeholder_workspace_name(&active_name, &remote_id) {
            self.clear_cloud_workspace_name(&scope, &remote_id)
        } else {
            self.record_cloud_workspace_name(&scope, &remote_id, &active_name)
        };
        name_changed || avatar_changed
    }

    fn workspace_names_sync_signature(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.cloud.workspace_names.state_epoch.hash(&mut hasher);
        self.collab_runtime
            .catalog_ports
            .is_some()
            .hash(&mut hasher);
        self.collab_runtime
            .workspace_name_store
            .is_some()
            .hash(&mut hasher);
        self.cloud.accounts.len().hash(&mut hasher);
        for (scope, account) in &self.cloud.accounts {
            scope.origin.as_str().hash(&mut hasher);
            scope.user_id.as_str().hash(&mut hasher);
            std::mem::discriminant(&self.cloud.access(scope)).hash(&mut hasher);
            self.cloud
                .auth_generations
                .get(scope)
                .copied()
                .hash(&mut hasher);
            account.workspaces.len().hash(&mut hasher);
            for workspace in &account.workspaces {
                workspace.id.as_str().hash(&mut hasher);
                workspace.name.as_str().hash(&mut hasher);
            }
        }
        if let Some(runtime) = self.cloud_runtime.as_ref() {
            true.hash(&mut hasher);
            runtime.accounts.len().hash(&mut hasher);
            for (scope, account) in &runtime.accounts {
                scope.origin.as_str().hash(&mut hasher);
                scope.user_id.as_str().hash(&mut hasher);
                account.workspaces.len().hash(&mut hasher);
                for workspace in &account.workspaces {
                    workspace.id.as_str().hash(&mut hasher);
                    workspace.name.as_str().hash(&mut hasher);
                }
            }
        } else {
            false.hash(&mut hasher);
        }
        let active = self.state.store.active_workspace();
        active.id.as_str().hash(&mut hasher);
        active.name.as_str().hash(&mut hasher);
        if let Some(binding) = self.cloud.binding.as_ref() {
            true.hash(&mut hasher);
            binding.scope.origin.as_str().hash(&mut hasher);
            binding.scope.user_id.as_str().hash(&mut hasher);
            binding.remote_id.as_str().hash(&mut hasher);
            binding.shell_id.as_str().hash(&mut hasher);
        } else {
            false.hash(&mut hasher);
        }
        self.cloud.workspace_names.names.len().hash(&mut hasher);
        self.cloud.workspace_names.in_flight.len().hash(&mut hasher);
        self.cloud.workspace_names.fetched.len().hash(&mut hasher);
        self.cloud.workspace_names.failed.len().hash(&mut hasher);
        self.cloud
            .workspace_names
            .loaded_stores
            .len()
            .hash(&mut hasher);
        hasher.finish()
    }

    pub(crate) fn sync_cloud_workspace_names(&mut self, cx: &mut Context<Self>) {
        let signature = self.workspace_names_sync_signature();
        if self.cloud.workspace_names.last_synced_signature == Some(signature) {
            return;
        }
        self.apply_cached_workspace_names();
        self.sync_active_cloud_workspace_name();
        self.cloud.workspace_avatars.release_retired(cx);
        for scope in self.cloud.accounts.keys() {
            let current_epoch = self.cloud.auth_generations.get(scope).copied();
            if self.cloud.workspace_names.scope_epochs.get(scope).copied() != Some(current_epoch) {
                self.cloud
                    .workspace_names
                    .scope_epochs
                    .insert(scope.clone(), current_epoch);
                self.cloud
                    .workspace_names
                    .failed
                    .retain(|(entry_scope, _)| entry_scope != scope);
                self.cloud.workspace_names.bump_state_epoch();
            }
        }
        let Some(factory) = self.collab_runtime.catalog_ports.clone() else {
            self.cloud.workspace_names.last_synced_signature =
                Some(self.workspace_names_sync_signature());
            return;
        };
        let available_slots =
            MAX_CONCURRENT_NAME_FETCHES.saturating_sub(self.cloud.workspace_names.in_flight.len());
        if available_slots == 0 {
            self.cloud.workspace_names.last_synced_signature =
                Some(self.workspace_names_sync_signature());
            return;
        }
        let active_mounted = self
            .active_cloud_workspace()
            .map(|(scope, remote_id, _, _)| (scope, remote_id));
        let mut to_fetch = Vec::new();
        for (scope, account) in &self.cloud.accounts {
            if self.cloud.access(scope) != AccountAccess::Active {
                continue;
            }
            for workspace in &account.workspaces {
                if active_mounted
                    .as_ref()
                    .is_some_and(|(active_scope, active_id)| {
                        active_scope == scope && active_id == &workspace.id
                    })
                {
                    continue;
                }
                let key = (scope.clone(), workspace.id.clone());
                if self.cloud.workspace_names.in_flight_index(&key).is_some()
                    || self.cloud.workspace_names.fetched.contains(&key)
                    || self.cloud.workspace_names.failed.contains(&key)
                {
                    continue;
                }
                to_fetch.push(key);
                if to_fetch.len() >= available_slots {
                    break;
                }
            }
            if to_fetch.len() >= available_slots {
                break;
            }
        }
        for (scope, workspace_id) in to_fetch {
            let key = (scope.clone(), workspace_id.clone());
            let request_id = self.cloud.workspace_names.allocate_request_id();
            let auth_epoch = self.cloud.auth_generations.get(&scope).copied();
            let auth_origin = self.cloud.auth_origin(&scope);
            let root_generation = self
                .cloud
                .workspace_avatars
                .root_generation(&scope, &workspace_id);
            let names = &mut self.cloud.workspace_names;
            if let Some(index) = names.in_flight_index(&key) {
                names.in_flight[index].1 = request_id;
            } else {
                names.in_flight.push((key.clone(), request_id));
            }
            let mut port = factory();
            let store = self.collab_runtime.workspace_profile_store.clone();
            cx.spawn(async move |shell, cx| {
                let local = match store {
                    Some(store) => store
                        .read_root(&scope, &workspace_id)
                        .await
                        .unwrap_or_default(),
                    None => Vec::new(),
                };
                let snapshot = port.workspace_root_snapshot(&scope, &workspace_id).await;
                let profile = if snapshot.is_ok() || !local.is_empty() {
                    let mut root = WorkspaceRootDoc::new(workspace_id.clone(), 1);
                    let frames = local
                        .iter()
                        .chain(snapshot.as_ref().ok().and_then(Option::as_ref))
                        .filter(|bytes| !bytes.is_empty() && bytes.as_slice() != [0, 0]);
                    let mut frames = frames.peekable();
                    if frames.peek().is_some()
                        && frames
                            .try_for_each(|bytes| root.apply_remote_update(bytes).map(|_| ()))
                            .is_ok()
                    {
                        Some(read_root_workspace_profile(&root))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let _ = shell.update(cx, |this, cx| {
                    let names = &mut this.cloud.workspace_names;
                    let Some(index) = names.in_flight_index(&key) else {
                        return;
                    };
                    if names.in_flight[index].1 != request_id {
                        return;
                    }
                    names.in_flight.swap_remove(index);
                    this.cloud.workspace_names.bump_state_epoch();
                    let still_current = this.cloud.access(&scope) == AccountAccess::Active
                        && this.cloud.auth_generations.get(&scope).copied() == auth_epoch
                        && this.cloud.accounts.get(&scope).is_some_and(|account| {
                            account
                                .workspaces
                                .iter()
                                .any(|workspace| workspace.id == workspace_id)
                        });
                    let is_active_mounted = this.active_cloud_workspace().is_some_and(
                        |(active_scope, active_id, _, _)| {
                            active_scope == scope && active_id == workspace_id
                        },
                    );
                    let root_is_current = this
                        .cloud
                        .workspace_avatars
                        .root_generation(&scope, &workspace_id)
                        == root_generation;
                    let mut changed = false;
                    if let Err(error) = &snapshot {
                        this.forward_cloud_remote_error(
                            &scope,
                            auth_origin,
                            super::RemoteErrorScope::Workspace(workspace_id.clone()),
                            error,
                            cx,
                        );
                    }
                    if still_current {
                        if snapshot.is_ok() {
                            this.cloud.workspace_names.failed.remove(&key);
                            this.cloud.workspace_names.fetched.insert(key);
                        } else {
                            this.cloud.workspace_names.failed.insert(key);
                        }
                        if !is_active_mounted
                            && root_is_current
                            && let Some(profile) = profile
                        {
                            changed |= this.cloud.workspace_avatars.record_root(
                                &scope,
                                &workspace_id,
                                auth_epoch,
                                profile.avatar,
                            );
                            this.cloud.workspace_avatars.release_retired(cx);
                            if let Some(name) = profile
                                .name
                                .filter(|name| !is_placeholder_workspace_name(name, &workspace_id))
                            {
                                changed |=
                                    this.record_cloud_workspace_name(&scope, &workspace_id, &name);
                            } else if snapshot.as_ref().is_ok_and(Option::is_some) {
                                changed |= this.clear_cloud_workspace_name(&scope, &workspace_id);
                            }
                        }
                    }
                    this.sync_cloud_workspace_names(cx);
                    if changed {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.cloud.workspace_names.last_synced_signature =
            Some(self.workspace_names_sync_signature());
    }
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        rc::Rc,
        task::{Context as TaskContext, Poll, Waker},
    };

    use affine_client::{
        ClientError, EditorDocMode,
        auth::{
            AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError,
            VaultFuture,
        },
        enable_cloud::SourceFuture,
        host::PlatformKind,
        remote::{
            AccountMail, AccountPort, AccountProfile, AccountSecurity, AuthorizedBlobSource,
            BlobPort, BlobReceipt, CaptchaProof, CatalogPort, LoginExchange, LoginMethod,
            LoginPreflight, OAuthStart, Quota, RefreshAttempt, RemoteError, RemoteFuture,
            RemoteWorkspace, ServerProbe, ServerProbePort, SessionCredentials, SessionGrant,
            SessionInfo, SessionPort, UserSettings, UserSettingsPatch, UserSettingsPort,
            WorkspaceQuota, WorkspaceSettingsPort, WorkspaceSharing, WorkspaceSharingPatch,
        },
    };
    use affine_store::{
        CanonicalOrigin, DocAddress, blob::compute_blob_key, workspace_db::WorkspaceDb,
    };
    use ui_tokens::ThemeMode;
    use y_octo::{
        Any, DocOptions, DocSession, SessionConfig, SessionTxOrigin, SessionUndoConfig,
        SessionValue, TypeTarget, YTypeKind,
    };

    use super::*;
    use crate::{
        DesktopAppState, StoredDocs, WorkspaceKind,
        cloud::{
            DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopCollabPorts,
            DesktopMigration, web_replica::web_cloud_workspace,
        },
        doc_store::read_root_workspace_name,
        editor_host::tests::open_test_shell,
    };

    fn origin() -> CanonicalOrigin {
        CanonicalOrigin::parse("https://app.example.test").expect("origin")
    }

    fn scope() -> AccountScope {
        AccountScope {
            origin: origin(),
            user_id: "lin".into(),
        }
    }

    fn root_update_with_name(workspace_id: &str, name: &str) -> Vec<u8> {
        root_update_with_profile(workspace_id, name, None)
    }

    fn root_update_with_profile(workspace_id: &str, name: &str, avatar: Option<&str>) -> Vec<u8> {
        let mut doc = DocSession::<()>::with_config(
            DocOptions::from_identity(7, workspace_id.to_owned()),
            SessionConfig {
                undo: SessionUndoConfig::Disabled,
            },
        );
        let meta = TypeTarget::from(doc.ensure_root("meta", YTypeKind::Map).expect("meta"));
        doc.begin_tx(SessionTxOrigin::Untracked).expect("tx");
        doc.map_set(
            &meta,
            "name".into(),
            SessionValue::Any(Any::String(name.to_owned())),
        )
        .expect("name");
        if let Some(avatar) = avatar {
            doc.map_set(
                &meta,
                "avatar".into(),
                SessionValue::Any(Any::String(avatar.to_owned())),
            )
            .expect("avatar");
        }
        doc.commit_tx().expect("commit");
        doc.encode_update_v1().expect("encode")
    }

    #[derive(Default)]
    struct Gate {
        open: Cell<bool>,
        wakers: RefCell<Vec<Waker>>,
    }

    impl Gate {
        fn release(&self) {
            self.open.set(true);
            for waker in self.wakers.borrow_mut().drain(..) {
                waker.wake();
            }
        }

        async fn wait(&self) {
            std::future::poll_fn(|cx: &mut TaskContext<'_>| {
                if self.open.get() {
                    Poll::Ready(())
                } else {
                    self.wakers.borrow_mut().push(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await;
        }
    }

    #[derive(Default)]
    struct FakeBackend {
        credentials: RefCell<Option<AccountCredentials>>,
        workspaces: RefCell<Vec<RemoteWorkspace>>,
        root_snapshots: RefCell<BTreeMap<String, Result<Option<Vec<u8>>, RemoteError>>>,
        snapshot_counts: RefCell<BTreeMap<String, usize>>,
        snapshot_gates: RefCell<Vec<Rc<Gate>>>,
        snapshot_gate: Option<Rc<Gate>>,
        open_result: RefCell<Option<Result<Vec<u8>, String>>>,
        cached_store: RefCell<BTreeMap<(AccountScope, String), String>>,
        save_count: Cell<usize>,
        remove_count: Cell<usize>,
    }

    #[derive(Clone)]
    struct FakePorts(Rc<FakeBackend>);

    fn unsupported<'a, T: 'a>() -> RemoteFuture<'a, T> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }

    impl SessionPort for FakePorts {
        fn preflight<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, LoginPreflight> {
            Box::pin(async {
                Ok(LoginPreflight {
                    attempt_id: "a".into(),
                    methods: vec![LoginMethod::Password],
                })
            })
        }
        fn send_verification_code<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, String> {
            unsupported()
        }
        fn send_magic_link<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<&'a str>,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, ()> {
            unsupported()
        }
        fn start_oauth<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: &'a str,
        ) -> RemoteFuture<'a, OAuthStart> {
            unsupported()
        }
        fn exchange<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: LoginExchange,
        ) -> RemoteFuture<'a, SessionGrant> {
            Box::pin(async {
                Ok(SessionGrant {
                    scope: scope(),
                    session: SessionInfo {
                        id: "sess".into(),
                        device_name: None,
                        expires_at_ms: None,
                        ..Default::default()
                    },
                    credentials: SessionCredentials::Cookie,
                })
            })
        }
        fn refresh<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: RefreshAttempt,
        ) -> RemoteFuture<'a, SessionGrant> {
            unsupported()
        }
        fn sign_out<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }

        fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    impl CatalogPort for FakePorts {
        fn list_workspaces<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
            let list = self.0.workspaces.borrow().clone();
            Box::pin(async move { Ok(list) })
        }
        fn workspace_root_snapshot<'a>(
            &'a mut self,
            _: &'a AccountScope,
            workspace_id: &'a str,
        ) -> RemoteFuture<'a, Option<Vec<u8>>> {
            let id = workspace_id.to_owned();
            let backend = self.0.clone();
            *backend
                .snapshot_counts
                .borrow_mut()
                .entry(id.clone())
                .or_default() += 1;
            Box::pin(async move {
                let queued_gate = {
                    let mut gates = backend.snapshot_gates.borrow_mut();
                    if gates.is_empty() {
                        None
                    } else {
                        Some(gates.remove(0))
                    }
                };
                if let Some(gate) = queued_gate.or_else(|| backend.snapshot_gate.clone()) {
                    gate.wait().await;
                }
                backend
                    .root_snapshots
                    .borrow()
                    .get(&id)
                    .cloned()
                    .unwrap_or(Ok(None))
            })
        }
        fn create_workspace<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: Option<Vec<u8>>,
        ) -> RemoteFuture<'a, RemoteWorkspace> {
            unsupported()
        }
        fn delete_workspace<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, ()> {
            unsupported()
        }
        fn account_profile<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> RemoteFuture<'a, AccountProfile> {
            Box::pin(async {
                Ok(AccountProfile {
                    id: "lin".into(),
                    email: Some("lin@example.com".into()),
                    name: Some("Lin".into()),
                    avatar_url: None,
                })
            })
        }
        fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
            unsupported()
        }
    }

    impl ServerProbePort for FakePorts {
        fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
            Box::pin(async {
                Ok(ServerProbe {
                    name: "AFFiNE Cloud".into(),
                    version: "0.27.5".into(),
                    captcha_required: false,
                    capabilities: None,
                    oauth_providers: None,
                    config: None,
                })
            })
        }
    }

    impl UserSettingsPort for FakePorts {
        fn user_settings<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, UserSettings> {
            unsupported()
        }
        fn update_user_settings<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: UserSettingsPatch,
        ) -> RemoteFuture<'a, ()> {
            unsupported()
        }
    }

    impl AccountPort for FakePorts {
        fn account_security<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> RemoteFuture<'a, AccountSecurity> {
            unsupported()
        }
        fn rename_account<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, AccountProfile> {
            unsupported()
        }
        fn upload_avatar<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: Vec<u8>,
        ) -> RemoteFuture<'a, AccountProfile> {
            unsupported()
        }
        fn remove_avatar<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            unsupported()
        }
        fn send_account_mail<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: AccountMail,
        ) -> RemoteFuture<'a, ()> {
            unsupported()
        }
        fn delete_account<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            unsupported()
        }
    }

    impl WorkspaceSettingsPort for FakePorts {
        fn workspace_quota<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, WorkspaceQuota> {
            unsupported()
        }
        fn workspace_sharing<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, WorkspaceSharing> {
            unsupported()
        }
        fn update_workspace_sharing<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: WorkspaceSharingPatch,
        ) -> RemoteFuture<'a, WorkspaceSharing> {
            unsupported()
        }
    }

    impl CredentialVault for FakePorts {
        fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
            let accounts = self
                .0
                .credentials
                .borrow()
                .iter()
                .map(|c| c.scope.clone())
                .collect();
            Box::pin(async move { Ok(accounts) })
        }
        fn load<'a>(&'a mut self, _: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
            let record = self.0.credentials.borrow().clone();
            Box::pin(async move { record.ok_or(VaultError::NotFound) })
        }
        fn compare_and_swap(
            &mut self,
            _: Option<u64>,
            record: AccountCredentials,
        ) -> VaultFuture<'_, ()> {
            *self.0.credentials.borrow_mut() = Some(record);
            Box::pin(async { Ok(()) })
        }
        fn remove<'a>(&'a mut self, _: &'a AccountScope, _: u64) -> VaultFuture<'a, ()> {
            *self.0.credentials.borrow_mut() = None;
            Box::pin(async { Ok(()) })
        }
    }

    impl WorkspaceNameStore for FakePorts {
        fn load_scope(&self, target: &AccountScope) -> BTreeMap<String, String> {
            self.0
                .cached_store
                .borrow()
                .iter()
                .filter(|((scope, _), _)| scope == target)
                .map(|((_, id), name)| (id.clone(), name.clone()))
                .collect()
        }
        fn save_name(&mut self, scope: &AccountScope, workspace_id: &str, name: &str) {
            self.0.save_count.set(self.0.save_count.get() + 1);
            self.0
                .cached_store
                .borrow_mut()
                .insert((scope.clone(), workspace_id.to_owned()), name.to_owned());
        }
        fn remove_name(&mut self, scope: &AccountScope, workspace_id: &str) {
            self.0.remove_count.set(self.0.remove_count.get() + 1);
            self.0
                .cached_store
                .borrow_mut()
                .remove(&(scope.clone(), workspace_id.to_owned()));
        }
        fn clear_scope(&mut self, target: &AccountScope) {
            self.0
                .cached_store
                .borrow_mut()
                .retain(|(scope, _), _| scope != target);
        }
    }

    impl DesktopCloudHost for FakePorts {
        fn apply_account_effect<'a>(&'a mut self, _: AuthEffect, _: i64) -> SourceFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
            Box::pin(async { Ok(0) })
        }
        fn open_workspace<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            id: &'a str,
        ) -> SourceFuture<'a, DesktopCloudWorkspace> {
            let outcome = self.0.open_result.borrow().clone();
            let scope = scope.clone();
            let id = id.to_owned();
            Box::pin(async move {
                match outcome {
                    Some(Ok(root_bytes)) => {
                        let mut db = WorkspaceDb::from_root_update_v1(
                            &id,
                            &scope.user_id,
                            11,
                            &root_bytes,
                            &[],
                        )
                        .map_err(|err| ClientError::Store(err.to_string()))?;
                        let _ = db.initialize_meta();
                        let encoded_root = db
                            .root()
                            .encode_update_v1()
                            .map_err(|err| ClientError::Store(err.to_string()))?;
                        let frames = StoredDocs::from([(id.clone(), vec![encoded_root])]);
                        let replica = web_cloud_workspace(&scope, &id, frames, [], [], 10)?;
                        {
                            let mut session = replica
                                .session
                                .lock()
                                .map_err(|_| ClientError::Store("lock".into()))?;
                            let (_, initial) = session.create_document(
                                "Cloud Architecture Spec",
                                EditorDocMode::Page,
                                Some("cloud-doc-1"),
                                12,
                            )?;
                            session.enqueue_pending_persist_updates(initial);
                        }
                        let bucket = {
                            let session = replica
                                .session
                                .lock()
                                .map_err(|_| ClientError::Store("lock".into()))?;
                            crate::cloud::web_replica::web_cloud_bucket(&session)?
                        };
                        Ok(DesktopCloudWorkspace {
                            session: replica.session,
                            editor_updates: replica.editor_updates,
                            bucket,
                        })
                    }
                    Some(Err(message)) => Err(ClientError::Host(message)),
                    None => Err(ClientError::Host("no replica".into())),
                }
            })
        }
        fn prepare_migration<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
        ) -> SourceFuture<'a, DesktopMigration> {
            Box::pin(async { Err(ClientError::Host("unsupported".into())) })
        }
        fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
            Box::pin(async { Ok(String::new()) })
        }
        fn open_authorization_url<'a>(
            &'a mut self,
            _: &'a str,
            _: &'a str,
        ) -> SourceFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    fn open_signed_in_shell(
        backend: Rc<FakeBackend>,
    ) -> (
        Rc<ui::HeadlessPlatform>,
        ui::ApplicationHandle,
        ui::WindowHandle<DesktopShellView>,
        ui::HeadlessWindow,
    ) {
        *backend.credentials.borrow_mut() = Some(AccountCredentials {
            scope: scope(),
            generation: 1,
            session_epoch: 1,
            session: SessionInfo {
                id: "sess".into(),
                device_name: None,
                expires_at_ms: None,
                ..Default::default()
            },
            credential: StoredCredential::Cookie,
            pending_refresh: None,
            session_expired: false,
        });
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let ports = FakePorts(backend);
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.attach_cloud(
                        DesktopCloud::new(
                            PlatformKind::Web,
                            origin(),
                            Box::new(ports.clone()),
                            Box::new(ports.clone()),
                            Box::new(ports.clone()),
                        ),
                        cx,
                    );
                    let catalog_ports = ports.clone();
                    view.attach_collab_ports(
                        DesktopCollabPorts {
                            catalog_ports: Some(Rc::new(move || Box::new(catalog_ports.clone()))),
                            workspace_name_store: Some(Box::new(ports)),
                            ..Default::default()
                        },
                        cx,
                    );
                })
                .expect("view")
        });
        platform.run_until_parked();
        (platform, app, handle, window)
    }

    #[test]
    fn workspace_avatar_uses_the_same_catalog_snapshot_for_named_workspaces_and_reads_local_first()
    {
        use std::io::Cursor;

        use crate::cloud::WorkspaceProfileStore;

        struct PhotoSource {
            png: Vec<u8>,
            requests: RefCell<Vec<AuthorizedBlobSource>>,
        }

        struct CloudPhotos(Rc<PhotoSource>);

        impl WorkspaceProfileStore for PhotoSource {
            fn read_root<'a>(
                &'a self,
                _: &'a AccountScope,
                _: &'a str,
            ) -> SourceFuture<'a, Vec<Vec<u8>>> {
                Box::pin(async { Ok(Vec::new()) })
            }

            fn read_blob<'a>(
                &'a self,
                _: Option<&'a AccountScope>,
                workspace: &'a str,
                _: &'a str,
            ) -> SourceFuture<'a, Option<Vec<u8>>> {
                Box::pin(async move { Ok((workspace == "local-photo").then(|| self.png.clone())) })
            }

            fn write_blob<'a>(
                &'a self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a str,
                _: &'a str,
                _: &'a [u8],
                _: bool,
            ) -> SourceFuture<'a, ()> {
                Box::pin(async { Ok(()) })
            }
        }

        impl BlobPort for CloudPhotos {
            fn upload<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a str,
                _: &'a str,
                _: Vec<u8>,
            ) -> RemoteFuture<'a, BlobReceipt> {
                unsupported()
            }

            fn download<'a>(
                &'a mut self,
                source: &'a AuthorizedBlobSource,
                _: &'a str,
            ) -> RemoteFuture<'a, Vec<u8>> {
                self.0.requests.borrow_mut().push(source.clone());
                Box::pin(async { Ok(self.0.png.clone()) })
            }

            fn delete<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a str,
            ) -> RemoteFuture<'a, BlobReceipt> {
                unsupported()
            }
        }

        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            5,
            10,
            image::Rgba([180, 36, 57, 255]),
        ))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
        let photos = Rc::new(PhotoSource {
            png: png.into_inner(),
            requests: RefCell::default(),
        });
        let key = compute_blob_key(&photos.png);
        let backend = Rc::new(FakeBackend::default());
        for id in ["local-photo", "remote-photo"] {
            backend.workspaces.borrow_mut().push(RemoteWorkspace {
                id: id.into(),
                name: "Design Lab".into(),
                read_only: true,
            });
            backend.root_snapshots.borrow_mut().insert(
                id.into(),
                Ok(Some(root_update_with_profile(id, "Design Lab", Some(&key)))),
            );
        }
        let (platform, app, handle, _) = open_signed_in_shell(backend.clone());
        app.update(|app| {
            handle
                .update(app, |view, _, cx| {
                    view.collab_runtime.workspace_profile_store = Some(photos.clone());
                    let photos = photos.clone();
                    view.collab_runtime.workspace_blob_ports =
                        Some(Rc::new(move || Box::new(CloudPhotos(photos.clone()))));
                    view.sync_cloud_workspace_names(cx);
                })
                .unwrap();
        });
        platform.run_until_parked();
        app.update(|app| {
            handle
                .update(app, |view, _, cx| {
                    use crate::cloud::workspace_avatar::WorkspaceAvatarRow;

                    let rows = ["local-photo", "remote-photo"]
                        .map(|id| WorkspaceAvatarRow::Cloud(scope(), id.into()));
                    view.load_workspace_avatars(&rows, cx);
                })
                .unwrap();
        });
        platform.run_until_parked();
        assert_eq!(
            *photos.requests.borrow(),
            vec![AuthorizedBlobSource::Current(
                DocAddress::from_workspace_storage_key(scope(), "remote-photo", "remote-photo")
                    .unwrap(),
            )],
        );
        app.update(|app| {
            handle
                .update(app, |view, _, _| {
                    for id in ["local-photo", "remote-photo"] {
                        assert_eq!(backend.snapshot_counts.borrow().get(id), Some(&1));
                        let image = view
                            .cloud
                            .workspace_avatar_image(&view.state.store, Some(&scope()), id)
                            .unwrap();
                        assert_eq!(image.size(0), ui::size(64.into(), 128.into()));
                    }
                })
                .unwrap();
        });
    }

    #[test]
    fn cloud_workspace_names_hydrate_concurrently_with_cache_and_untitled_fallback() {
        let gate = Rc::new(Gate::default());
        let backend = Rc::new(FakeBackend {
            snapshot_gate: Some(gate.clone()),
            ..Default::default()
        });
        backend.cached_store.borrow_mut().insert(
            (scope(), "b894e768-1355-4000-8000-000000000001".into()),
            "Cached Old Name".into(),
        );
        *backend.workspaces.borrow_mut() = vec![
            RemoteWorkspace {
                id: "b894e768-1355-4000-8000-000000000001".into(),
                name: UNTITLED_WORKSPACE_NAME.into(),
                read_only: false,
            },
            RemoteWorkspace {
                id: "b894e768-1355-4000-8000-000000000002".into(),
                name: "b894e768-1355-4000-8000-000000000002".into(),
                read_only: false,
            },
            RemoteWorkspace {
                id: "b894e768-1355-4000-8000-000000000003".into(),
                name: UNTITLED_WORKSPACE_NAME.into(),
                read_only: false,
            },
        ];
        backend.root_snapshots.borrow_mut().insert(
            "b894e768-1355-4000-8000-000000000001".into(),
            Ok(Some(root_update_with_name(
                "b894e768-1355-4000-8000-000000000001",
                "AFFiNE Cloud Docs",
            ))),
        );
        backend.root_snapshots.borrow_mut().insert(
            "b894e768-1355-4000-8000-000000000002".into(),
            Ok(Some(root_update_with_name(
                "b894e768-1355-4000-8000-000000000002",
                "Design Studio",
            ))),
        );
        backend
            .root_snapshots
            .borrow_mut()
            .insert("b894e768-1355-4000-8000-000000000003".into(), Ok(None));

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        let before: Vec<String> = app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.sync_cloud_workspace_names(cx);
                    view.cloud.accounts[&scope()]
                        .workspaces
                        .iter()
                        .map(|ws| ws.name.clone())
                        .collect()
                })
                .expect("view")
        });
        assert_eq!(before, ["Cached Old Name", "Untitled", "Untitled"]);

        gate.release();
        platform.run_until_parked();

        let after: Vec<String> = app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    view.cloud.accounts[&scope()]
                        .workspaces
                        .iter()
                        .map(|ws| ws.name.clone())
                        .collect()
                })
                .expect("view")
        });
        assert_eq!(after, ["AFFiNE Cloud Docs", "Design Studio", "Untitled"]);
        assert_eq!(
            backend
                .cached_store
                .borrow()
                .get(&(scope(), "b894e768-1355-4000-8000-000000000002".into()))
                .map(String::as_str),
            Some("Design Studio")
        );

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| view.sign_out_cloud(scope(), None, cx))
                .expect("view")
        });
        platform.run_until_parked();
        assert!(backend.cached_store.borrow().is_empty());
    }

    #[test]
    fn cloud_workspace_switch_mounts_cloud_workspace_and_surfaces_open_failures() {
        let backend = Rc::new(FakeBackend::default());
        let remote_id = "b894e768-1355-4000-8000-0000000000aa";
        *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
            id: remote_id.into(),
            name: UNTITLED_WORKSPACE_NAME.into(),
            read_only: false,
        }];
        *backend.open_result.borrow_mut() = Some(Err("IndexedDB blocked".into()));

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        let local_id = app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let local_id = view.state.store.active_workspace().id.clone();
                    view.select_cloud_workspace(
                        scope(),
                        remote_id.into(),
                        UNTITLED_WORKSPACE_NAME.into(),
                        cx,
                    );
                    local_id
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert_eq!(view.state.store.active_workspace().id, local_id);
                    assert_eq!(
                        view.state.store.active_workspace().kind,
                        WorkspaceKind::Local
                    );
                    let err = view
                        .cloud
                        .workspace_error
                        .as_deref()
                        .expect("workspace open error must be visible");
                    assert!(err.contains("IndexedDB blocked"), "{err}");
                })
                .expect("view")
        });

        *backend.open_result.borrow_mut() =
            Some(Ok(root_update_with_name(remote_id, "Team Cloud Workspace")));
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.select_cloud_workspace(
                        scope(),
                        remote_id.into(),
                        UNTITLED_WORKSPACE_NAME.into(),
                        cx,
                    );
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    let active = view.state.store.active_workspace();
                    assert_eq!(active.kind, WorkspaceKind::Cloud);
                    assert_eq!(active.id, cloud_shell_workspace_id(&scope(), remote_id));
                    assert_eq!(active.name, "Team Cloud Workspace");
                    assert!(view.cloud.workspace_error.is_none());
                    assert!(
                        view.state
                            .store
                            .docs
                            .values()
                            .any(|doc| doc.meta.title == "Cloud Architecture Spec")
                    );
                    assert_eq!(
                        view.cloud.accounts[&scope()].workspaces[0].name,
                        "Team Cloud Workspace"
                    );
                })
                .expect("view")
        });
    }

    #[test]
    fn in_flight_sign_out_late_reply_does_not_pollute_fetched_or_cache() {
        let gate = Rc::new(Gate::default());
        let backend = Rc::new(FakeBackend {
            snapshot_gate: Some(gate.clone()),
            ..Default::default()
        });
        let ws_id = "ws-signout-race";
        *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
            id: ws_id.into(),
            name: ws_id.into(),
            read_only: false,
        }];
        backend.root_snapshots.borrow_mut().insert(
            ws_id.into(),
            Ok(Some(root_update_with_name(ws_id, "Stale Name"))),
        );

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.sync_cloud_workspace_names(cx);
                    assert!(
                        view.cloud
                            .workspace_names
                            .in_flight_index(&(scope(), ws_id.into()))
                            .is_some()
                    );
                    view.sign_out_cloud(scope(), None, cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        gate.release();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(view.cloud.workspace_names.fetched.is_empty());
                    assert!(view.cloud.workspace_names.names.is_empty());
                    assert!(backend.cached_store.borrow().is_empty());
                })
                .expect("view")
        });
    }

    #[test]
    fn stale_generation_reply_preserves_newer_in_flight_and_cache_on_resign_in() {
        let gate1 = Rc::new(Gate::default());
        let gate2 = Rc::new(Gate::default());
        let backend = Rc::new(FakeBackend::default());
        backend.snapshot_gates.borrow_mut().push(gate1.clone());
        backend.snapshot_gates.borrow_mut().push(gate2.clone());
        let ws_id = "ws-resignin-race";
        *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
            id: ws_id.into(),
            name: ws_id.into(),
            read_only: false,
        }];
        backend.root_snapshots.borrow_mut().insert(
            ws_id.into(),
            Ok(Some(root_update_with_name(ws_id, "Old Session Name"))),
        );

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        let first_req_id = app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.sync_cloud_workspace_names(cx);
                    *view
                        .cloud
                        .workspace_names
                        .in_flight_request(&(scope(), ws_id.into()))
                        .expect("first in-flight request")
                })
                .expect("view")
        });

        // Simulate sign-out + re-sign-in with bumped auth generation and new snapshot value.
        backend.root_snapshots.borrow_mut().insert(
            ws_id.into(),
            Ok(Some(root_update_with_name(ws_id, "Fresh Session Name"))),
        );
        let second_req_id = app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.clear_cloud_workspace_names_for_scope(&scope(), cx);
                    view.cloud.auth_generations.insert(scope(), 2);
                    view.sync_cloud_workspace_names(cx);
                    *view
                        .cloud
                        .workspace_names
                        .in_flight_request(&(scope(), ws_id.into()))
                        .expect("second in-flight request")
                })
                .expect("view")
        });
        assert_ne!(first_req_id, second_req_id);

        // Old generation reply arrives while second request is still in flight.
        gate1.release();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert_eq!(
                        view.cloud
                            .workspace_names
                            .in_flight_request(&(scope(), ws_id.into())),
                        Some(&second_req_id),
                        "stale reply must not remove newer in-flight tracking"
                    );
                    assert!(view.cloud.workspace_names.fetched.is_empty());
                    assert!(backend.cached_store.borrow().is_empty());
                })
                .expect("view")
        });

        // Now second generation reply arrives and populates cache.
        gate2.release();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(view.cloud.workspace_names.in_flight.is_empty());
                    assert_eq!(
                        view.cloud.accounts[&scope()].workspaces[0].name,
                        "Fresh Session Name"
                    );
                    assert_eq!(
                        backend
                            .cached_store
                            .borrow()
                            .get(&(scope(), ws_id.into()))
                            .map(String::as_str),
                        Some("Fresh Session Name")
                    );
                })
                .expect("view")
        });
    }

    #[test]
    fn deleted_workspace_late_reply_does_not_write_cache_or_fetched() {
        let gate = Rc::new(Gate::default());
        let backend = Rc::new(FakeBackend {
            snapshot_gate: Some(gate.clone()),
            ..Default::default()
        });
        let ws_id = "ws-deleted-midflight";
        *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
            id: ws_id.into(),
            name: ws_id.into(),
            read_only: false,
        }];
        backend.root_snapshots.borrow_mut().insert(
            ws_id.into(),
            Ok(Some(root_update_with_name(ws_id, "Ghost Workspace"))),
        );

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.sync_cloud_workspace_names(cx);
                    if let Some(account) = view.cloud.accounts.get_mut(&scope()) {
                        account.workspaces.clear();
                    }
                })
                .expect("view")
        });

        gate.release();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(view.cloud.workspace_names.fetched.is_empty());
                    assert!(view.cloud.workspace_names.names.is_empty());
                    assert!(backend.cached_store.borrow().is_empty());
                })
                .expect("view")
        });
    }

    #[test]
    fn transient_snapshot_error_does_not_lock_out_fetched_and_retries_cleanly() {
        let backend = Rc::new(FakeBackend::default());
        let ws_id = "ws-transient-retry";
        *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
            id: ws_id.into(),
            name: ws_id.into(),
            read_only: false,
        }];
        backend
            .root_snapshots
            .borrow_mut()
            .insert(ws_id.into(), Err(RemoteError::TransientNetwork));

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| view.sync_cloud_workspace_names(cx))
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert!(
                        !view
                            .cloud
                            .workspace_names
                            .fetched
                            .contains(&(scope(), ws_id.into())),
                        "transient error must not permanently mark workspace as fetched"
                    );
                    assert!(
                        view.cloud
                            .workspace_names
                            .failed
                            .contains(&(scope(), ws_id.into())),
                        "transient error must record workspace as failed for the current round"
                    );
                    assert_eq!(
                        view.cloud.accounts[&scope()].workspaces[0].name,
                        UNTITLED_WORKSPACE_NAME
                    );
                    // Subsequent render frames must not re-fire failed fetches before a refresh.
                    view.sync_cloud_workspace_names(cx);
                    view.sync_cloud_workspace_names(cx);
                })
                .expect("view")
        });
        platform.run_until_parked();
        assert_eq!(
            backend.snapshot_counts.borrow().get(ws_id).copied(),
            Some(1),
            "render-driven sync must not storm retries for a failed workspace"
        );

        backend.root_snapshots.borrow_mut().insert(
            ws_id.into(),
            Ok(Some(root_update_with_name(ws_id, "Recovered Workspace"))),
        );
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.cloud.workspace_names.reset_fetches();
                    view.sync_cloud_workspace_names(cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(
                        view.cloud
                            .workspace_names
                            .fetched
                            .contains(&(scope(), ws_id.into()))
                    );
                    assert!(
                        !view
                            .cloud
                            .workspace_names
                            .failed
                            .contains(&(scope(), ws_id.into()))
                    );
                    assert_eq!(
                        view.cloud.accounts[&scope()].workspaces[0].name,
                        "Recovered Workspace"
                    );
                })
                .expect("view")
        });
        assert_eq!(
            backend.snapshot_counts.borrow().get(ws_id).copied(),
            Some(2)
        );
    }

    #[test]
    fn workspace_snapshot_failures_retry_only_after_refresh_or_auth_change() {
        for name in [UNTITLED_WORKSPACE_NAME, "Named Workspace"] {
            let first = Rc::new(Gate::default());
            let refreshed = Rc::new(Gate::default());
            let backend = Rc::new(FakeBackend {
                snapshot_gates: RefCell::new(vec![first.clone(), refreshed.clone()]),
                // Hold unexpected retries so a regression fails the count instead of spinning.
                snapshot_gate: Some(Rc::new(Gate::default())),
                ..Default::default()
            });
            let ws_id = "ws-retry";
            let key = (scope(), ws_id.to_owned());
            *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
                id: ws_id.into(),
                name: name.into(),
                read_only: false,
            }];
            backend
                .root_snapshots
                .borrow_mut()
                .insert(ws_id.into(), Err(RemoteError::TransientNetwork));

            let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
            let update =
                |f: &mut dyn FnMut(&mut DesktopShellView, &mut Context<DesktopShellView>)| {
                    app.update(|cx| handle.update(cx, |view, _, cx| f(view, cx)).expect("view"));
                    platform.run_until_parked();
                };
            let requests = || backend.snapshot_counts.borrow().get(ws_id).copied();

            update(&mut |view, cx| {
                view.sync_cloud_workspace_names(cx);
            });
            assert_eq!(requests(), Some(1), "{name}: first request");

            first.release();
            platform.run_until_parked();
            assert_eq!(requests(), Some(1), "{name}: after first failure");
            update(&mut |view, cx| {
                assert!(view.cloud.workspace_names.failed.contains(&key));
                view.sync_cloud_workspace_names(cx);
            });
            assert_eq!(requests(), Some(1), "{name}: after the next sync");

            update(&mut |view, cx| {
                view.cloud.workspace_names.reset_fetches();
                view.sync_cloud_workspace_names(cx);
            });
            assert_eq!(requests(), Some(2), "{name}: after explicit refresh");
            refreshed.release();
            platform.run_until_parked();
            assert_eq!(requests(), Some(2), "{name}: after refresh failure");

            update(&mut |view, cx| {
                assert!(view.cloud.workspace_names.failed.contains(&key));
                let generation = view.cloud.auth_generations.entry(scope()).or_default();
                *generation += 1;
                view.sync_cloud_workspace_names(cx);
            });
            assert_eq!(requests(), Some(3), "{name}: after auth generation change");
        }
    }

    #[test]
    fn dual_concurrent_snapshot_errors_do_not_ping_pong_and_retry_on_explicit_refresh() {
        let gate_a = Rc::new(Gate::default());
        let gate_b = Rc::new(Gate::default());
        let backend = Rc::new(FakeBackend::default());
        backend.snapshot_gates.borrow_mut().push(gate_a.clone());
        backend.snapshot_gates.borrow_mut().push(gate_b.clone());
        *backend.workspaces.borrow_mut() = vec![
            RemoteWorkspace {
                id: "ws-a".into(),
                name: "ws-a".into(),
                read_only: false,
            },
            RemoteWorkspace {
                id: "ws-b".into(),
                name: "ws-b".into(),
                read_only: false,
            },
        ];
        backend
            .root_snapshots
            .borrow_mut()
            .insert("ws-a".into(), Err(RemoteError::TransientNetwork));
        backend
            .root_snapshots
            .borrow_mut()
            .insert("ws-b".into(), Err(RemoteError::TransientNetwork));

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.sync_cloud_workspace_names(cx);
                    assert_eq!(view.cloud.workspace_names.in_flight.len(), 2);
                })
                .expect("view")
        });
        platform.run_until_parked();
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-a").copied(),
            Some(1)
        );
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-b").copied(),
            Some(1)
        );

        // Fail ws-a while ws-b is still in flight, then fail ws-b. Neither may re-trigger the other.
        gate_a.release();
        platform.run_until_parked();
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-a").copied(),
            Some(1)
        );
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-b").copied(),
            Some(1)
        );

        gate_b.release();
        platform.run_until_parked();
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-a").copied(),
            Some(1),
            "ws-b failure must not re-dispatch failed ws-a"
        );
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-b").copied(),
            Some(1),
            "ws-a failure must not re-dispatch failed ws-b"
        );

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert!(view.cloud.workspace_names.in_flight.is_empty());
                    assert_eq!(view.cloud.workspace_names.failed.len(), 2);
                    // Repeated render syncs must stay bounded at 1 request each.
                    view.sync_cloud_workspace_names(cx);
                    view.sync_cloud_workspace_names(cx);
                })
                .expect("view")
        });
        platform.run_until_parked();
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-a").copied(),
            Some(1)
        );
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-b").copied(),
            Some(1)
        );

        // Explicit online catalog refresh clears failed and retries both cleanly.
        backend.root_snapshots.borrow_mut().insert(
            "ws-a".into(),
            Ok(Some(root_update_with_name("ws-a", "Alpha"))),
        );
        backend.root_snapshots.borrow_mut().insert(
            "ws-b".into(),
            Ok(Some(root_update_with_name("ws-b", "Beta"))),
        );
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| view.web_cloud_online(cx))
                .expect("view")
        });
        platform.run_until_parked();

        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-a").copied(),
            Some(2)
        );
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-b").copied(),
            Some(2)
        );
        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(view.cloud.workspace_names.failed.is_empty());
                    assert_eq!(view.cloud.accounts[&scope()].workspaces[0].name, "Alpha");
                    assert_eq!(view.cloud.accounts[&scope()].workspaces[1].name, "Beta");
                })
                .expect("view")
        });
    }

    #[test]
    fn workspace_name_store_writes_only_when_cached_name_changes() {
        let backend = Rc::new(FakeBackend::default());
        let remote_id = "ws-write-once";
        *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
            id: remote_id.into(),
            name: remote_id.into(),
            read_only: false,
        }];
        *backend.open_result.borrow_mut() = Some(Ok(root_update_with_name(remote_id, "Alpha")));

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.select_cloud_workspace(scope(), remote_id.into(), "Alpha".into(), cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert_eq!(backend.save_count.get(), 1);
                    assert_eq!(backend.remove_count.get(), 0);

                    // Repeated same-value updates and per-frame active sync must perform zero writes.
                    for _ in 0..5 {
                        assert!(!view.record_cloud_workspace_name(&scope(), remote_id, "Alpha"));
                        assert!(!view.sync_active_cloud_workspace_name());
                    }
                    assert_eq!(backend.save_count.get(), 1);
                    assert_eq!(backend.remove_count.get(), 0);

                    // Changing the cached name writes exactly once.
                    assert!(view.record_cloud_workspace_name(&scope(), remote_id, "Beta"));
                    for _ in 0..3 {
                        assert!(!view.record_cloud_workspace_name(&scope(), remote_id, "Beta"));
                    }
                    assert_eq!(backend.save_count.get(), 2);
                    assert_eq!(backend.remove_count.get(), 0);

                    // Clearing the cached name removes exactly once; subsequent clears perform zero writes.
                    assert!(view.clear_cloud_workspace_name(&scope(), remote_id));
                    for _ in 0..5 {
                        assert!(!view.clear_cloud_workspace_name(&scope(), remote_id));
                    }
                    assert_eq!(backend.save_count.get(), 2);
                    assert_eq!(backend.remove_count.get(), 1);
                })
                .expect("view")
        });
    }

    #[test]
    fn active_cloud_workspace_renamed_to_untitled_clears_cached_name() {
        let backend = Rc::new(FakeBackend::default());
        let remote_id = "ws-rename-to-untitled";
        *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
            id: remote_id.into(),
            name: remote_id.into(),
            read_only: false,
        }];
        *backend.open_result.borrow_mut() = Some(Ok(root_update_with_name(remote_id, "Alpha")));

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.select_cloud_workspace(scope(), remote_id.into(), "Alpha".into(), cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert_eq!(view.state.store.active_workspace().name, "Alpha");
                    assert_eq!(
                        backend
                            .cached_store
                            .borrow()
                            .get(&(scope(), remote_id.into()))
                            .map(String::as_str),
                        Some("Alpha")
                    );
                    assert!(view.state.store.rename_workspace(UNTITLED_WORKSPACE_NAME));
                    view.sync_cloud_workspace_names(cx);
                    view.apply_cached_workspace_names();
                    assert_eq!(
                        view.state.store.active_workspace().name,
                        UNTITLED_WORKSPACE_NAME
                    );
                    assert_eq!(
                        view.cloud.accounts[&scope()].workspaces[0].name,
                        UNTITLED_WORKSPACE_NAME
                    );
                    assert!(
                        view.cloud
                            .workspace_names
                            .get(&scope(), remote_id)
                            .is_none()
                    );
                    assert!(
                        !backend
                            .cached_store
                            .borrow()
                            .contains_key(&(scope(), remote_id.into()))
                    );
                })
                .expect("view")
        });
    }

    #[test]
    fn cloud_workspace_rename_queues_remote_id_survives_cold_reopen_without_ghost_page() {
        let backend = Rc::new(FakeBackend::default());
        let remote_id = "ws-rename-remote";
        *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
            id: remote_id.into(),
            name: remote_id.into(),
            read_only: false,
        }];
        let initial_root = root_update_with_name(remote_id, "Alpha");
        *backend.open_result.borrow_mut() = Some(Ok(initial_root.clone()));

        let (platform, app, handle, _window) = open_signed_in_shell(backend);
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.select_cloud_workspace(scope(), remote_id.into(), "Alpha".into(), cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    let shell_id = cloud_shell_workspace_id(&scope(), remote_id);
                    assert_eq!(view.state.store.active_workspace().id, shell_id);
                    assert_ne!(shell_id, remote_id);

                    assert!(view.state.store.rename_workspace("Beta"));
                    let binding = view.cloud.binding.as_ref().expect("cloud binding");
                    let mut session = binding.session.lock().expect("session lock");
                    let pending_push = session.pending_push_doc_ids();
                    assert!(pending_push.iter().any(|id| id == remote_id));
                    assert!(!pending_push.iter().any(|id| id == &shell_id));

                    let updates = session.drain_persist_updates();
                    assert!(!updates.is_empty());
                    let root_updates: Vec<Vec<u8>> = updates
                        .iter()
                        .filter(|u| u.doc_id == remote_id)
                        .map(|u| u.update.clone())
                        .collect();
                    assert!(!root_updates.is_empty());
                    assert!(updates.iter().all(|u| u.doc_id != shell_id));

                    let mut root_frames = vec![initial_root.clone()];
                    root_frames.extend(root_updates);
                    let frames = StoredDocs::from([(remote_id.to_owned(), root_frames)]);
                    let cold = web_cloud_workspace(&scope(), remote_id, frames, [], [], 20)
                        .expect("cold reopen");
                    assert_eq!(
                        read_root_workspace_name(cold.bucket.directory.db().root()).as_deref(),
                        Some("Beta")
                    );
                    assert!(!cold.bucket.docs.contains_key(&shell_id));
                })
                .expect("view")
        });
    }

    #[test]
    fn lagging_rest_snapshot_does_not_overwrite_mounted_active_cloud_workspace() {
        let gate = Rc::new(Gate::default());
        let backend = FakeBackend::default();
        *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
            id: "ws-a".into(),
            name: "ws-a".into(),
            read_only: false,
        }];
        backend.root_snapshots.borrow_mut().insert(
            "ws-a".into(),
            Ok(Some(root_update_with_name("ws-a", "Alpha"))),
        );
        backend.snapshot_gates.borrow_mut().push(gate.clone());
        *backend.open_result.borrow_mut() = Some(Ok(root_update_with_name("ws-a", "Alpha")));
        let backend = Rc::new(backend);

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.sync_cloud_workspace_names(cx);
                    assert_eq!(view.cloud.workspace_names.in_flight.len(), 1);
                    view.select_cloud_workspace(scope(), "ws-a".into(), "Alpha".into(), cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(view.state.store.rename_workspace("Beta"));
                    assert!(view.sync_active_cloud_workspace_name());
                })
                .expect("view")
        });

        gate.release();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    assert_eq!(view.state.store.active_workspace().name, "Beta");
                    assert_eq!(view.cloud.accounts[&scope()].workspaces[0].name, "Beta");
                    assert_eq!(
                        backend
                            .cached_store
                            .borrow()
                            .get(&(scope(), "ws-a".into()))
                            .map(String::as_str),
                        Some("Beta")
                    );

                    // Resetting fetches while mounted must not dispatch a REST snapshot for the active workspace.
                    view.cloud.workspace_names.reset_fetches();
                    view.sync_cloud_workspace_names(cx);
                })
                .expect("view")
        });
        platform.run_until_parked();
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-a").copied(),
            Some(1)
        );
    }

    #[test]
    fn workspace_avatar_drops_catalog_snapshot_that_predates_a_mounted_edit_and_switch() {
        let gate = Rc::new(Gate::default());
        let backend = Rc::new(FakeBackend::default());
        let id = "ws-a";
        let old_key = compute_blob_key(b"old avatar");
        let new_key = compute_blob_key(b"new avatar");
        let original = root_update_with_profile(id, "Design Lab", Some(&old_key));
        backend.workspaces.borrow_mut().push(RemoteWorkspace {
            id: id.into(),
            name: "Design Lab".into(),
            read_only: false,
        });
        backend
            .root_snapshots
            .borrow_mut()
            .insert(id.into(), Ok(Some(original.clone())));
        backend.snapshot_gates.borrow_mut().push(gate.clone());
        *backend.open_result.borrow_mut() = Some(Ok(original));

        let (platform, app, handle, _) = open_signed_in_shell(backend.clone());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.sync_cloud_workspace_names(cx);
                    assert_eq!(view.cloud.workspace_names.in_flight.len(), 1);
                    view.select_cloud_workspace(scope(), id.into(), "Design Lab".into(), cx);
                })
                .unwrap();
        });
        platform.run_until_parked();

        let edited_generation = app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.state.store.set_workspace_avatar_key(&new_key).unwrap();
                    assert!(view.sync_active_cloud_workspace_name());
                    let generation = view.cloud.workspace_avatars.root_generation(&scope(), id);
                    assert!(generation.is_some());
                    view.select_local_workspace(0, false, cx);
                    assert_eq!(
                        view.state.store.active_workspace().kind,
                        crate::WorkspaceKind::Local
                    );
                    generation
                })
                .unwrap()
        });

        gate.release();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert_eq!(
                        view.cloud.workspace_avatars.root_generation(&scope(), id),
                        edited_generation
                    );
                    assert!(view.cloud.workspace_names.in_flight.is_empty());
                })
                .unwrap();
        });
        assert_eq!(backend.snapshot_counts.borrow().get(id).copied(), Some(1));
    }

    #[test]
    fn remote_cleared_meta_name_resets_active_cloud_workspace_to_untitled_and_clears_cache() {
        let backend = Rc::new(FakeBackend::default());
        let remote_id = "ws-remote-clear";
        *backend.workspaces.borrow_mut() = vec![RemoteWorkspace {
            id: remote_id.into(),
            name: remote_id.into(),
            read_only: false,
        }];
        let initial_root = root_update_with_name(remote_id, "Alpha");
        *backend.open_result.borrow_mut() = Some(Ok(initial_root.clone()));

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.select_cloud_workspace(scope(), remote_id.into(), "Alpha".into(), cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    let mut clear_doc = DocSession::<()>::with_config(
                        DocOptions::from_identity(99, remote_id.to_owned()),
                        SessionConfig {
                            undo: SessionUndoConfig::Disabled,
                        },
                    );
                    clear_doc.apply_update_v1(&initial_root).expect("seed");
                    let meta = clear_doc.ensure_root("meta", YTypeKind::Map).expect("meta");
                    clear_doc.begin_tx(SessionTxOrigin::Untracked).expect("tx");
                    clear_doc
                        .map_remove(&TypeTarget::from(meta), "name")
                        .expect("remove name");
                    clear_doc.commit_tx().expect("commit");
                    let clear_update = clear_doc.encode_update_v1().expect("encode");
                    view.state
                        .store
                        .directory
                        .db_mut()
                        .apply_remote_root_update(&clear_update)
                        .expect("apply clear");
                    view.state.store.sync_active_workspace_name_from_root();
                    assert!(view.sync_active_cloud_workspace_name());
                    assert_eq!(
                        view.state.store.active_workspace().name,
                        UNTITLED_WORKSPACE_NAME
                    );
                    assert_eq!(
                        view.cloud.accounts[&scope()].workspaces[0].name,
                        UNTITLED_WORKSPACE_NAME
                    );
                    assert!(
                        view.cloud
                            .workspace_names
                            .get(&scope(), remote_id)
                            .is_none()
                    );
                    assert!(
                        !backend
                            .cached_store
                            .borrow()
                            .contains_key(&(scope(), remote_id.into()))
                    );
                })
                .expect("view")
        });
    }

    #[test]
    fn steady_state_sync_cloud_workspace_names_short_circuits_without_redispatch() {
        let backend = Rc::new(FakeBackend::default());
        *backend.workspaces.borrow_mut() = vec![
            RemoteWorkspace {
                id: "ws-a".into(),
                name: "ws-a".into(),
                read_only: false,
            },
            RemoteWorkspace {
                id: "ws-b".into(),
                name: "ws-b".into(),
                read_only: false,
            },
        ];
        backend.root_snapshots.borrow_mut().insert(
            "ws-a".into(),
            Ok(Some(root_update_with_name("ws-a", "Alpha"))),
        );
        backend.root_snapshots.borrow_mut().insert(
            "ws-b".into(),
            Ok(Some(root_update_with_name("ws-b", "Beta"))),
        );

        let (platform, app, handle, _window) = open_signed_in_shell(backend.clone());
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.sync_cloud_workspace_names(cx);
                })
                .expect("view")
        });
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let sig = view.cloud.workspace_names.last_synced_signature;
                    assert!(sig.is_some());
                    for _ in 0..10 {
                        view.sync_cloud_workspace_names(cx);
                        assert_eq!(view.cloud.workspace_names.last_synced_signature, sig);
                    }
                })
                .expect("view")
        });
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-a").copied(),
            Some(1)
        );
        assert_eq!(
            backend.snapshot_counts.borrow().get("ws-b").copied(),
            Some(1)
        );
    }
}
