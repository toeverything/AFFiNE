//! Desktop account, workspace, and collaboration state.

pub(crate) mod chrome;
pub mod collab;
mod controller;
mod deployment;
mod history_ops;
pub(crate) mod input;
mod invite_ops;
mod leave_ops;
#[cfg(not(target_family = "wasm"))]
mod loopback;
mod members_ops;
mod migration;
pub mod public_reader;
mod replica_clock;
mod share_ops;
mod shell;
mod sign_in_view;
#[cfg(not(target_family = "wasm"))]
mod vault;
pub(crate) mod view;
#[cfg(target_arch = "wasm32")]
pub mod web;
pub mod web_replica;

pub use collab::{
    DesktopCollabPorts, DesktopCollabState, DesktopCopyBlobs, DesktopLocalCopyHost,
    HistoryModalState, HistoryTab, InviteModalState, InviteOutcomeKind, LeaveWorkspaceChoice,
    MembersPanelState, SharePublishState,
};
pub use controller::{DesktopCloud, DesktopCloudHost, DesktopCloudServices, DesktopSignInAction};
pub use deployment::DesktopReleaseChannel;
#[cfg(not(target_family = "wasm"))]
pub use loopback::{DesktopOAuthCallback, DesktopOAuthListener};
pub use migration::{DesktopMigration, DesktopMigrationHost};
pub use public_reader::{
    PUBLIC_SECTION_PAGE_SIZE, PublicDocView, PublicParagraph, PublicReaderState, PublicReaderView,
};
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
pub use affine_store::{AccountScope, CanonicalOrigin};
#[cfg(target_arch = "wasm32")]
pub use affine_store::{
    DocAddress, IdConverter, PeerSyncEvent, PeerSyncState, SpaceKind, blob::BlobSource,
};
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
    pub(super) retry_web_catalog: bool,
    #[cfg(target_arch = "wasm32")]
    pub(super) web_storage_failed: bool,
    #[cfg(target_arch = "wasm32")]
    pub(super) web_sign_out_fence: Option<String>,
    pub(super) web_closed_workspaces: Vec<(AccountScope, String)>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) projected: replica_clock::ProjectedRevisions,
    pub(super) unbound_web_copies: std::collections::BTreeSet<String>,
    pub(crate) pending_errors: VecDeque<(AccountScope, Option<String>, RemoteError)>,
    pub(crate) native: bool,
    pub(crate) servers: Vec<ServerEntry>,
    pub(crate) accounts: BTreeMap<AccountScope, DesktopCloudAccount>,
    pub(crate) access: BTreeMap<AccountScope, AccountAccess>,
    pub(crate) auth_generations: BTreeMap<AccountScope, u64>,
    pub(crate) workspace_access: BTreeMap<(AccountScope, String), AccountAccess>,
    pub(crate) write_fenced_workspaces: std::collections::BTreeSet<(AccountScope, String)>,
    pub(crate) active_scope: Option<AccountScope>,
    pub(crate) mounted_keys: BTreeMap<(AccountScope, String), String>,
    pub(crate) binding: Option<CloudBinding>,
    pub(crate) dialog: Option<CloudDialog>,
    pub(crate) dialog_revision: u64,
    pub(crate) move_request: Option<CloudMoveRequest>,
    pub(crate) busy: bool,
    pub(super) sign_in_pending: bool,
    pub(super) cancel_provider_probe: Option<Box<dyn FnOnce()>>,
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
    pub editor_updates: crate::doc_store::PendingUpdates,
    pub doc_id: Option<String>,
    pub collaborators: Vec<Collaborator>,
    #[cfg(target_arch = "wasm32")]
    pub web_root_revision: Option<(u64, Vec<Option<u64>>)>,
    #[cfg(target_arch = "wasm32")]
    pub web_doc_revisions: BTreeMap<String, u64>,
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
        server_draft: Option<String>,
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

    pub fn auth_generation(&self, scope: &AccountScope) -> Option<u64> {
        self.auth_generations.get(scope).copied()
    }

    pub fn set_workspace_write_fenced(
        &mut self,
        scope: AccountScope,
        workspace_id: String,
        fenced: bool,
    ) {
        if fenced {
            self.write_fenced_workspaces.insert((scope, workspace_id));
        } else {
            self.write_fenced_workspaces.remove(&(scope, workspace_id));
        }
    }

    pub fn is_workspace_write_fenced(&self, scope: &AccountScope, workspace_id: &str) -> bool {
        if self
            .write_fenced_workspaces
            .contains(&(scope.clone(), workspace_id.to_owned()))
        {
            return true;
        }
        if matches!(
            self.access(scope),
            AccountAccess::Sealed | AccountAccess::SignedOut
        ) {
            return true;
        }
        self.workspace_access
            .get(&(scope.clone(), workspace_id.to_owned()))
            == Some(&AccountAccess::Sealed)
    }

    pub(crate) fn active_cloud_binding(&self, active_shell_id: &str) -> Option<&CloudBinding> {
        self.binding
            .as_ref()
            .filter(|binding| binding.shell_id == active_shell_id)
    }
}

pub(crate) fn has_collab_overlay(shell: &crate::DesktopShellView) -> bool {
    shell.collab.invite.is_some() || shell.collab.history.is_some() || shell.public_reader.is_open()
}

pub(crate) fn handle_collab_escape(
    shell: &mut crate::DesktopShellView,
    window: &mut ui::Window,
    cx: &mut ui::Context<crate::DesktopShellView>,
) -> bool {
    let handled = if shell.collab.invite.is_some() {
        shell.close_invite_modal(cx);
        true
    } else if shell.collab.history.is_some() {
        if !shell.collab.history.as_ref().is_some_and(|h| h.restoring) {
            shell.close_doc_history(cx);
        }
        true
    } else if shell.public_reader.is_open() {
        shell.close_public_doc(cx);
        true
    } else {
        false
    };
    if handled {
        window.prevent_default();
        cx.stop_propagation();
    }
    handled
}

pub(crate) fn render_collab_overlays(
    shell: &crate::DesktopShellView,
    size: (f32, f32),
    palette: crate::DesktopPalette,
    cx: &mut ui::Context<crate::DesktopShellView>,
) -> Vec<ui::AnyElement> {
    let mut layers = Vec::new();
    if let Some(el) = crate::views_extra::render_history_modal(shell, size, palette, cx) {
        layers.push(el);
    }
    if let Some(el) = crate::views_extra::render_invite_modal(shell, size, palette, cx) {
        layers.push(el);
    }
    if let Some(el) = crate::views_extra::render_public_doc_reader(shell, palette, cx) {
        layers.push(el);
    }
    layers
}

impl crate::DesktopShellView {
    fn save_evacuated_workspace(&mut self) {
        self.bind_evacuated_web_copy();
        self.save_local_workspaces();
    }

    fn ensure_cloud_local_workspace_session(&mut self, create: bool) -> anyhow::Result<()> {
        if create {
            return self.seed_new_local_workspace();
        }
        #[cfg(target_arch = "wasm32")]
        self.bind_web_local_copy()?;
        Ok(())
    }
}

/// Match the email syntax in the original sign-in form.
pub(super) fn valid_sign_in_email(email: &str) -> bool {
    let Some((local, domain)) = email.rsplit_once('@') else {
        return false;
    };
    let valid_local =
        if let Some(quoted) = local.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            !quoted.is_empty() && !quoted.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        } else {
            local.split('.').all(|part| {
                !part.is_empty()
                    && !part.chars().any(|ch| {
                        "<>()[]\\,;:@\"".contains(ch)
                            || (ch != '\u{85}' && ch.is_whitespace())
                            || ch == '\u{feff}'
                    })
            })
        };
    if let Some(address) = domain.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return valid_local
            && address.split('.').count() == 4
            && address.split('.').all(|part| {
                (1..=3).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
            });
    }
    let Some((host, suffix)) = domain.rsplit_once('.') else {
        return false;
    };
    valid_local
        && suffix.len() >= 2
        && suffix.bytes().all(|byte| byte.is_ascii_alphabetic())
        && host.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}
