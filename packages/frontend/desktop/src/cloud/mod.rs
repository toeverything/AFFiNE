//! Desktop account, workspace, and collaboration state.

pub(crate) mod chrome;
mod controller;
mod deployment;
mod input;
#[cfg(not(target_family = "wasm"))]
mod loopback;
mod migration;
mod shell;
#[cfg(not(target_family = "wasm"))]
mod vault;
pub(crate) mod view;
#[cfg(target_arch = "wasm32")]
pub(crate) mod web;

pub use controller::{DesktopCloud, DesktopCloudHost, DesktopCloudServices, DesktopSignInAction};
pub use deployment::DesktopReleaseChannel;
#[cfg(not(target_family = "wasm"))]
pub use loopback::{DesktopOAuthCallback, DesktopOAuthListener};
pub use migration::{DesktopMigration, DesktopMigrationHost};
#[cfg(not(target_family = "wasm"))]
pub use vault::{DesktopCredentialCipher, DesktopFileCredentialVault, DesktopInstanceLock};

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};

use affine_client::{
    WorkspaceSession, WorkspaceSyncStatus,
    auth::{AccountAccess, SignInStep, SignOutChoice},
    enable_cloud::EnableCloudPhase,
    remote::{AccountProfile, LoginMethod, RemoteError, RemoteWorkspace},
    server::ServerEntry,
    space_sync::Collaborator,
};
use affine_store::{AccountScope, CanonicalOrigin};
use sha2::{Digest, Sha256};

use crate::{DesktopDocStore, DesktopWorkspace, WorkspaceKind};

/// Platform delivery for a flow that the shell already opened.
pub enum DesktopAuthCallback {
    OAuth { code: String, state: String },
    MagicLink { email: String, code: String },
    Captcha(affine_client::remote::CaptchaProof),
}

#[derive(Clone, Default)]
pub struct DesktopCloudAccount {
    pub profile: Option<AccountProfile>,
    pub workspaces: Vec<RemoteWorkspace>,
}

#[derive(Default)]
pub struct DesktopCloudState {
    pub(crate) pending_errors: VecDeque<(AccountScope, Option<String>, RemoteError)>,
    pub(crate) native: bool,
    pub(crate) servers: Vec<ServerEntry>,
    pub(crate) accounts: BTreeMap<AccountScope, DesktopCloudAccount>,
    pub(crate) access: BTreeMap<AccountScope, AccountAccess>,
    pub(crate) workspace_access: BTreeMap<(AccountScope, String), AccountAccess>,
    pub(crate) active_scope: Option<AccountScope>,
    pub(crate) mounted_keys: BTreeMap<(AccountScope, String), String>,
    pub(crate) binding: Option<CloudBinding>,
    pub(crate) dialog: Option<CloudDialog>,
    pub(crate) dialog_revision: u64,
    pub(crate) move_request: Option<CloudMoveRequest>,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
    pub(crate) wake_sign_in_for_cloud: bool,
    pub(crate) migration_phase: Option<EnableCloudPhase>,
    pub(crate) migration_cancel: bool,
    pub(crate) migration_candidates: Vec<String>,
}

pub(crate) struct CloudBinding {
    pub scope: AccountScope,
    pub remote_id: String,
    pub shell_id: String,
    pub session: Arc<Mutex<WorkspaceSession>>,
    pub doc_id: Option<String>,
    pub collaborators: Vec<Collaborator>,
}

/// An account-scoped replica supplied by the host. The shell and the host share the
/// session and editor queue so the mounted editor uses the same writer as sync.
pub struct DesktopCloudWorkspace {
    pub session: Arc<Mutex<WorkspaceSession>>,
    pub editor_updates: crate::doc_store::PendingUpdates,
    pub bucket: crate::doc_store::WorkspaceBucket,
}

#[derive(Clone)]
pub(crate) struct CloudMoveRequest {
    pub scope: AccountScope,
    pub local_id: String,
    pub name: String,
}

pub(crate) enum CloudDialog {
    SignIn {
        origin: CanonicalOrigin,
        required_scope: Option<AccountScope>,
        step: SignInStep,
        methods: Vec<LoginMethod>,
        email: String,
        oauth_error: bool,
    },
    AddServer,
    SignOut {
        scope: AccountScope,
        pending_count: usize,
        choice: Option<SignOutChoice>,
    },
    EnableCloud,
}

impl DesktopCloudState {
    fn register_workspace(
        &mut self,
        store: &mut DesktopDocStore,
        scope: &AccountScope,
        id: &str,
        name: String,
    ) -> (usize, String) {
        // A shell key also scopes parked tabs and editor caches.
        let mut hash = Sha256::new();
        for value in [scope.origin.as_str(), &scope.user_id, id] {
            hash.update(value.len().to_le_bytes());
            hash.update(value);
        }
        let shell_id = format!("cloud-{:x}", hash.finalize());
        let index = store
            .workspaces
            .iter()
            .position(|entry| entry.id == shell_id)
            .unwrap_or_else(|| {
                let index = store.workspaces.len();
                store.workspaces.push(DesktopWorkspace {
                    id: shell_id.clone(),
                    name,
                    kind: WorkspaceKind::Cloud,
                });
                index
            });
        self.mounted_keys
            .insert((scope.clone(), id.to_owned()), shell_id.clone());
        (index, shell_id)
    }

    pub fn access(&self, scope: &AccountScope) -> AccountAccess {
        self.access
            .get(scope)
            .copied()
            .unwrap_or(AccountAccess::SignedOut)
    }

    pub(crate) fn active_access(&self, shell_id: &str) -> Option<AccountAccess> {
        let binding = self
            .binding
            .as_ref()
            .filter(|binding| binding.shell_id == shell_id)?;
        let account = self.access(&binding.scope);
        let sealed = self
            .workspace_access
            .get(&(binding.scope.clone(), binding.remote_id.clone()))
            == Some(&AccountAccess::Sealed);
        Some(if sealed {
            AccountAccess::Sealed
        } else {
            account
        })
    }

    pub fn workspace_status(&self, shell_id: &str) -> Option<WorkspaceSyncStatus> {
        self.binding
            .as_ref()
            .filter(|binding| binding.shell_id == shell_id)
            .and_then(|binding| {
                binding
                    .session
                    .try_lock()
                    .ok()
                    .map(|session| session.sync_status())
            })
    }
}
