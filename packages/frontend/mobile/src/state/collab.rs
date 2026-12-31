//! Collaboration panels of the mobile shell: workspace members and invitations, the invitation
//! that a link opens, document publication, and document history. The panels keep what the
//! server last confirmed. Host ports answer through `collab_actions.rs`.

use std::collections::BTreeMap;

use affine_client::{
    HistoryDiff, HistoryPreviewSession,
    remote::{
        AcceptInviteOutcome, DocHistoryEntry, DocHistorySnapshot, DocShareState, InviteLinkInfo,
        InviteLinkTtl, InvitePreview, InviteToken, MemberActionPermissions, MemberInviteStatus,
        MemberRowAction, PublicDocAddress, RemoteError, WorkspaceCapabilities, WorkspaceMember,
        WorkspaceRole, member_action_permissions,
    },
};
use affine_i18n::Key;
use affine_store::{AccountScope, CanonicalOrigin};
use ui_i18n::Locale;

use super::{MobileAppState, MobileSheet, TextFieldState, workspace_account_scope};

/// Members that one request lists.
pub const MEMBER_PAGE_SIZE: u32 = 20;
/// History entries that one request lists.
pub const HISTORY_PAGE_SIZE: u32 = 20;

/// An answer that a panel shows below its controls.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollabMessage {
    pub text: String,
    pub error: bool,
}

impl CollabMessage {
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: true,
        }
    }
}

/// A change to one member that the member row offers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemberAction {
    Approve,
    MakeAdmin,
    MakeCollaborator,
    TransferOwner,
    Remove,
}

impl MemberAction {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::MakeAdmin => "make_admin",
            Self::MakeCollaborator => "make_collaborator",
            Self::TransferOwner => "transfer_owner",
            Self::Remove => "remove",
        }
    }

    pub fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Approve => Key::MobileCollabMemberApprove.t(locale),
            Self::MakeAdmin => Key::MobileCollabMemberMakeAdmin.t(locale),
            Self::MakeCollaborator => Key::MobileCollabMemberMakeCollaborator.t(locale),
            Self::TransferOwner => Key::MobileCollabMemberTransferOwner.t(locale),
            Self::Remove => Key::MobileCollabMemberRemove.t(locale),
        }
    }

    /// A transfer and a removal ask for a confirmation first.
    pub const fn needs_confirm(self) -> bool {
        matches!(self, Self::TransferOwner | Self::Remove)
    }

    pub const fn danger(self) -> bool {
        matches!(self, Self::Remove)
    }
}

impl From<MemberRowAction> for MemberAction {
    fn from(action: MemberRowAction) -> Self {
        match action {
            MemberRowAction::Approve => Self::Approve,
            MemberRowAction::MakeAdmin => Self::MakeAdmin,
            MemberRowAction::MakeCollaborator => Self::MakeCollaborator,
            MemberRowAction::TransferOwner => Self::TransferOwner,
            MemberRowAction::Remove => Self::Remove,
        }
    }
}

/// Steps of `Leave workspace`. A workspace with changes that have not reached the server asks
/// how to handle them, as a sign-out does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LeaveStep {
    Confirm,
    Unsynced { pending: usize },
}

/// How `Leave workspace` handles changes that have not reached the server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LeaveChoice {
    Leave,
    SaveLocalCopy,
    Discard,
}

/// The `Members` sheet of one cloud workspace.
pub struct MembersPanel {
    pub workspace_id: String,
    pub workspace_name: String,
    pub scope: AccountScope,
    pub capabilities: Option<WorkspaceCapabilities>,
    pub members: Vec<WorkspaceMember>,
    pub total_count: u32,
    pub has_more: bool,
    pub invite_link: Option<InviteLinkInfo>,
    pub link_ttl: InviteLinkTtl,
    /// The member row that shows its actions.
    pub selected: Option<usize>,
    pub confirm: Option<(usize, MemberAction)>,
    pub leave: Option<LeaveStep>,
    pub message: Option<CollabMessage>,
}

impl MembersPanel {
    /// The actions that the shared member permission matrix allows the signed-in account on
    /// the member at `idx`. An account without a user ID gets none.
    pub fn actions(&self, idx: usize) -> Vec<MemberAction> {
        self.action_permissions(idx)
            .to_actions()
            .into_iter()
            .map(MemberAction::from)
            .collect()
    }

    pub(crate) fn action_permissions(&self, idx: usize) -> MemberActionPermissions {
        match (&self.capabilities, self.members.get(idx)) {
            (Some(caps), Some(member)) if !self.scope.user_id.trim().is_empty() => {
                member_action_permissions(caps, member, &self.scope.user_id)
            }
            _ => MemberActionPermissions::default(),
        }
    }

    pub fn can_invite(&self) -> bool {
        self.capabilities.as_ref().is_some_and(|c| c.users_manage)
    }

    /// An owner transfers the workspace before leaving it.
    pub fn can_leave(&self) -> bool {
        self.capabilities.as_ref().is_some_and(|c| !c.is_owner)
    }

    /// `{count} members`, or `{count} of {limit} seats` when the server reports a seat limit.
    pub fn count_label(&self, locale: Locale) -> String {
        let count = self
            .capabilities
            .as_ref()
            .map_or(self.total_count, |c| c.member_count.max(self.total_count));
        match self.capabilities.as_ref().and_then(|c| c.seat_limit) {
            Some(limit) => affine_i18n::mobile_collab_members_seats(locale, limit as u64, &count),
            None => affine_i18n::mobile_collab_members_count(locale, count as u64),
        }
    }
}

pub fn member_display_name(member: &WorkspaceMember, locale: Locale) -> &str {
    member
        .name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or(member.email.as_deref())
        .unwrap_or(Key::MobileCollabUnknownEditor.t(locale))
}

pub fn role_label(role: WorkspaceRole, locale: Locale) -> &'static str {
    match role {
        WorkspaceRole::Owner => Key::MobileCollabRoleOwner.t(locale),
        WorkspaceRole::Admin => Key::MobileCollabRoleAdmin.t(locale),
        WorkspaceRole::Collaborator => Key::MobileCollabRoleCollaborator.t(locale),
        WorkspaceRole::External => Key::MobileCollabRoleExternal.t(locale),
    }
}

/// The label of a membership that is not accepted yet.
pub fn status_label(status: MemberInviteStatus, locale: Locale) -> Option<&'static str> {
    match status {
        MemberInviteStatus::Accepted => None,
        MemberInviteStatus::Pending => Some(Key::MobileCollabStatusPending.t(locale)),
        MemberInviteStatus::UnderReview | MemberInviteStatus::NeedMoreSeatAndReview => {
            Some(Key::MobileCollabStatusUnderReview.t(locale))
        }
        MemberInviteStatus::NeedMoreSeat => Some(Key::MobileCollabStatusNeedSeat.t(locale)),
        MemberInviteStatus::AllocatingSeat => Some(Key::MobileCollabStatusAllocatingSeat.t(locale)),
    }
}

pub const INVITE_LINK_TTLS: [InviteLinkTtl; 4] = [
    InviteLinkTtl::OneDay,
    InviteLinkTtl::ThreeDays,
    InviteLinkTtl::OneWeek,
    InviteLinkTtl::OneMonth,
];

pub fn ttl_label(ttl: InviteLinkTtl, locale: Locale) -> &'static str {
    match ttl {
        InviteLinkTtl::OneDay => Key::MobileCollabTtlOneDay.t(locale),
        InviteLinkTtl::ThreeDays => Key::MobileCollabTtlThreeDays.t(locale),
        InviteLinkTtl::OneWeek => Key::MobileCollabTtlOneWeek.t(locale),
        InviteLinkTtl::OneMonth => Key::MobileCollabTtlOneMonth.t(locale),
    }
}

pub const fn ttl_key(ttl: InviteLinkTtl) -> &'static str {
    match ttl {
        InviteLinkTtl::OneDay => "1d",
        InviteLinkTtl::ThreeDays => "3d",
        InviteLinkTtl::OneWeek => "1w",
        InviteLinkTtl::OneMonth => "1m",
    }
}

/// The result of an invitation, as the invitation sheet tells it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InviteResult {
    Accepted,
    UnderReview,
    /// The server took the accept but did not confirm its result yet. `Accept` reads the
    /// status again for this account and workspace, and writes nothing.
    PendingConfirmation {
        scope: AccountScope,
        workspace_id: String,
    },
    AlreadyMember,
    SeatLimitReached,
    ExpiredOrRevoked,
    OtherAccount,
    Failed,
}

impl InviteResult {
    /// The result of a status that `accept_invite` or `preview_invite` reports.
    pub fn from_status(status: MemberInviteStatus) -> Self {
        match status {
            MemberInviteStatus::Accepted => Self::Accepted,
            MemberInviteStatus::Pending
            | MemberInviteStatus::UnderReview
            | MemberInviteStatus::NeedMoreSeatAndReview
            | MemberInviteStatus::AllocatingSeat => Self::UnderReview,
            MemberInviteStatus::NeedMoreSeat => Self::SeatLimitReached,
        }
    }

    pub fn from_error(error: &RemoteError) -> Self {
        match error {
            RemoteError::AlreadyMember => Self::AlreadyMember,
            RemoteError::SeatLimitExceeded => Self::SeatLimitReached,
            RemoteError::InvalidOrExpiredInvite => Self::ExpiredOrRevoked,
            RemoteError::InviteAccountMismatch => Self::OtherAccount,
            _ => Self::Failed,
        }
    }

    pub const fn key(&self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::UnderReview => "under_review",
            Self::AlreadyMember => "already_member",
            Self::SeatLimitReached => "seat_limit",
            Self::ExpiredOrRevoked => "expired",
            Self::OtherAccount => "other_account",
            Self::PendingConfirmation { .. } => "pending_confirmation",
            Self::Failed => "failed",
        }
    }

    pub fn text(&self, locale: Locale, workspace: &str) -> String {
        match self {
            Self::Accepted if workspace.trim().is_empty() => {
                Key::MobileCollabInviteJoined.t(locale).into()
            }
            Self::Accepted => affine_i18n::mobile_collab_invite_accepted(locale, &workspace),
            Self::UnderReview => Key::MobileCollabInviteUnderReview.t(locale).into(),
            Self::AlreadyMember => Key::MobileCollabInviteAlreadyMember.t(locale).into(),
            Self::SeatLimitReached => Key::MobileCollabInviteSeatLimit.t(locale).into(),
            Self::ExpiredOrRevoked => Key::MobileCollabInviteExpired.t(locale).into(),
            Self::OtherAccount => Key::MobileCollabInviteOtherAccount.t(locale).into(),
            Self::PendingConfirmation { .. } | Self::Failed => {
                Key::MobileCollabRequestFailed.t(locale).into()
            }
        }
    }

    /// A result that ends the invitation. `Failed` and `PendingConfirmation` can try again.
    pub const fn is_final(&self) -> bool {
        !matches!(self, Self::Failed | Self::PendingConfirmation { .. })
    }

    /// The result of an accept or of a confirmation read.
    pub fn from_outcome(outcome: AcceptInviteOutcome) -> Self {
        match outcome {
            AcceptInviteOutcome::PendingConfirmation {
                scope,
                workspace_id,
                ..
            } => Self::PendingConfirmation {
                scope,
                workspace_id,
            },
            other => other.into_status().map_or(Self::Failed, Self::from_status),
        }
    }
}

/// The invitation sheet that an invitation link opens.
pub struct InvitePanel {
    pub token: InviteToken,
    /// The server of the link. The account of this server answers the invitation.
    pub origin: CanonicalOrigin,
    pub preview: Option<InvitePreview>,
    pub result: Option<InviteResult>,
}

impl InvitePanel {
    pub fn workspace_label(&self) -> String {
        self.preview
            .as_ref()
            .map(|p| {
                p.workspace_name
                    .clone()
                    .unwrap_or_else(|| p.workspace_id.clone())
            })
            .unwrap_or_default()
    }
}

/// The `Share` sheet of one cloud document.
pub struct SharePanel {
    pub workspace_id: String,
    pub doc_id: String,
    pub scope: AccountScope,
    pub share: Option<DocShareState>,
    pub access_menu_open: bool,
    pub message: Option<CollabMessage>,
}

impl SharePanel {
    pub fn address(&self) -> PublicDocAddress {
        PublicDocAddress {
            origin: self.scope.origin.clone(),
            workspace_id: self.workspace_id.clone(),
            doc_id: self.doc_id.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryTab {
    Preview,
    Changes,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreStep {
    Idle,
    Confirm,
    Restoring,
}

/// The `History` sheet of one cloud document. It keeps at most one parsed version in memory,
/// and it writes nothing to SQLite.
pub struct HistoryPanel {
    pub workspace_id: String,
    pub doc_id: String,
    pub scope: AccountScope,
    pub entries: Vec<DocHistoryEntry>,
    pub has_more: bool,
    pub loaded: bool,
    pub selected: Option<usize>,
    pub preview: HistoryPreviewSession,
    /// The bytes of the selected version, for a restore.
    pub snapshot: Option<DocHistorySnapshot>,
    pub diff: Option<HistoryDiff>,
    pub tab: HistoryTab,
    pub restore: RestoreStep,
    pub message: Option<CollabMessage>,
    /// The selection waits for the request in flight to end before it loads.
    pub queued: bool,
}

impl HistoryPanel {
    /// Drop the selected version and its parsed preview.
    pub fn clear_preview(&mut self) {
        self.queued = false;
        self.preview.close();
        self.snapshot = None;
        self.diff = None;
        self.restore = RestoreStep::Idle;
    }
}

/// Requests of the collaboration panels. Each answer carries the generation of its request,
/// so a late answer to a closed or replaced panel changes nothing.
#[derive(Default)]
pub struct CollabState {
    pub members: Option<MembersPanel>,
    pub invite_email: TextFieldState,
    pub invite: Option<InvitePanel>,
    pub(crate) invite_confirmations: BTreeMap<(AccountScope, String), String>,
    pub share: Option<SharePanel>,
    pub history: Option<HistoryPanel>,
    /// Transient local-workspace `ShareSheet` selection keyed by `(workspace_id, doc_id)`.
    pub local_share_target: Option<(String, String)>,
    pub local_share_link_mode: Option<super::DocMode>,
    pub local_share_copied: bool,
    generation: u64,
    in_flight: Option<u64>,
}

impl CollabState {
    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some()
    }

    pub(crate) fn begin(&mut self) -> Option<u64> {
        if self.in_flight.is_some() {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.in_flight = Some(self.generation);
        Some(self.generation)
    }

    /// End request `generation`. Return `false` when a newer panel replaced its own.
    pub(crate) fn finish(&mut self, generation: u64) -> bool {
        if self.in_flight == Some(generation) {
            self.in_flight = None;
        }
        self.generation == generation
    }

    /// Resolves the local-share link mode for `(ws_id, doc_id)`, falling back to `default_mode`
    /// whenever the active document changes.
    pub fn resolved_local_share_mode(
        &self,
        ws_id: &str,
        doc_id: &str,
        default_mode: super::DocMode,
    ) -> super::DocMode {
        match (&self.local_share_target, self.local_share_link_mode) {
            (Some((w, d)), Some(mode)) if w == ws_id && d == doc_id => mode,
            _ => default_mode,
        }
    }

    /// Returns `true` when the local share link for `(ws_id, doc_id)` was copied in this session.
    pub fn is_local_share_copied(&self, ws_id: &str, doc_id: &str) -> bool {
        self.local_share_copied
            && matches!(&self.local_share_target, Some((w, d)) if w == ws_id && d == doc_id)
    }

    pub fn set_local_share_mode(&mut self, ws_id: &str, doc_id: &str, mode: super::DocMode) {
        self.local_share_target = Some((ws_id.to_string(), doc_id.to_string()));
        self.local_share_link_mode = Some(mode);
        self.local_share_copied = false;
    }

    pub fn mark_local_share_copied(&mut self, ws_id: &str, doc_id: &str) {
        self.local_share_target = Some((ws_id.to_string(), doc_id.to_string()));
        self.local_share_copied = true;
    }

    pub fn clear_local_share(&mut self) {
        self.local_share_target = None;
        self.local_share_link_mode = None;
        self.local_share_copied = false;
    }

    /// Forget the answers that requests in flight bring back.
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.clear_local_share();
    }
}

impl MobileAppState {
    /// Scope and name of the active workspace, when it is a cloud workspace.
    pub(crate) fn active_cloud_target(&self) -> Option<(AccountScope, String, String)> {
        let ws = self.active_workspace();
        let scope = workspace_account_scope(ws)?;
        Some((scope, ws.summary.id.clone(), ws.summary.name.clone()))
    }

    /// Whether the active workspace offers the cloud sheets (`Members`, `Share`, `History`).
    pub fn active_workspace_is_cloud(&self) -> bool {
        self.active_cloud_target().is_some()
    }

    /// Open `Members` for the active cloud workspace. Return `false` for a local workspace.
    pub fn open_members_sheet(&mut self, trigger: Option<&str>, now_ms: f64) -> bool {
        let Some((scope, workspace_id, workspace_name)) = self.active_cloud_target() else {
            return false;
        };
        self.collab.invalidate();
        self.collab.invite_email.clear();
        self.collab.members = Some(MembersPanel {
            workspace_id,
            workspace_name,
            scope,
            capabilities: None,
            members: Vec::new(),
            total_count: 0,
            has_more: false,
            invite_link: None,
            link_ttl: InviteLinkTtl::OneWeek,
            selected: None,
            confirm: None,
            leave: None,
            message: None,
        });
        self.open_sheet_from(MobileSheet::Members, trigger, now_ms);
        true
    }

    /// Open `Share` for `doc_id` of the active cloud workspace.
    pub fn open_share_sheet(&mut self, doc_id: &str, trigger: Option<&str>, now_ms: f64) -> bool {
        let Some((scope, workspace_id, _)) = self.active_cloud_target() else {
            return false;
        };
        self.collab.invalidate();
        self.collab.share = Some(SharePanel {
            workspace_id,
            doc_id: doc_id.to_string(),
            scope,
            share: None,
            access_menu_open: false,
            message: None,
        });
        self.open_sheet_from(MobileSheet::Share, trigger, now_ms);
        true
    }

    /// Open `History` for `doc_id` of the active cloud workspace.
    pub fn open_history_sheet(&mut self, doc_id: &str, trigger: Option<&str>, now_ms: f64) -> bool {
        let Some((scope, workspace_id, _)) = self.active_cloud_target() else {
            return false;
        };
        self.collab.invalidate();
        self.collab.history = Some(HistoryPanel {
            workspace_id,
            doc_id: doc_id.to_string(),
            scope,
            entries: Vec::new(),
            has_more: false,
            loaded: false,
            selected: None,
            preview: HistoryPreviewSession::default(),
            snapshot: None,
            diff: None,
            tab: HistoryTab::Preview,
            restore: RestoreStep::Idle,
            message: None,
            queued: false,
        });
        self.open_sheet_from(MobileSheet::History, trigger, now_ms);
        true
    }

    /// Open the invitation of `token` on the server at `origin`.
    pub fn open_invite_sheet(&mut self, origin: CanonicalOrigin, token: InviteToken, now_ms: f64) {
        self.collab.invalidate();
        let result = self.account_for_origin(&origin).and_then(|scope| {
            let key = (scope.clone(), token.as_str().to_owned());
            self.collab
                .invite_confirmations
                .get(&key)
                .map(|workspace_id| InviteResult::PendingConfirmation {
                    scope,
                    workspace_id: workspace_id.clone(),
                })
        });
        self.collab.invite = Some(InvitePanel {
            token,
            origin,
            preview: None,
            result,
        });
        self.open_sheet_from(MobileSheet::InviteAccept, None, now_ms);
    }

    /// The signed-in account of the server at `origin`, if there is one.
    pub fn account_for_origin(&self, origin: &CanonicalOrigin) -> Option<AccountScope> {
        self.cloud
            .active_account
            .as_ref()
            .filter(|scope| &scope.origin == origin)
            .or_else(|| {
                self.cloud
                    .accounts
                    .keys()
                    .find(|scope| &scope.origin == origin)
            })
            .filter(|scope| {
                self.cloud.effective_access(scope) == affine_client::AccountAccess::Active
            })
            .cloned()
    }

    /// Release what a closed collaboration sheet holds. A closed `History` drops its parsed
    /// version at once.
    pub(crate) fn release_collab_sheet(&mut self, sheet: MobileSheet) {
        match sheet {
            MobileSheet::History => {
                if let Some(panel) = &mut self.collab.history {
                    panel.clear_preview();
                    panel.selected = None;
                }
                self.collab.invalidate();
            }
            MobileSheet::Members => {
                self.collab.invite_email.clear();
                self.collab.invalidate();
            }
            MobileSheet::Share | MobileSheet::InviteAccept => self.collab.invalidate(),
            _ => {}
        }
    }
}

/// Text of the error `error` in the collaboration sheets.
pub fn collab_error_text(error: &RemoteError, locale: Locale) -> String {
    match error {
        RemoteError::SeatLimitExceeded => Key::MobileCollabInviteSeatLimit.t(locale).into(),
        RemoteError::OwnerCannotLeave => Key::MobileCollabOwnerCannotLeave.t(locale).into(),
        RemoteError::InvalidOrExpiredInvite => Key::MobileCollabInviteExpired.t(locale).into(),
        RemoteError::InviteAccountMismatch => Key::MobileCollabInviteOtherAccount.t(locale).into(),
        RemoteError::AlreadyMember => Key::MobileCollabInviteAlreadyMember.t(locale).into(),
        RemoteError::PermissionRevoked | RemoteError::ReadOnly => {
            Key::MobileCollabPublishNoPermission.t(locale).into()
        }
        RemoteError::SessionExpired => Key::MobileShellSignInToResume.t(locale).into(),
        _ => Key::MobileCollabRequestFailed.t(locale).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(user: &str, role: WorkspaceRole, status: MemberInviteStatus) -> WorkspaceMember {
        WorkspaceMember {
            user_id: Some(user.into()),
            email: Some(format!("{user}@example.com")),
            name: None,
            avatar_url: None,
            role,
            status,
            created_at_ms: None,
            has_password: None,
        }
    }

    fn panel(caps: WorkspaceCapabilities, members: Vec<WorkspaceMember>) -> MembersPanel {
        MembersPanel {
            workspace_id: "ws".into(),
            workspace_name: "Team".into(),
            scope: AccountScope {
                origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                user_id: "me".into(),
            },
            capabilities: Some(caps),
            total_count: members.len() as u32,
            members,
            has_more: false,
            invite_link: None,
            link_ttl: InviteLinkTtl::OneWeek,
            selected: None,
            confirm: None,
            leave: None,
            message: None,
        }
    }

    fn caps(owner: bool, admin: bool, seat_limit: Option<u32>) -> WorkspaceCapabilities {
        WorkspaceCapabilities {
            users_read: true,
            users_manage: owner || admin,
            administrators_manage: owner,
            transfer_owner: owner,
            is_owner: owner,
            is_admin: admin,
            seat_limit,
            member_count: 4,
            is_team: false,
            is_selfhosted: true,
        }
    }

    #[test]
    fn member_actions_and_counts_follow_the_server_capabilities() {
        use MemberAction::*;
        use MemberInviteStatus::*;
        use WorkspaceRole::*;
        let members = vec![
            member("me", Owner, Accepted),
            member("ada", Collaborator, Accepted),
            member("bo", Admin, Accepted),
            member("cy", Collaborator, UnderReview),
        ];
        let locale = crate::Locale::En;
        let cases: [(WorkspaceCapabilities, [&[MemberAction]; 4], &str); 3] = [
            (
                caps(true, false, None),
                [
                    &[],
                    &[MakeAdmin, TransferOwner, Remove],
                    &[MakeCollaborator, TransferOwner, Remove],
                    &[Approve, Remove],
                ],
                "4 members",
            ),
            (
                caps(false, true, Some(10)),
                [&[], &[Remove], &[], &[Approve, Remove]],
                "4 of 10 seats",
            ),
            (caps(false, false, None), [&[], &[], &[], &[]], "4 members"),
        ];
        for (caps, expected, count) in cases {
            let panel = panel(caps, members.clone());
            for (idx, actions) in expected.iter().enumerate() {
                assert_eq!(panel.actions(idx), actions.to_vec(), "{idx}");
            }
            assert_eq!(panel.count_label(locale), count);
        }
    }

    #[test]
    fn invite_results_map_statuses_and_errors() {
        for (status, result) in [
            (MemberInviteStatus::Accepted, InviteResult::Accepted),
            (MemberInviteStatus::UnderReview, InviteResult::UnderReview),
            (
                MemberInviteStatus::NeedMoreSeat,
                InviteResult::SeatLimitReached,
            ),
        ] {
            assert_eq!(InviteResult::from_status(status), result);
        }
        for (error, result) in [
            (RemoteError::AlreadyMember, InviteResult::AlreadyMember),
            (
                RemoteError::SeatLimitExceeded,
                InviteResult::SeatLimitReached,
            ),
            (
                RemoteError::InvalidOrExpiredInvite,
                InviteResult::ExpiredOrRevoked,
            ),
            (
                RemoteError::InviteAccountMismatch,
                InviteResult::OtherAccount,
            ),
            (RemoteError::TransientNetwork, InviteResult::Failed),
        ] {
            assert_eq!(InviteResult::from_error(&error), result);
        }
    }
}
