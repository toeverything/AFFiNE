use affine_store::AccountScope;

use super::{MentionInput, MentionOutcome, PublicUserLookup, RemoteError, RemoteFuture};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct MemberUserId(pub String);

/// An opaque token from an invitation. Keep it out of member lists and logs.
#[derive(Clone, Eq, PartialEq)]
pub struct InviteToken(String);

impl InviteToken {
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkspaceRole {
    /// Use `transfer_ownership` to assign this role.
    Owner,
    Admin,
    Collaborator,
    /// Show this role in member lists. Use `revoke_member` to remove access.
    External,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemberInviteStatus {
    Accepted,
    Pending,
    UnderReview,
    NeedMoreSeat,
    NeedMoreSeatAndReview,
    AllocatingSeat,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceCapabilities {
    pub users_read: bool,
    pub users_manage: bool,
    pub administrators_manage: bool,
    pub transfer_owner: bool,
    pub is_owner: bool,
    pub is_admin: bool,
    pub seat_limit: Option<u32>,
    pub member_count: u32,
    pub is_team: bool,
    pub is_selfhosted: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceMember {
    /// The account ID, if the invitee has an account.
    pub user_id: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    pub role: WorkspaceRole,
    pub status: MemberInviteStatus,
    pub created_at_ms: Option<i64>,
    pub has_password: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemberPage {
    pub members: Vec<WorkspaceMember>,
    pub total_count: u32,
    pub has_more: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemberQuery {
    pub skip: u32,
    pub take: u32,
    pub query: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InviteEntryStatus {
    Invited,
    Failed(RemoteError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InviteOutcome {
    pub email: String,
    pub status: InviteEntryStatus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InviteLinkTtl {
    OneDay,
    ThreeDays,
    OneWeek,
    OneMonth,
}

#[derive(Clone, Eq, PartialEq)]
pub struct InviteLinkInfo {
    pub link: String,
    pub expire_at_ms: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvitePreview {
    pub workspace_id: String,
    pub workspace_name: Option<String>,
    pub inviter_name: Option<String>,
    pub email: Option<String>,
    /// A first visit to a public invite link can precede a membership record.
    pub status: Option<MemberInviteStatus>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InviteConfirmationReason {
    RateLimited,
    TransientNetwork,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcceptInviteOutcome {
    Accepted {
        workspace_id: String,
    },
    PendingReview {
        workspace_id: String,
        status: MemberInviteStatus,
    },
    NeedMoreSeat {
        workspace_id: String,
    },
    PendingConfirmation {
        scope: AccountScope,
        workspace_id: String,
        reason: InviteConfirmationReason,
        retry_after_secs: Option<u64>,
        retry_after_ms: Option<u64>,
    },
}

impl AcceptInviteOutcome {
    pub fn from_status(workspace_id: impl Into<String>, status: MemberInviteStatus) -> Self {
        let workspace_id = workspace_id.into();
        match status {
            MemberInviteStatus::Accepted => Self::Accepted { workspace_id },
            MemberInviteStatus::NeedMoreSeat => Self::NeedMoreSeat { workspace_id },
            MemberInviteStatus::Pending
            | MemberInviteStatus::UnderReview
            | MemberInviteStatus::NeedMoreSeatAndReview
            | MemberInviteStatus::AllocatingSeat => Self::PendingReview {
                workspace_id,
                status,
            },
        }
    }

    pub fn pending_confirmation(
        scope: AccountScope,
        workspace_id: impl Into<String>,
        reason: InviteConfirmationReason,
        retry_after_ms: Option<u64>,
    ) -> Self {
        Self::PendingConfirmation {
            scope,
            workspace_id: workspace_id.into(),
            reason,
            retry_after_secs: retry_after_ms.map(|ms| ms.div_ceil(1_000)),
            retry_after_ms,
        }
    }

    pub fn workspace_id(&self) -> &str {
        match self {
            Self::Accepted { workspace_id }
            | Self::PendingReview { workspace_id, .. }
            | Self::NeedMoreSeat { workspace_id }
            | Self::PendingConfirmation { workspace_id, .. } => workspace_id,
        }
    }

    pub fn into_status(self) -> Option<MemberInviteStatus> {
        match self {
            Self::Accepted { .. } => Some(MemberInviteStatus::Accepted),
            Self::PendingReview { status, .. } => Some(status),
            Self::NeedMoreSeat { .. } => Some(MemberInviteStatus::NeedMoreSeat),
            Self::PendingConfirmation { .. } => None,
        }
    }

    pub const fn is_pending_confirmation(&self) -> bool {
        matches!(self, Self::PendingConfirmation { .. })
    }

    pub const fn retry_after_secs(&self) -> Option<u64> {
        match self {
            Self::PendingConfirmation {
                retry_after_secs, ..
            } => *retry_after_secs,
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemberRowAction {
    Approve,
    MakeAdmin,
    MakeCollaborator,
    TransferOwner,
    Remove,
}

impl MemberRowAction {
    pub const fn needs_confirm(self) -> bool {
        matches!(self, Self::TransferOwner | Self::Remove)
    }

    pub const fn is_danger(self) -> bool {
        matches!(self, Self::Remove)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MemberActionPermissions {
    pub can_approve: bool,
    pub can_make_admin: bool,
    pub can_make_collaborator: bool,
    pub can_transfer_owner: bool,
    pub can_remove: bool,
}

impl MemberActionPermissions {
    pub const fn is_empty(self) -> bool {
        !(self.can_approve
            || self.can_make_admin
            || self.can_make_collaborator
            || self.can_transfer_owner
            || self.can_remove)
    }

    pub const fn contains(self, action: MemberRowAction) -> bool {
        match action {
            MemberRowAction::Approve => self.can_approve,
            MemberRowAction::MakeAdmin => self.can_make_admin,
            MemberRowAction::MakeCollaborator => self.can_make_collaborator,
            MemberRowAction::TransferOwner => self.can_transfer_owner,
            MemberRowAction::Remove => self.can_remove,
        }
    }

    pub const fn role_update(self) -> Option<WorkspaceRole> {
        if self.can_make_admin {
            Some(WorkspaceRole::Admin)
        } else if self.can_make_collaborator {
            Some(WorkspaceRole::Collaborator)
        } else {
            None
        }
    }

    pub fn to_actions(self) -> Vec<MemberRowAction> {
        let mut actions = Vec::new();
        if self.can_approve {
            actions.push(MemberRowAction::Approve);
        }
        if self.can_make_admin {
            actions.push(MemberRowAction::MakeAdmin);
        }
        if self.can_make_collaborator {
            actions.push(MemberRowAction::MakeCollaborator);
        }
        if self.can_transfer_owner {
            actions.push(MemberRowAction::TransferOwner);
        }
        if self.can_remove {
            actions.push(MemberRowAction::Remove);
        }
        actions
    }
}

/// Compute the allowed row actions for `member` given the actor's capabilities and user ID.
pub fn member_action_permissions(
    caps: &WorkspaceCapabilities,
    member: &WorkspaceMember,
    actor_user_id: &str,
) -> MemberActionPermissions {
    let Some(target_user_id) = member.user_id.as_deref().filter(|id| !id.is_empty()) else {
        return MemberActionPermissions::default();
    };
    let is_self = !actor_user_id.is_empty() && target_user_id == actor_user_id;
    if is_self || member.role == WorkspaceRole::Owner {
        return MemberActionPermissions::default();
    }

    let can_approve = caps.users_manage
        && matches!(
            member.status,
            MemberInviteStatus::UnderReview | MemberInviteStatus::NeedMoreSeatAndReview
        );
    let accepted = member.status == MemberInviteStatus::Accepted;
    let can_make_admin =
        accepted && caps.administrators_manage && member.role == WorkspaceRole::Collaborator;
    let can_make_collaborator =
        accepted && caps.administrators_manage && member.role == WorkspaceRole::Admin;
    let can_transfer_owner =
        accepted && caps.transfer_owner && member.role != WorkspaceRole::External;
    let can_remove =
        caps.users_manage && (member.role != WorkspaceRole::Admin || caps.administrators_manage);

    MemberActionPermissions {
        can_approve,
        can_make_admin,
        can_make_collaborator,
        can_transfer_owner,
        can_remove,
    }
}

/// Return the ordered list of allowed row actions for `member`.
pub fn member_row_actions(
    caps: &WorkspaceCapabilities,
    member: &WorkspaceMember,
    actor_user_id: &str,
) -> Vec<MemberRowAction> {
    member_action_permissions(caps, member, actor_user_id).to_actions()
}

pub trait WorkspaceMembersPort {
    fn public_user_by_id<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _id: &'a str,
    ) -> RemoteFuture<'a, PublicUserLookup> {
        Box::pin(async { Ok(PublicUserLookup::Unknown) })
    }

    fn mention_user<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _input: &'a MentionInput,
    ) -> RemoteFuture<'a, MentionOutcome> {
        Box::pin(async { Ok(MentionOutcome::Unsupported) })
    }

    fn can_manage_doc_users<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _input: &'a MentionInput,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    fn grant_mention_reader<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _input: &'a MentionInput,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::PermissionRevoked) })
    }

    fn workspace_capabilities<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities>;

    fn list_members<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        query: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage>;

    fn invite_by_emails<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        emails: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>>;

    fn get_invite_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>>;

    fn create_invite_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        ttl: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo>;

    fn revoke_invite_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()>;

    fn preview_invite<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview>;

    fn accept_invite<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus>;

    /// Accept an invitation while reusing a known workspace ID when available and keeping
    /// write receipts distinct from transient or rate-limited confirmation reads.
    fn accept_invite_outcome<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
        known_workspace_id: Option<&'a str>,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        Box::pin(async move {
            let workspace_id = match known_workspace_id.filter(|id| !id.trim().is_empty()) {
                Some(id) => id.to_owned(),
                None => self.preview_invite(scope, token).await?.workspace_id,
            };
            if workspace_id.trim().is_empty() {
                return Err(RemoteError::Protocol("Invitation has no workspace".into()));
            }
            let status = self.accept_invite(scope, token).await?;
            Ok(AcceptInviteOutcome::from_status(workspace_id, status))
        })
    }

    /// Check the status of an accepted invitation using read-only queries only.
    fn confirm_invite_acceptance<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        Box::pin(async move {
            if workspace_id.trim().is_empty() {
                return Err(RemoteError::Protocol("Invitation has no workspace".into()));
            }
            match self.preview_invite(scope, token).await {
                Ok(preview) => {
                    if preview.workspace_id != workspace_id {
                        return Err(RemoteError::Protocol("Invitation workspace changed".into()));
                    }
                    match preview.status {
                        Some(status) => Ok(AcceptInviteOutcome::from_status(
                            preview.workspace_id,
                            status,
                        )),
                        None => Ok(AcceptInviteOutcome::pending_confirmation(
                            scope.clone(),
                            workspace_id,
                            InviteConfirmationReason::TransientNetwork,
                            None,
                        )),
                    }
                }
                Err(RemoteError::RateLimited { retry_after_ms }) => {
                    Ok(AcceptInviteOutcome::pending_confirmation(
                        scope.clone(),
                        workspace_id,
                        InviteConfirmationReason::RateLimited,
                        retry_after_ms,
                    ))
                }
                Err(RemoteError::TransientNetwork) => {
                    Ok(AcceptInviteOutcome::pending_confirmation(
                        scope.clone(),
                        workspace_id,
                        InviteConfirmationReason::TransientNetwork,
                        None,
                    ))
                }
                Err(error) => Err(error),
            }
        })
    }

    fn approve_member<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()>;

    /// Change the role to `Admin` or `Collaborator`. Reject other roles.
    fn update_member_role<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        user_id: &'a MemberUserId,
        role: WorkspaceRole,
    ) -> RemoteFuture<'a, ()>;

    fn transfer_ownership<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        new_owner_user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()>;

    fn revoke_member<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()>;

    fn leave_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()>;
}

#[cfg(test)]
mod tests {
    use affine_store::CanonicalOrigin;

    use super::*;

    fn caps(
        is_owner: bool,
        is_admin: bool,
        users_manage: bool,
        administrators_manage: bool,
        transfer_owner: bool,
    ) -> WorkspaceCapabilities {
        WorkspaceCapabilities {
            users_read: true,
            users_manage,
            administrators_manage,
            transfer_owner,
            is_owner,
            is_admin,
            seat_limit: None,
            member_count: 4,
            is_team: false,
            is_selfhosted: true,
        }
    }

    fn member(
        user_id: Option<&str>,
        role: WorkspaceRole,
        status: MemberInviteStatus,
    ) -> WorkspaceMember {
        WorkspaceMember {
            user_id: user_id.map(str::to_owned),
            email: Some("member@example.com".into()),
            name: Some("Member".into()),
            avatar_url: None,
            role,
            status,
            created_at_ms: None,
            has_password: None,
        }
    }

    #[test]
    fn first_invite_preview_for_a_non_member_has_no_status() {
        let preview = InvitePreview {
            workspace_id: "workspace".into(),
            workspace_name: Some("Notes".into()),
            inviter_name: Some("Lin".into()),
            email: None,
            status: None,
        };

        assert_eq!(preview.status, None);
    }

    #[test]
    fn member_action_matrix_covers_all_statuses_roles_capabilities_and_self_guard() {
        use MemberInviteStatus::*;
        use MemberRowAction::*;
        use WorkspaceRole::*;

        let owner_caps = caps(true, false, true, true, true);
        let admin_caps = caps(false, true, true, false, false);
        let viewer_caps = caps(false, false, false, false, false);
        let admin_only_caps = caps(false, false, false, true, false);

        let all_statuses = [
            Pending,
            UnderReview,
            NeedMoreSeat,
            NeedMoreSeatAndReview,
            Accepted,
            AllocatingSeat,
        ];

        for status in all_statuses {
            // Self rows never expose member-management actions, including Remove.
            for role in [Owner, Admin, Collaborator, External] {
                let row = member(Some("me"), role, status);
                assert!(
                    member_row_actions(&owner_caps, &row, "me").is_empty(),
                    "self row must have no actions for {role:?} / {status:?}"
                );
                assert!(
                    member_row_actions(&admin_caps, &row, "me").is_empty(),
                    "admin self row must have no actions for {role:?} / {status:?}"
                );
            }

            // Missing or empty user IDs and Owner targets never expose row actions.
            for target_id in [None, Some("")] {
                let row = member(target_id, Collaborator, status);
                assert!(member_row_actions(&owner_caps, &row, "me").is_empty());
            }
            let owner_row = member(Some("owner-1"), Owner, status);
            assert!(member_row_actions(&owner_caps, &owner_row, "me").is_empty());
            assert!(member_row_actions(&viewer_caps, &owner_row, "me").is_empty());
        }

        let cases: &[(
            &str,
            &WorkspaceCapabilities,
            WorkspaceRole,
            MemberInviteStatus,
            &[MemberRowAction],
        )] = &[
            // Accepted status: role updates & transfer allowed by capabilities.
            (
                "owner on accepted collaborator",
                &owner_caps,
                Collaborator,
                Accepted,
                &[MakeAdmin, TransferOwner, Remove],
            ),
            (
                "owner on accepted admin",
                &owner_caps,
                Admin,
                Accepted,
                &[MakeCollaborator, TransferOwner, Remove],
            ),
            (
                "owner on accepted external",
                &owner_caps,
                External,
                Accepted,
                &[Remove],
            ),
            (
                "admin on accepted collaborator",
                &admin_caps,
                Collaborator,
                Accepted,
                &[Remove],
            ),
            (
                "admin on accepted admin requires administrators_manage",
                &admin_caps,
                Admin,
                Accepted,
                &[],
            ),
            (
                "admin on accepted external",
                &admin_caps,
                External,
                Accepted,
                &[Remove],
            ),
            (
                "viewer on accepted collaborator",
                &viewer_caps,
                Collaborator,
                Accepted,
                &[],
            ),
            (
                "admin_only on accepted collaborator cannot remove without users_manage",
                &admin_only_caps,
                Collaborator,
                Accepted,
                &[MakeAdmin],
            ),
            // Pending status: Approve must NEVER open; role/transfer must stay closed.
            (
                "owner on pending collaborator",
                &owner_caps,
                Collaborator,
                Pending,
                &[Remove],
            ),
            (
                "owner on pending admin",
                &owner_caps,
                Admin,
                Pending,
                &[Remove],
            ),
            (
                "owner on pending external",
                &owner_caps,
                External,
                Pending,
                &[Remove],
            ),
            (
                "admin on pending collaborator",
                &admin_caps,
                Collaborator,
                Pending,
                &[Remove],
            ),
            ("admin on pending admin", &admin_caps, Admin, Pending, &[]),
            // UnderReview status: Approve + Remove only, no role/transfer.
            (
                "owner on under review collaborator",
                &owner_caps,
                Collaborator,
                UnderReview,
                &[Approve, Remove],
            ),
            (
                "owner on under review admin",
                &owner_caps,
                Admin,
                UnderReview,
                &[Approve, Remove],
            ),
            (
                "owner on under review external",
                &owner_caps,
                External,
                UnderReview,
                &[Approve, Remove],
            ),
            (
                "admin on under review collaborator",
                &admin_caps,
                Collaborator,
                UnderReview,
                &[Approve, Remove],
            ),
            (
                "admin on under review admin cannot remove",
                &admin_caps,
                Admin,
                UnderReview,
                &[Approve],
            ),
            (
                "viewer on under review collaborator",
                &viewer_caps,
                Collaborator,
                UnderReview,
                &[],
            ),
            // NeedMoreSeat status: no Approve, no role/transfer, Remove allowed by users_manage.
            (
                "owner on need more seat collaborator",
                &owner_caps,
                Collaborator,
                NeedMoreSeat,
                &[Remove],
            ),
            (
                "admin on need more seat collaborator",
                &admin_caps,
                Collaborator,
                NeedMoreSeat,
                &[Remove],
            ),
            (
                "admin on need more seat admin",
                &admin_caps,
                Admin,
                NeedMoreSeat,
                &[],
            ),
            // NeedMoreSeatAndReview status: Approve + Remove only.
            (
                "owner on need more seat and review collaborator",
                &owner_caps,
                Collaborator,
                NeedMoreSeatAndReview,
                &[Approve, Remove],
            ),
            (
                "admin on need more seat and review collaborator",
                &admin_caps,
                Collaborator,
                NeedMoreSeatAndReview,
                &[Approve, Remove],
            ),
            (
                "admin on need more seat and review admin",
                &admin_caps,
                Admin,
                NeedMoreSeatAndReview,
                &[Approve],
            ),
            // AllocatingSeat status: no Approve, no role/transfer, Remove allowed by users_manage.
            (
                "owner on allocating seat collaborator",
                &owner_caps,
                Collaborator,
                AllocatingSeat,
                &[Remove],
            ),
            (
                "admin on allocating seat collaborator",
                &admin_caps,
                Collaborator,
                AllocatingSeat,
                &[Remove],
            ),
            (
                "admin on allocating seat admin",
                &admin_caps,
                Admin,
                AllocatingSeat,
                &[],
            ),
            (
                "viewer on allocating seat collaborator",
                &viewer_caps,
                Collaborator,
                AllocatingSeat,
                &[],
            ),
        ];

        for (label, actor_caps, role, status, expected) in cases {
            let row = member(Some("target"), *role, *status);
            let perms = member_action_permissions(actor_caps, &row, "me");
            let actual = perms.to_actions();
            assert_eq!(actual, expected.to_vec(), "{label}");
            assert_eq!(perms.is_empty(), expected.is_empty(), "{label}");
            for action in [Approve, MakeAdmin, MakeCollaborator, TransferOwner, Remove] {
                assert_eq!(
                    perms.contains(action),
                    expected.contains(&action),
                    "{label}: {action:?}"
                );
            }
            let expected_role = if expected.contains(&MakeAdmin) {
                Some(Admin)
            } else if expected.contains(&MakeCollaborator) {
                Some(Collaborator)
            } else {
                None
            };
            assert_eq!(perms.role_update(), expected_role, "{label}");
        }
    }

    #[test]
    fn accept_invite_outcome_maps_statuses_and_pending_confirmation_retry_seconds() {
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://team.example.com").unwrap(),
            user_id: "alice".into(),
        };
        for (status, expected) in [
            (
                MemberInviteStatus::Accepted,
                AcceptInviteOutcome::Accepted {
                    workspace_id: "ws-1".into(),
                },
            ),
            (
                MemberInviteStatus::NeedMoreSeat,
                AcceptInviteOutcome::NeedMoreSeat {
                    workspace_id: "ws-1".into(),
                },
            ),
            (
                MemberInviteStatus::UnderReview,
                AcceptInviteOutcome::PendingReview {
                    workspace_id: "ws-1".into(),
                    status: MemberInviteStatus::UnderReview,
                },
            ),
            (
                MemberInviteStatus::NeedMoreSeatAndReview,
                AcceptInviteOutcome::PendingReview {
                    workspace_id: "ws-1".into(),
                    status: MemberInviteStatus::NeedMoreSeatAndReview,
                },
            ),
            (
                MemberInviteStatus::AllocatingSeat,
                AcceptInviteOutcome::PendingReview {
                    workspace_id: "ws-1".into(),
                    status: MemberInviteStatus::AllocatingSeat,
                },
            ),
            (
                MemberInviteStatus::Pending,
                AcceptInviteOutcome::PendingReview {
                    workspace_id: "ws-1".into(),
                    status: MemberInviteStatus::Pending,
                },
            ),
        ] {
            let outcome = AcceptInviteOutcome::from_status("ws-1", status);
            assert_eq!(outcome, expected);
            assert_eq!(outcome.workspace_id(), "ws-1");
            assert!(!outcome.is_pending_confirmation());
            assert_eq!(outcome.retry_after_secs(), None);
            assert_eq!(outcome.into_status(), Some(status));
        }

        for (ms, expected_secs) in [(Some(7_000), Some(7)), (Some(1_200), Some(2)), (None, None)] {
            let pending = AcceptInviteOutcome::pending_confirmation(
                scope.clone(),
                "ws-1",
                InviteConfirmationReason::RateLimited,
                ms,
            );
            assert!(pending.is_pending_confirmation());
            assert_eq!(pending.workspace_id(), "ws-1");
            assert_eq!(pending.retry_after_secs(), expected_secs);
            assert_eq!(pending.into_status(), None);
        }
    }

    #[test]
    fn default_port_accept_and_confirm_enforce_nonempty_matching_workspace_id() {
        struct MinimalMembersPort {
            preview_workspace_id: String,
            preview_status: Option<MemberInviteStatus>,
            accept_calls: usize,
            preview_calls: usize,
        }

        impl WorkspaceMembersPort for MinimalMembersPort {
            fn workspace_capabilities<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
            ) -> RemoteFuture<'a, WorkspaceCapabilities> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }

            fn list_members<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: MemberQuery,
            ) -> RemoteFuture<'a, MemberPage> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }

            fn invite_by_emails<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a [String],
            ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }

            fn get_invite_link<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
            ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }

            fn create_invite_link<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: InviteLinkTtl,
            ) -> RemoteFuture<'a, InviteLinkInfo> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }

            fn revoke_invite_link<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
            ) -> RemoteFuture<'a, ()> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }

            fn preview_invite<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a InviteToken,
            ) -> RemoteFuture<'a, InvitePreview> {
                self.preview_calls += 1;
                let workspace_id = self.preview_workspace_id.clone();
                let status = self.preview_status;
                Box::pin(async move {
                    Ok(InvitePreview {
                        workspace_id,
                        workspace_name: Some("Notes".into()),
                        inviter_name: None,
                        email: None,
                        status,
                    })
                })
            }

            fn accept_invite<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a InviteToken,
            ) -> RemoteFuture<'a, MemberInviteStatus> {
                self.accept_calls += 1;
                Box::pin(async { Ok(MemberInviteStatus::Accepted) })
            }

            fn approve_member<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a MemberUserId,
            ) -> RemoteFuture<'a, ()> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }

            fn update_member_role<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a MemberUserId,
                _: WorkspaceRole,
            ) -> RemoteFuture<'a, ()> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }

            fn transfer_ownership<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a MemberUserId,
            ) -> RemoteFuture<'a, ()> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }

            fn revoke_member<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a MemberUserId,
            ) -> RemoteFuture<'a, ()> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }

            fn leave_workspace<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
            ) -> RemoteFuture<'a, ()> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }
        }

        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://team.example.com").unwrap(),
            user_id: "alice".into(),
        };
        let token = InviteToken::new("invite-1");

        // None / empty known_workspace_id resolves non-empty workspace via preview_invite first.
        for known in [None, Some("")] {
            let mut port = MinimalMembersPort {
                preview_workspace_id: "ws-resolved".into(),
                preview_status: None,
                accept_calls: 0,
                preview_calls: 0,
            };
            let outcome =
                crate::test_ports::block_on(port.accept_invite_outcome(&scope, &token, known))
                    .unwrap();
            assert_eq!(
                outcome,
                AcceptInviteOutcome::Accepted {
                    workspace_id: "ws-resolved".into(),
                }
            );
            assert_eq!(port.preview_calls, 1);
            assert_eq!(port.accept_calls, 1);
        }

        // Empty workspace ID from preview rejects before any accept_invite write.
        let mut empty_port = MinimalMembersPort {
            preview_workspace_id: String::new(),
            preview_status: None,
            accept_calls: 0,
            preview_calls: 0,
        };
        let err =
            crate::test_ports::block_on(empty_port.accept_invite_outcome(&scope, &token, None))
                .unwrap_err();
        assert!(matches!(err, RemoteError::Protocol(_)));
        assert_eq!(empty_port.preview_calls, 1);
        assert_eq!(empty_port.accept_calls, 0);

        // confirm_invite_acceptance rejects empty workspace ID before any preview_invite call.
        let err =
            crate::test_ports::block_on(empty_port.confirm_invite_acceptance(&scope, &token, ""))
                .unwrap_err();
        assert!(matches!(err, RemoteError::Protocol(_)));
        assert_eq!(empty_port.preview_calls, 1);

        // confirm_invite_acceptance rejects mismatched workspace ID from preview_invite.
        let mut mismatch_port = MinimalMembersPort {
            preview_workspace_id: "ws-other".into(),
            preview_status: Some(MemberInviteStatus::Accepted),
            accept_calls: 0,
            preview_calls: 0,
        };
        let err = crate::test_ports::block_on(mismatch_port.confirm_invite_acceptance(
            &scope,
            &token,
            "ws-expected",
        ))
        .unwrap_err();
        assert!(matches!(err, RemoteError::Protocol(_)));
        assert_eq!(mismatch_port.preview_calls, 1);
    }
}
