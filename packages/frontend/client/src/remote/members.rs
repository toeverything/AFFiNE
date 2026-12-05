use affine_store::AccountScope;

use super::{RemoteError, RemoteFuture};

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

pub trait WorkspaceMembersPort {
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
    use super::*;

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
}
