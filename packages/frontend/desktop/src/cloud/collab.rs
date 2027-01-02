//! Collaboration port bundle and shell UI state for members, invites, publication, and history.

use std::{cell::Cell, collections::BTreeMap, rc::Rc, task::Waker};

use affine_client::{
    enable_cloud::SourceFuture,
    history::{HistoryPreviewSession, HistoryRevertSession},
    remote::{
        BlobManagementPort, BlobPort, ByteStreamPort, CatalogPort, CommentsPort, DocHistoryEntry,
        DocHistoryPort, DocHistorySnapshot, DocPublicationPort, DocShareState, InviteLinkInfo,
        InviteLinkTtl, InviteOutcome, InvitePreview, InviteToken, LinkPreviewPort,
        MemberInviteStatus, MemberQuery, NotificationsPort, OpaqueEventHub, PublicDocReader,
        RemoteError, RemoteWorkspace, WorkspaceCapabilities, WorkspaceMember, WorkspaceMembersPort,
    },
};
use affine_store::{AccountScope, CanonicalOrigin};

use super::workspace_names::WorkspaceNameStore;

pub const MEMBERS_PAGE_SIZE: u32 = 20;
pub const HISTORY_PAGE_SIZE: u32 = 20;

/// Read the members for author labels. Return the pages that arrived and any remote error.
pub(super) async fn list_doc_fact_members(
    port: &mut dyn WorkspaceMembersPort,
    scope: &AccountScope,
    workspace_id: &str,
    mut is_current: impl FnMut() -> bool,
) -> (Vec<WorkspaceMember>, Option<RemoteError>) {
    const MEMBER_NAMES_LIMIT: u32 = 200;
    let mut members = Vec::new();
    loop {
        let skip = members.len() as u32;
        let take = MEMBERS_PAGE_SIZE.min(MEMBER_NAMES_LIMIT - skip);
        let query = MemberQuery {
            skip,
            take,
            query: None,
        };
        let page = match port.list_members(scope, workspace_id, query).await {
            Ok(page) => page,
            Err(error) => return (members, Some(error)),
        };
        let empty = page.members.is_empty();
        members.extend(page.members.into_iter().take(take as usize));
        if !page.has_more || empty || members.len() as u32 == MEMBER_NAMES_LIMIT || !is_current() {
            return (members, None);
        }
    }
}

pub type DesktopCopyBlobs = Vec<(String, String, Vec<u8>)>;

/// Makes a new port for streamed responses on the server of a signed-in account, one for each
/// caller, so that no caller holds a port that another one needs.
pub type StreamPorts = Rc<dyn Fn() -> Box<dyn ByteStreamPort>>;

/// Makes a new blob management port for each request of the storage settings, so that a
/// request that a closed window drops takes no port from another one.
pub type BlobManagementPorts = Rc<dyn Fn() -> Box<dyn BlobManagementPort>>;

/// Makes a new catalog port for concurrent background workspace metadata hydration.
pub type CatalogPorts = Rc<dyn Fn() -> Box<dyn CatalogPort>>;

/// Makes a workspace blob port for each avatar download.
pub type WorkspaceBlobPorts = Rc<dyn Fn() -> Box<dyn BlobPort>>;

/// Makes an uncredentialed link preview port for bookmark and external embed reloads.
pub type LinkPreviewPorts = Rc<dyn Fn() -> Box<dyn LinkPreviewPort>>;

/// The documents and files of a local copy that the shell and its session do not hold.
#[derive(Default)]
pub struct PreparedLocalCopy {
    pub docs: BTreeMap<String, Vec<u8>>,
    pub blobs: DesktopCopyBlobs,
}

/// Host hook for persisting a local copy before leaving a cloud workspace with unsynced edits.
pub trait DesktopLocalCopyHost {
    /// Load data that the session has not downloaded before the shell takes the snapshot.
    fn prepare_local_copy<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> SourceFuture<'a, DesktopCopyBlobs> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Load the documents and the files that neither the shell nor the session holds. A host that
    /// closes idle pages without a database that the shell can read gives their stored content.
    fn prepare_local_copy_bundle<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> SourceFuture<'a, PreparedLocalCopy> {
        let blobs = self.prepare_local_copy(scope, workspace_id);
        Box::pin(async {
            Ok(PreparedLocalCopy {
                blobs: blobs.await?,
                ..PreparedLocalCopy::default()
            })
        })
    }

    /// Store `docs` (`doc_id`, Yjs V1 update) and `blobs` (`key`, `mime`, bytes) as the local
    /// workspace `local_copy_id`. Return only after the copy is durable.
    #[allow(clippy::too_many_arguments)]
    fn persist_local_copy<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        remote_workspace_id: &'a str,
        local_copy_id: &'a str,
        local_name: &'a str,
        docs: &'a [(String, Vec<u8>)],
        blobs: &'a [(String, String, Vec<u8>)],
    ) -> SourceFuture<'a, ()>;
}

/// Optional collaboration ports supplied by the composition root.
#[derive(Default)]
pub struct DesktopCollabPorts {
    pub comments: Option<Box<dyn CommentsPort>>,
    pub notifications: Option<Box<dyn NotificationsPort>>,
    pub members: Option<Box<dyn WorkspaceMembersPort>>,
    pub publication: Option<Box<dyn DocPublicationPort>>,
    pub history: Option<Box<dyn DocHistoryPort>>,
    pub public_reader: Option<Box<dyn PublicDocReader>>,
    pub local_copy_host: Option<Box<dyn DesktopLocalCopyHost>>,
    pub blob_management: Option<BlobManagementPorts>,
    /// Factory for concurrent background workspace root-name hydration.
    pub catalog_ports: Option<CatalogPorts>,
    /// Optional persistent cache for resolved cloud workspace names.
    pub workspace_name_store: Option<Box<dyn WorkspaceNameStore>>,
    pub workspace_profile_store: Option<Rc<dyn super::WorkspaceProfileStore>>,
    pub workspace_blob_ports: Option<WorkspaceBlobPorts>,
    /// The streamed responses that an app root reads through `WindowContributions`.
    pub stream_ports: Option<StreamPorts>,
    /// Uncredentialed link preview ports for bookmark and external embed reloads.
    pub link_preview_ports: Option<LinkPreviewPorts>,
    /// The custom events of the workspace connections, which an app root reads through
    /// `WindowContributions`.
    pub opaque_events: Option<OpaqueEventHub>,
}

/// Independent ports for the workspace facts that document filters and author labels use.
#[derive(Default)]
pub struct DocFactsPorts {
    pub members: Option<Box<dyn WorkspaceMembersPort>>,
    pub publication: Option<Box<dyn DocPublicationPort>>,
}

/// Owned runtime ports for authenticated collaboration flows.
/// The anonymous `PublicDocReader` is intentionally excluded and lives in `public_reader.rs`.
#[derive(Default)]
pub(crate) struct DesktopCollabRuntime {
    pub(crate) comments: Option<Box<dyn CommentsPort>>,
    pub(crate) notifications: Option<Box<dyn NotificationsPort>>,
    pub(crate) members: Option<Box<dyn WorkspaceMembersPort>>,
    pub(crate) publication: Option<Box<dyn DocPublicationPort>>,
    pub(crate) doc_facts_members: Option<Box<dyn WorkspaceMembersPort>>,
    pub(crate) doc_facts_publication: Option<Box<dyn DocPublicationPort>>,
    pub(crate) history: Option<Box<dyn DocHistoryPort>>,
    pub(crate) local_copy_host: Option<Box<dyn DesktopLocalCopyHost>>,
    pub(crate) blob_management: Option<BlobManagementPorts>,
    pub(crate) catalog_ports: Option<CatalogPorts>,
    pub(crate) workspace_name_store: Option<Box<dyn WorkspaceNameStore>>,
    pub(crate) workspace_profile_store: Option<Rc<dyn super::WorkspaceProfileStore>>,
    pub(crate) workspace_blob_ports: Option<WorkspaceBlobPorts>,
    pub(crate) stream_ports: Option<StreamPorts>,
    pub(crate) link_preview_ports: Option<LinkPreviewPorts>,
    pub(crate) opaque_events: Option<OpaqueEventHub>,
    pub(crate) catalog_changes: BTreeMap<(AccountScope, String), Option<RemoteWorkspace>>,
    pub(crate) catalog_observer: Option<ui::Subscription>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FactsKey {
    pub(super) scope: AccountScope,
    pub(super) workspace_id: String,
    pub(super) shell_id: String,
    pub(super) epoch: u64,
    pub(super) refresh: u64,
}

pub(super) struct FactsRead {
    pub(super) key: FactsKey,
    pub(super) _retry: Option<ui::Task<()>>,
}

pub(super) struct FilterMemberRead {
    pub(super) key: FactsKey,
    pub(super) owner: ui::EntityId,
    pub(super) query: String,
    pub(super) revision: u64,
    pub(super) phase: FilterMemberPhase,
}

pub(super) enum FilterMemberPhase {
    Debouncing { _timer: ui::Task<()> },
    Queued,
    Loading(Rc<FilterMemberCancel>),
    Ready(Rc<[WorkspaceMember]>),
    Failed,
}

#[derive(Default)]
pub(super) struct FilterMemberCancel {
    pub(super) cancelled: Cell<bool>,
    pub(super) waker: Cell<Option<Waker>>,
}

#[derive(Default)]
pub(crate) struct DocFactsRequests {
    pub(super) shared: Option<FactsRead>,
    pub(super) shared_filter_active: bool,
    pub(super) filter_members: Option<FilterMemberRead>,
    pub(super) filter_member_revision: u64,
    pub(super) members: Option<FactsRead>,
    pub(super) borrowed_members_port: Option<u64>,
    pub(super) refresh: u64,
    // A response must not return a port that the host has replaced.
    pub(super) ports_generation: u64,
    // Keep the changes that the share menu saw after the list request started.
    pub(super) in_flight_share_overrides: Option<BTreeMap<String, bool>>,
}

impl DocFactsRequests {
    pub(super) fn clear_filter_members(&mut self) {
        if let Some(FilterMemberRead {
            phase: FilterMemberPhase::Loading(cancel),
            ..
        }) = self.filter_members.take()
        {
            cancel.cancelled.set(true);
            if let Some(waker) = cancel.waker.take() {
                waker.wake();
            }
        }
    }

    pub(super) fn forget_reads(&mut self) {
        self.refresh = self.refresh.wrapping_add(1);
        self.shared = None;
        self.shared_filter_active = false;
        self.clear_filter_members();
        self.members = None;
        self.in_flight_share_overrides = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MemberConfirm {
    TransferOwnership {
        user_id: String,
        label: String,
    },
    RevokeMember {
        user_id: String,
        label: String,
    },
    LeaveGuard {
        scope: AccountScope,
        workspace_id: String,
        workspace_name: String,
        pending_count: usize,
        waiting: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaveWorkspaceChoice {
    WaitUntilSynced,
    SaveLocalCopyThenLeave,
    DiscardUnsyncedAndLeave,
}

#[derive(Default)]
pub struct MembersPanelState {
    pub(crate) workspace: Option<(AccountScope, String)>,
    pub(crate) capabilities: Option<WorkspaceCapabilities>,
    pub(crate) members: Vec<WorkspaceMember>,
    pub(crate) total_count: u32,
    pub(crate) has_more: bool,
    pub(crate) query: String,
    pub(crate) invite_link: Option<InviteLinkInfo>,
    pub(crate) invite_ttl: Option<InviteLinkTtl>,
    pub(crate) invite_outcomes: Vec<InviteOutcome>,
    pub(crate) busy: bool,
    pub(crate) loading: bool,
    pub(crate) copied_link: bool,
    pub(crate) error: Option<String>,
    pub(crate) notice: Option<String>,
    pub(crate) confirm: Option<MemberConfirm>,
    pub(crate) invite_clear_seq: u64,
    pub(crate) generation: u64,
}

/// Validates one email address against `0.27.5` `utils/email-regex.ts`.
pub(crate) fn is_valid_invite_email(email: &str) -> bool {
    let Some((local, domain)) = email.rsplit_once('@') else {
        return false;
    };
    let valid_local = if let Some(inner) = local.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
    {
        !inner.is_empty() && !inner.contains(['\n', '\r'])
    } else {
        !local.is_empty()
            && local.split('.').all(|part| {
                !part.is_empty()
                    && !part.chars().any(|ch| {
                        ch.is_whitespace()
                            || matches!(
                                ch,
                                '<' | '>'
                                    | '('
                                    | ')'
                                    | '['
                                    | ']'
                                    | '\\'
                                    | '.'
                                    | ','
                                    | ';'
                                    | ':'
                                    | '@'
                                    | '"'
                            )
                    })
            })
    };
    if !valid_local {
        return false;
    }
    if let Some(ip) = domain.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let mut octets = ip.split('.');
        return (0..4).all(|_| {
            octets.next().is_some_and(|o| {
                (1..=3).contains(&o.len()) && o.bytes().all(|b| b.is_ascii_digit())
            })
        }) && octets.next().is_none();
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let tld = labels[labels.len() - 1];
    tld.len() >= 2
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
        && labels[..labels.len() - 1].iter().all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Parses, validates, and case-insensitively deduplicates invite emails.
pub(crate) fn parse_invite_emails(raw: &str) -> Result<Vec<String>, String> {
    let mut seen = std::collections::HashSet::new();
    let mut emails = Vec::new();
    for item in raw
        .split(|ch: char| ch == ',' || ch == ';' || ch.is_whitespace())
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        if !is_valid_invite_email(item) {
            return Err(format!("Invalid email address: {item}"));
        }
        if seen.insert(item.to_ascii_lowercase()) {
            emails.push(item.to_owned());
        }
    }
    Ok(emails)
}

impl MembersPanelState {
    pub fn is_busy(&self) -> bool {
        self.busy || self.loading
    }

    pub fn capabilities(&self) -> Option<&WorkspaceCapabilities> {
        self.capabilities.as_ref()
    }

    pub fn members(&self) -> &[WorkspaceMember] {
        &self.members
    }

    pub fn invite_link(&self) -> Option<&InviteLinkInfo> {
        self.invite_link.as_ref()
    }

    pub fn invite_ttl(&self) -> InviteLinkTtl {
        self.invite_ttl.unwrap_or(InviteLinkTtl::OneWeek)
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn invite_outcomes(&self) -> &[InviteOutcome] {
        &self.invite_outcomes
    }

    pub fn reset_for(&mut self, scope: AccountScope, workspace_id: String) {
        self.generation = self.generation.wrapping_add(1);
        self.workspace = Some((scope, workspace_id));
        self.capabilities = None;
        self.members.clear();
        self.total_count = 0;
        self.has_more = false;
        self.invite_link = None;
        self.invite_outcomes.clear();
        self.copied_link = false;
        self.error = None;
        self.notice = None;
        self.confirm = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InviteOutcomeKind {
    Accepted(Option<String>),
    Status(MemberInviteStatus),
    AlreadyMember,
    SeatLimitReached,
    ExpiredOrRevoked,
    OtherAccount,
}

pub struct InviteModalState {
    pub origin: CanonicalOrigin,
    pub token: InviteToken,
    pub loading: bool,
    pub accepting: bool,
    pub preview: Option<InvitePreview>,
    pub outcome: Option<InviteOutcomeKind>,
    pub error: Option<String>,
    /// An accepted invitation whose result the server did not confirm yet. The next accept
    /// only reads the status for this account and workspace, and writes nothing.
    pub(crate) pending_confirmation: Option<(AccountScope, String)>,
    pub(crate) generation: u64,
}

impl InviteModalState {
    pub fn is_busy(&self) -> bool {
        self.loading || self.accepting
    }

    pub fn show_loading(&self) -> bool {
        self.loading && self.preview.is_none()
    }

    pub fn is_pending_confirmation(&self) -> bool {
        self.pending_confirmation.is_some()
    }
}

#[derive(Default)]
pub struct SharePublishState {
    pub(crate) workspace: Option<(AccountScope, String)>,
    pub(crate) doc_id: Option<String>,
    pub(crate) state: Option<DocShareState>,
    pub(crate) busy: bool,
    pub(crate) copied_public: bool,
    pub(crate) error: Option<String>,
    /// The session epoch of the account sign-in that `workspace` belongs to.
    pub(crate) epoch: u64,
}

impl SharePublishState {
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn doc_share_state(&self) -> Option<&DocShareState> {
        self.state.as_ref()
    }

    pub fn can_toggle(&self) -> bool {
        if self.busy {
            return false;
        }
        let Some(state) = &self.state else {
            return false;
        };
        if state.public {
            state.can_unpublish
        } else {
            state.can_publish
        }
    }

    pub fn can_change_mode(&self) -> bool {
        if self.busy {
            return false;
        }
        let Some(state) = &self.state else {
            return false;
        };
        state.public && state.can_publish
    }
}

pub struct HistoryModalState {
    pub scope: AccountScope,
    pub workspace_id: String,
    pub shell_workspace_id: String,
    pub doc_id: String,
    pub doc_title: String,
    pub entries: Vec<DocHistoryEntry>,
    pub has_more: bool,
    pub selected_idx: Option<usize>,
    pub pending_select_idx: Option<usize>,
    pub preview_session: HistoryPreviewSession,
    pub selected_snapshot: Option<DocHistorySnapshot>,
    pub loading_list: bool,
    pub loading_snapshot: bool,
    pub restoring: bool,
    pub confirm_restore: bool,
    pub error: Option<String>,
    pub(crate) generation: u64,
}

impl HistoryModalState {
    pub fn is_busy(&self) -> bool {
        self.loading_list || self.loading_snapshot || self.restoring
    }

    pub fn selected_entry(&self) -> Option<&DocHistoryEntry> {
        let idx = self.selected_idx?;
        self.entries.get(idx)
    }

    pub fn next_cursor(&self) -> Option<&str> {
        self.entries
            .last()
            .map(|entry| entry.opaque_version_token.as_str())
    }
}

#[derive(Default)]
pub struct DesktopCollabState {
    pub members: MembersPanelState,
    pub invite: Option<InviteModalState>,
    pub(crate) next_invite_generation: u64,
    pub(crate) pending_invite: Option<(CanonicalOrigin, InviteToken)>,
    pub(crate) invite_confirmations: BTreeMap<(AccountScope, String), String>,
    pub(crate) pending_invite_preview: Option<(AccountScope, InviteToken, u64)>,
    pub share: SharePublishState,
    /// The share menu asked for a read of its document while a request ran or before the
    /// shell had a publication port.
    pub(crate) pending_share_load: bool,
    pub history: Option<HistoryModalState>,
    pub(crate) next_history_generation: u64,
    pub(crate) pending_history_list: bool,
    pub(crate) history_recovery: HistoryRevertSession,
    pub(crate) history_recovery_key: Option<(Option<AccountScope>, String, Option<String>)>,
    pub(crate) has_members_port: bool,
    pub(crate) has_publication_port: bool,
    pub(crate) has_history_port: bool,
}
