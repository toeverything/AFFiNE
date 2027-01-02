//! Desktop account, workspace, and collaboration state.

mod account_avatar;
mod account_ops;
mod billing_ops;
pub(crate) mod chrome;
pub mod collab;
pub(crate) mod comments;
pub use comments::CommentContent;
mod controller;
mod deployment;
mod doc_facts_ops;
#[cfg(test)]
mod doc_facts_tests;
mod enable_cloud_ops;
mod history_ops;
pub(crate) mod input;
mod invite_ops;
mod last_workspace;
#[cfg(test)]
mod last_workspace_tests;
mod leave_ops;
mod license_ops;
pub(crate) mod link_preview_ops;
#[cfg(not(target_family = "wasm"))]
mod loopback;
mod members_ops;
mod migration;
pub(crate) mod notifications;
pub(crate) mod profile_image;
pub mod public_reader;
#[cfg(test)]
mod recovery_banner_tests;
mod remote_error;
#[cfg(test)]
mod remote_error_tests;
mod replica_clock;
mod revoke_ops;
mod settings_ops;
mod share_ops;
mod shell;
mod sign_in_flow;
mod sign_in_style;
mod sign_in_view;
#[cfg(test)]
mod stored_page_tests;
mod sync_progress;
#[cfg(not(target_family = "wasm"))]
mod vault;
pub(crate) mod view;
#[cfg(target_arch = "wasm32")]
pub mod web;
pub mod web_replica;
mod web_session;
pub(crate) mod workspace_avatar;
mod workspace_link;
#[cfg(test)]
mod workspace_link_tests;
mod workspace_names;
mod workspace_settings_ops;

pub(crate) use account_avatar::{avatar_image, unknown_user_avatar, user_avatar_circle};
pub use account_ops::AccountSecurityState;
pub(crate) use account_ops::DeferredAccountAction;
pub(crate) use billing_ops::{BillingEntry, BillingKey, BillingTarget, next_billing_view};
pub use billing_ops::{BillingState, INVOICE_PAGE_SIZE};
pub(crate) const PRO_CONTACT_URL: &str =
    "https://app.affine.pro/subscribe?plan=selfhost-team&from_selfhost=1";
pub use collab::{
    CatalogPorts, DesktopCollabPorts, DesktopCollabState, DesktopCopyBlobs, DesktopLocalCopyHost,
    DocFactsPorts, HistoryModalState, InviteModalState, InviteOutcomeKind, LeaveWorkspaceChoice,
    LinkPreviewPorts, MembersPanelState, PreparedLocalCopy, SharePublishState, StreamPorts,
    WorkspaceBlobPorts,
};
pub use controller::{DesktopCloud, DesktopCloudHost, DesktopSignInAction};
pub use deployment::DesktopReleaseChannel;
pub(crate) use last_workspace::CloudLinkRoute;
pub use last_workspace::{LastCloudWorkspace, LastWorkspaceStore};
pub(crate) use license_ops::{LicenseOp, LicenseOutcome};
#[cfg(not(target_family = "wasm"))]
pub use loopback::{DesktopOAuthCallback, DesktopOAuthListener};
pub use migration::{DesktopMigration, DesktopMigrationHost};
pub use public_reader::{
    PUBLIC_SECTION_PAGE_SIZE, PublicDocView, PublicParagraph, PublicReaderState, PublicReaderView,
};
pub(crate) use remote_error::{AuthErrorOrigin, RemoteErrorScope};
pub(crate) use revoke_ops::DesktopSignOutMode;
pub use revoke_ops::PendingWriteSnapshot;
pub use settings_ops::{
    AccountSettingsState, CloudSettingsState, DeleteAccountError, NotificationMail,
    NotificationSettingsState, SettingsError, WorkspaceSettingsState,
};
pub use sign_in_style::ExternalUrlObserver;
#[cfg(not(target_family = "wasm"))]
pub use vault::{DesktopCredentialCipher, DesktopFileCredentialVault, DesktopInstanceLock};
pub use workspace_avatar::WorkspaceProfileStore;
pub use workspace_link::{WorkspaceLinkDestination, WorkspaceLinkRoute, WorkspaceLinkVisit};
pub use workspace_names::WorkspaceNameStore;

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};

use affine_client::{
    WorkspaceSession, WorkspaceSyncStatus,
    auth::{AccountAccess, AuthEffect, SignInStep, SignOutChoice, SignOutProgress},
    enable_cloud::EnableCloudPhase,
    remote::{
        AccountPort, AccountProfile, CatalogPort, LoginMethod, RemoteError, RemoteWorkspace,
        ServerProbePort, SessionPort, UserSettingsPort, WorkspaceSettingsPort,
    },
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

/// Services supplied by the composition root. These ports carry domain types.
pub trait DesktopCloudServices:
    SessionPort + CatalogPort + ServerProbePort + UserSettingsPort + AccountPort + WorkspaceSettingsPort
{
}
impl<T> DesktopCloudServices for T where
    T: SessionPort
        + CatalogPort
        + ServerProbePort
        + UserSettingsPort
        + AccountPort
        + WorkspaceSettingsPort
{
}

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

impl DesktopCloudAccount {
    /// The profile name, else the email, else the user ID of `scope`.
    pub(crate) fn display_name<'a>(&'a self, scope: &'a AccountScope) -> &'a str {
        let profile = self.profile.as_ref();
        profile
            .and_then(|profile| profile.name.as_deref())
            .filter(|name| !name.trim().is_empty())
            .or_else(|| self.email())
            .unwrap_or(&scope.user_id)
    }

    pub(crate) fn email(&self) -> Option<&str> {
        let email = self.profile.as_ref()?.email.as_deref()?;
        (!email.trim().is_empty()).then_some(email)
    }
}

#[derive(Default)]
pub struct DesktopCloudState {
    pub(crate) notifications: notifications::Inbox,
    pub(crate) comments: comments::Comments,
    pub(crate) workspace_names: workspace_names::WorkspaceNameCache,
    pub(crate) workspace_avatars: workspace_avatar::WorkspaceAvatarCache,
    pub(crate) workspace_error: Option<String>,
    pub(super) retry_web_catalog: bool,
    /// The accounts sign in with the browser cookie of the page origin.
    pub(super) cookie_sessions: bool,
    /// Scheduler time of the last answer of the session endpoint, or of the last check that a
    /// refused request sent.
    pub(super) web_session_checked_ms: Option<i64>,
    /// The session check that waits for the end of the minute after the last answer.
    pub(super) web_session_recheck: Option<ui::Task<()>>,
    /// The record of the last cloud workspace that the host keeps.
    pub(super) last_workspace: Option<std::rc::Rc<dyn LastWorkspaceStore>>,
    /// The workspace that the start waits to open.
    pub(super) restore: Option<last_workspace::WorkspaceRestore>,
    /// The navigation generation: each navigation of the user increments it.
    pub(super) nav_gen: u64,
    /// The accounts whose workspace list the server answered.
    pub(super) loaded_catalogs: std::collections::BTreeSet<AccountScope>,
    /// The bound cloud workspace and the route that the shell last wrote for it.
    pub(super) saved_route: Option<(String, crate::DesktopRoute)>,
    /// The route of the `?workspace=` link of a cloud workspace, until the start takes it.
    pub(super) link_route: Option<(String, last_workspace::CloudLinkRoute)>,
    /// The route of the link that waits for the replica of the mounted workspace, and the
    /// workspace and the route of the mount.
    pub(super) pending_link_route:
        Option<(String, crate::DesktopRoute, last_workspace::CloudLinkRoute)>,
    #[cfg(target_arch = "wasm32")]
    pub(super) web_storage_failed: bool,
    #[cfg(target_arch = "wasm32")]
    pub(super) web_sign_out_fence: Option<String>,
    /// True only when a sign-out or revoke-all flow reached `SignOutProgress::SignedOut`.
    pub(super) web_sign_out_committed: bool,
    pub(super) web_closed_workspaces: Vec<(AccountScope, String)>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) projected: replica_clock::ProjectedRevisions,
    pub(super) unbound_web_copies: std::collections::BTreeSet<String>,
    pub(crate) pending_errors: VecDeque<(
        AccountScope,
        Option<AuthErrorOrigin>,
        Option<String>,
        RemoteError,
    )>,
    /// The reads of the published documents and member names of the active cloud workspace.
    pub(crate) doc_facts: collab::DocFactsRequests,
    pub(crate) native: bool,
    pub(crate) servers: Vec<ServerEntry>,
    pub(crate) accounts: BTreeMap<AccountScope, DesktopCloudAccount>,
    account_avatar: account_avatar::AccountAvatar,
    pub(crate) account_security: BTreeMap<AccountScope, AccountSecurityState>,
    pub(crate) settings: CloudSettingsState,
    pub(crate) billing: BillingState,
    /// The composition root gave the cloud a billing port.
    pub(crate) has_billing_port: bool,
    /// The composition root gave the cloud a license port.
    pub(crate) has_license_port: bool,
    /// Whether each account administers its server, for the sign-in (`session_epochs`) that
    /// read it.
    pub(crate) admin_viewers: BTreeMap<AccountScope, (u64, bool)>,
    pub(crate) session_ids: BTreeMap<AccountScope, String>,
    pub(crate) access: BTreeMap<AccountScope, AccountAccess>,
    pub(crate) auth_generations: BTreeMap<AccountScope, u64>,
    /// The sign-in of each account, the same across refreshes (`AuthCoordinator::session_epoch`).
    pub(crate) session_epochs: BTreeMap<AccountScope, u64>,
    /// Epochs whose remote revoke succeeded while local vault cleanup still remains.
    pub(crate) pending_local_cleanup: BTreeMap<AccountScope, u64>,
    /// Scopes whose sign-out dialog closed while `cloud_runtime` was checked out.
    pub(crate) pending_cancel_sign_out: std::collections::BTreeSet<AccountScope>,
    pub(crate) workspace_access: BTreeMap<(AccountScope, String), AccountAccess>,
    sync_progress: sync_progress::WorkspaceProgress,
    pub(crate) write_fenced_workspaces: std::collections::BTreeSet<(AccountScope, String)>,
    pub(crate) active_scope: Option<AccountScope>,
    pub(crate) mounted_keys: BTreeMap<(AccountScope, String), String>,
    pub(crate) binding: Option<CloudBinding>,
    pub(crate) dialog: Option<CloudDialog>,
    pub(crate) dialog_revision: u64,
    pub(crate) move_request: Option<CloudMoveRequest>,
    pub(crate) busy: bool,
    /// The runtime runs only a background read, which no user action waits for: the account
    /// settings facts, the billing of a settings page, or the capabilities of a server.
    pub(crate) background_read: bool,
    /// The one account action that waits for a background read to give the runtime back: a
    /// sign-out of this device or a sign-out of another device.
    pub(crate) deferred_sign_out: Option<(AccountScope, DeferredAccountAction)>,
    pub(super) sign_in_pending: bool,
    /// The timer that asks again for a sign-out that waits for sync. A new timer replaces it.
    sign_out_retry_task: Option<ui::Task<()>>,
    /// The timer that drives the next step of the workspace move. A new timer replaces it.
    enable_cloud_retry_task: Option<ui::Task<()>>,
    pub(super) cancel_provider_probe: Option<Box<dyn FnOnce()>>,
    pub(super) restored_features_pending: bool,
    pub(super) server_features_used: std::rc::Rc<std::cell::Cell<bool>>,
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
    pub web_doc_revisions: BTreeMap<String, (u64, u64)>,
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
        mode: DesktopSignOutMode,
        session_epoch: Option<u64>,
    },
    EnableCloud,
}

impl CloudDialog {
    /// Whether `Escape` and a press beside the card keep the dialog open. The `0.27.5` sign-in
    /// and `Enable Cloud` dialogs set `persistent`. Only their buttons close them.
    pub(crate) fn persistent(&self) -> bool {
        matches!(self, Self::SignIn { .. } | Self::EnableCloud)
    }
}

/// The workspace ID that a shell gives the workspace `id` of account `scope`. Two accounts
/// never get the same one. A host uses it to find the replica that a shell shows.
pub fn cloud_shell_workspace_id(scope: &AccountScope, id: &str) -> String {
    let mut hash = Sha256::new();
    for value in [scope.origin.as_str(), &scope.user_id, id] {
        hash.update(value.len().to_le_bytes());
        hash.update(value);
    }
    format!("cloud-{:x}", hash.finalize())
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
        let shell_id = cloud_shell_workspace_id(scope, id);
        let resolved_name = self
            .workspace_names
            .get(scope, id)
            .map(str::to_owned)
            .unwrap_or_else(|| workspace_names::normalize_workspace_name(&name, id));
        let index = if let Some(index) = store
            .workspaces
            .iter()
            .position(|entry| entry.id == shell_id)
        {
            if workspace_names::is_placeholder_workspace_name(&store.workspaces[index].name, id)
                && !workspace_names::is_placeholder_workspace_name(&resolved_name, id)
            {
                store.workspaces[index].name = resolved_name;
            }
            index
        } else {
            let index = store.workspaces.len();
            store.workspaces.push(DesktopWorkspace {
                id: shell_id.clone(),
                name: resolved_name,
                kind: WorkspaceKind::Cloud,
            });
            index
        };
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

    fn workspace_access(&self, scope: &AccountScope, id: &str) -> AccountAccess {
        if !self.workspace_access.is_empty()
            && self.workspace_access.get(&(scope.clone(), id.to_owned()))
                == Some(&AccountAccess::Sealed)
        {
            AccountAccess::Sealed
        } else {
            self.access(scope)
        }
    }

    pub(crate) fn active_access(&self, shell_id: &str) -> Option<AccountAccess> {
        let binding = self
            .binding
            .as_ref()
            .filter(|binding| binding.shell_id == shell_id)?;
        Some(self.workspace_access(&binding.scope, &binding.remote_id))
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

    /// Whether the active sign-in of `scope` administers its server, as last read.
    pub(crate) fn is_server_admin(&self, scope: &AccountScope) -> bool {
        let epoch = self.session_epochs.get(scope).copied();
        self.access(scope) == AccountAccess::Active
            && epoch.is_some_and(|epoch| self.admin_viewers.get(scope) == Some(&(epoch, true)))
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

impl crate::DesktopShellView {
    pub(crate) fn sync_discussion_views(&mut self, cx: &mut ui::Context<Self>) {
        self.sync_history_recovery_context();
        self.sync_notification_inbox(cx);
        self.sync_cloud_workspace_names(cx);
        self.sync_comments_context(cx);
        self.sync_inline_mention_context(cx);
    }
}

pub(crate) fn workbench_overlays(
    shell: &crate::DesktopShellView,
    viewport: (f32, f32),
    (sidebar_width, tab_height): (f32, f32),
    hide_popovers: bool,
    direction: ui::Direction,
    palette: crate::DesktopPalette,
    cx: &mut ui::Context<crate::DesktopShellView>,
) -> Vec<ui::AnyElement> {
    use ui::IntoElement as _;

    let mut overlays = Vec::new();
    if shell.cloud.dialog.is_some() {
        overlays.push(view::modal(palette, cx).into_any_element());
    } else {
        let superseded = hide_popovers
            || shell.collab.invite.is_some()
            || shell.collab.history.is_some()
            || shell.public_reader.is_open();
        if !superseded && shell.cloud.notifications.available() {
            let inbox = &shell.cloud.notifications;
            let current = inbox.visible.then(|| {
                let has_footer =
                    inbox.has_more() || (inbox.error.is_some() && !inbox.entries.is_empty());
                crate::views_extra::notifications::popover_rect(
                    viewport,
                    sidebar_width,
                    tab_height + 36.0,
                    shell.state.sidebar.notifications_trigger_bounds.get(),
                    inbox.entries.len(),
                    has_footer,
                )
            });
            let preset = ui_kit::motion::POPOVER_SLIDE_FADE;
            if crate::motion::policy(cx).resolve_duration_ms(preset.duration_ms) == 0.0 {
                if let Some(rect) = current {
                    overlays.push(crate::views_extra::notifications::popup(
                        shell,
                        palette,
                        rect,
                        crate::motion::OverlayPresenceStyle::STATIC,
                        cx,
                    ));
                }
            } else {
                overlays.push(crate::motion::overlay_presence_slot(
                    ("notifications-presence", cx.entity_id()),
                    current,
                    preset,
                    cx.entity(),
                    move |shell, rect, presence, cx| {
                        crate::views_extra::notifications::popup(
                            shell, palette, *rect, presence, cx,
                        )
                    },
                ));
            }
        }
    }
    overlays.extend(render_collab_overlays(
        shell, viewport, direction, palette, cx,
    ));
    overlays
}

pub(crate) fn has_collab_modal(shell: &crate::DesktopShellView) -> bool {
    shell.collab.invite.is_some() || shell.collab.history.is_some() || shell.public_reader.is_open()
}

pub(crate) fn render_collab_overlays(
    shell: &crate::DesktopShellView,
    size: (f32, f32),
    direction: ui::Direction,
    palette: crate::DesktopPalette,
    cx: &mut ui::Context<crate::DesktopShellView>,
) -> Vec<ui::AnyElement> {
    let mut layers = Vec::new();
    if let Some(el) = crate::views_extra::render_history_modal(shell, size, direction, palette, cx)
    {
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
            return self.seed_new_local_workspace_created();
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

impl DesktopCloud {
    pub async fn sign_out(
        &mut self,
        scope: &AccountScope,
        choice: Option<SignOutChoice>,
        now_ms: i64,
    ) -> anyhow::Result<SignOutProgress> {
        if self.finish_pending_revoke_cleanup(scope, now_ms).await? {
            return Ok(SignOutProgress::SignedOut {
                effects: Vec::new(),
            });
        }
        let pending = self.host.pending_changes(scope).await?;
        if pending > 0 && choice == Some(SignOutChoice::DiscardUnsyncedAndSignOut) {
            self.host
                .apply_account_effect(
                    AuthEffect::DiscardUnsynced {
                        scope: scope.clone(),
                    },
                    now_ms,
                )
                .await?;
        }
        let progress = self
            .coordinator
            .sign_out(
                self.vault.as_mut(),
                account_ops::services_mut(&mut self.services)?,
                scope,
                pending,
                choice,
            )
            .await?;
        let progress = match progress {
            SignOutProgress::SavingLocalCopy { effects } => {
                let completed = async {
                    self.apply_effects(effects, now_ms).await?;
                    self.coordinator
                        .complete_local_copy_sign_out(
                            self.vault.as_mut(),
                            account_ops::services_mut(&mut self.services)?,
                            scope,
                        )
                        .await
                        .map_err(anyhow::Error::from)
                }
                .await;
                match completed {
                    Ok(progress) => progress,
                    Err(err) => {
                        self.coordinator.cancel_pending_sign_out(scope);
                        return Err(err);
                    }
                }
            }
            progress => progress,
        };
        if let SignOutProgress::SignedOut { effects } = &progress {
            self.stop_migration(scope, true).await;
            self.accounts.remove(scope);
            self.clear_sealed_for_scope(scope);
            self.apply_effects(
                effects
                    .iter()
                    .filter(|effect| !matches!(effect, AuthEffect::DiscardUnsynced { .. }))
                    .cloned()
                    .collect(),
                now_ms,
            )
            .await?;
        }
        Ok(progress)
    }
}
