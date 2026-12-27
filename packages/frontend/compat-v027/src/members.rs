use affine_client::remote::{
    AcceptInviteOutcome, CatalogPort, InviteConfirmationReason, InviteEntryStatus, InviteLinkInfo,
    InviteLinkTtl, InviteOutcome, InvitePreview, InviteToken, MemberInviteStatus, MemberPage,
    MemberQuery, MemberUserId, MentionInput, MentionOutcome, PublicUserLookup, RemoteError,
    RemoteFuture, RemoteResult, ServerDeployment, WorkspaceCapabilities, WorkspaceMember,
    WorkspaceMembersPort, WorkspaceRole,
};
use affine_store::AccountScope;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    http::{
        CompatV027Adapter, RawHttpResponse, RawHttpTransport, check_status, decode_graphql,
        error_name, normalize_error, protocol, query,
    },
    probe_api::decode_server_deployment,
};

const CAPABILITIES: &str = "query workspaceCapabilities($id: String!) { serverConfig { type } workspace(id: $id) { role team memberCount permissions { Workspace_Users_Read Workspace_Users_Manage Workspace_Administrators_Manage Workspace_TransferOwner } quota { memberLimit } } }";
/// The Rust server returns at most 500 members. One more member than the page tells if more exist.
const MAX_MEMBER_PAGE: u32 = 499;
const MEMBERS: &str = "query workspaceMembers($id: String!, $skip: Int, $take: Int, $query: String) { workspace(id: $id) { memberCount members(skip: $skip, take: $take, query: $query) { id name email avatarUrl role status createdAt hasPassword } } }";
const INVITE: &str = "mutation inviteByEmails($workspaceId: String!, $emails: [String!]!) { inviteMembers(workspaceId: $workspaceId, emails: $emails) { email inviteId error } }";
const INVITE_LINK: &str =
    "query getInviteLink($id: String!) { workspace(id: $id) { inviteLink { link expireTime } } }";
const CREATE_LINK: &str = "mutation createInviteLink($workspaceId: String!, $expireTime: WorkspaceInviteLinkExpireTime!) { createInviteLink(workspaceId: $workspaceId, expireTime: $expireTime) { link expireTime } }";
const REVOKE_LINK: &str = "mutation revokeInviteLink($workspaceId: String!) { revokeInviteLink(workspaceId: $workspaceId) }";
const INVITE_INFO: &str = "query getInviteInfo($inviteId: String!) { getInviteInfo(inviteId: $inviteId) { workspace { id name } user { name } invitee { email } status } }";
const ACCEPT: &str =
    "mutation acceptInviteByInviteId($inviteId: String!) { acceptInviteById(inviteId: $inviteId) }";
const APPROVE: &str = "mutation approveWorkspaceTeamMember($workspaceId: String!, $userId: String!) { approveMember(workspaceId: $workspaceId, userId: $userId) }";
const GRANT: &str = "mutation grantWorkspaceTeamMember($workspaceId: String!, $userId: String!, $permission: Permission!) { grantMember(workspaceId: $workspaceId, userId: $userId, permission: $permission) }";
const REVOKE: &str = "mutation revokeMemberPermission($workspaceId: String!, $userId: String!) { revokeMember(workspaceId: $workspaceId, userId: $userId) }";
const LEAVE: &str =
    "mutation leaveWorkspace($workspaceId: String!) { leaveWorkspace(workspaceId: $workspaceId) }";

#[derive(Deserialize)]
enum WireRole {
    Owner,
    Admin,
    Collaborator,
    External,
}

impl From<WireRole> for WorkspaceRole {
    fn from(role: WireRole) -> Self {
        match role {
            WireRole::Owner => Self::Owner,
            WireRole::Admin => Self::Admin,
            WireRole::Collaborator => Self::Collaborator,
            WireRole::External => Self::External,
        }
    }
}

#[derive(Deserialize)]
enum WireStatus {
    Accepted,
    Pending,
    UnderReview,
    NeedMoreSeat,
    NeedMoreSeatAndReview,
    AllocatingSeat,
}

impl From<WireStatus> for MemberInviteStatus {
    fn from(status: WireStatus) -> Self {
        match status {
            WireStatus::Accepted => Self::Accepted,
            WireStatus::Pending => Self::Pending,
            WireStatus::UnderReview => Self::UnderReview,
            WireStatus::NeedMoreSeat => Self::NeedMoreSeat,
            WireStatus::NeedMoreSeatAndReview => Self::NeedMoreSeatAndReview,
            WireStatus::AllocatingSeat => Self::AllocatingSeat,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireInviteLink {
    link: String,
    expire_time: String,
}

impl WireInviteLink {
    fn into_info(self) -> RemoteResult<InviteLinkInfo> {
        Ok(InviteLinkInfo {
            expire_at_ms: parse_time_ms(&self.expire_time)?,
            link: self.link,
        })
    }
}

#[derive(Deserialize)]
struct Workspace<T> {
    workspace: Option<T>,
}

impl<T> Workspace<T> {
    fn into_inner(self) -> RemoteResult<T> {
        self.workspace.ok_or(RemoteError::PermissionRevoked)
    }
}

pub(crate) fn parse_time_ms(value: &str) -> RemoteResult<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|time| time.timestamp_millis())
        .map_err(|_| protocol("Invalid server timestamp"))
}

fn count(value: i64) -> RemoteResult<u32> {
    u32::try_from(value).map_err(|_| protocol("Invalid member count"))
}

/// Read a mutation result that the server returns as `true`.
fn receipt(data: &Value, field: &str) -> RemoteResult<()> {
    match data[field].as_bool() {
        Some(true) => Ok(()),
        _ => Err(protocol("Membership change has no receipt")),
    }
}

/// An invitation that the server cannot find has expired or was revoked.
fn invite_error(name: &str) -> Option<RemoteError> {
    matches!(name, "NOT_FOUND" | "LINK_EXPIRED" | "INVALID_INVITATION")
        .then_some(RemoteError::InvalidOrExpiredInvite)
}

fn decode_invite_response<D: DeserializeOwned>(
    response: &RawHttpResponse,
    now_ms: i64,
) -> RemoteResult<D> {
    if matches!(response.status, 408 | 429 | 500..=599) {
        return Err(normalize_error(
            &Value::Null,
            response.status,
            response,
            now_ms,
        ));
    }
    let name = error_name(response);
    if let Some(error) = name.as_deref().and_then(invite_error) {
        return Err(error);
    }
    if response.status == 404 && name.is_none() {
        return Err(RemoteError::InvalidOrExpiredInvite);
    }
    check_status(response, now_ms)?;
    decode_graphql(response, now_ms)
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    async fn invite_graphql<D: DeserializeOwned>(
        &mut self,
        scope: &AccountScope,
        operation: &str,
        document: &str,
        variables: Value,
    ) -> RemoteResult<D> {
        let ctx = self.scoped_context(scope)?;
        let request = query(&ctx, operation, document, variables)?;
        let response = self.send(&scope.origin, request).await?;
        decode_invite_response(&response, self.now_ms)
    }

    async fn preview(
        &mut self,
        scope: &AccountScope,
        token: &InviteToken,
    ) -> RemoteResult<InvitePreview> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Data {
            get_invite_info: Info,
        }
        #[derive(Deserialize)]
        struct Info {
            workspace: Named,
            user: Option<Named>,
            invitee: Option<Invitee>,
            status: Option<WireStatus>,
        }
        #[derive(Deserialize)]
        struct Named {
            #[serde(default)]
            id: Option<String>,
            name: Option<String>,
        }
        #[derive(Deserialize)]
        struct Invitee {
            email: Option<String>,
        }
        let data: Data = self
            .invite_graphql(
                scope,
                "getInviteInfo",
                INVITE_INFO,
                json!({ "inviteId": token.as_str() }),
            )
            .await?;
        let info = data.get_invite_info;
        Ok(InvitePreview {
            workspace_id: info
                .workspace
                .id
                .ok_or_else(|| protocol("Invitation has no workspace"))?,
            workspace_name: info.workspace.name.filter(|name| !name.is_empty()),
            inviter_name: info.user.and_then(|user| user.name),
            email: info.invitee.and_then(|invitee| invitee.email),
            status: info.status.map(Into::into),
        })
    }

    async fn mutate(
        &mut self,
        scope: &AccountScope,
        operation: &str,
        document: &str,
        variables: Value,
        field: &str,
    ) -> RemoteResult<()> {
        let ctx = self.scoped_context(scope)?;
        let request = query(&ctx, operation, document, variables)?;
        let data: Value = self.graphql(&scope.origin, request).await?;
        receipt(&data, field)
    }

    async fn grant(
        &mut self,
        scope: &AccountScope,
        workspace_id: &str,
        user_id: &MemberUserId,
        permission: &str,
    ) -> RemoteResult<()> {
        let variables = json!({
            "workspaceId": workspace_id,
            "userId": user_id.0,
            "permission": permission,
        });
        self.mutate(
            scope,
            "grantWorkspaceTeamMember",
            GRANT,
            variables,
            "grantMember",
        )
        .await
    }

    async fn confirm_acceptance_readonly(
        &mut self,
        scope: &AccountScope,
        token: &InviteToken,
        workspace_id: &str,
    ) -> RemoteResult<AcceptInviteOutcome> {
        if workspace_id.trim().is_empty() {
            return Err(protocol("Invitation has no workspace"));
        }
        match self.preview(scope, token).await {
            Ok(preview) => {
                if preview.workspace_id != workspace_id {
                    return Err(protocol("Invitation workspace changed"));
                }
                if let Some(status) = preview.status {
                    return Ok(AcceptInviteOutcome::from_status(workspace_id, status));
                }
            }
            Err(RemoteError::InvalidOrExpiredInvite) => {}
            Err(error) => return pending_confirmation_or_err(scope, workspace_id, error),
        }
        match self.list_workspaces(scope).await {
            Ok(workspaces) => {
                if workspaces
                    .iter()
                    .any(|workspace| workspace.id == workspace_id)
                {
                    Ok(AcceptInviteOutcome::Accepted {
                        workspace_id: workspace_id.to_owned(),
                    })
                } else {
                    Err(RemoteError::InvalidOrExpiredInvite)
                }
            }
            Err(error) => pending_confirmation_or_err(scope, workspace_id, error),
        }
    }
}

impl<T: RawHttpTransport> WorkspaceMembersPort for CompatV027Adapter<T> {
    fn public_user_by_id<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, PublicUserLookup> {
        self.fetch_public_user(scope, id)
    }

    fn mention_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, MentionOutcome> {
        self.send_mention(scope, input)
    }

    fn can_manage_doc_users<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, bool> {
        self.fetch_doc_user_management(scope, input)
    }

    fn grant_mention_reader<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, ()> {
        self.grant_doc_reader(scope, input)
    }

    fn workspace_capabilities<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                server_config: ServerConfig,
                workspace: Option<Ws>,
            }
            #[derive(Deserialize)]
            struct ServerConfig {
                #[serde(rename = "type")]
                kind: String,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Ws {
                role: WireRole,
                #[serde(default)]
                team: bool,
                member_count: i64,
                permissions: Permissions,
                quota: Quota,
            }
            #[derive(Deserialize)]
            struct Permissions {
                #[serde(rename = "Workspace_Users_Read")]
                users_read: bool,
                #[serde(rename = "Workspace_Users_Manage")]
                users_manage: bool,
                #[serde(rename = "Workspace_Administrators_Manage")]
                administrators_manage: bool,
                #[serde(rename = "Workspace_TransferOwner")]
                transfer_owner: bool,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Quota {
                member_limit: Option<i64>,
            }
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "workspaceCapabilities",
                CAPABILITIES,
                json!({ "id": workspace_id }),
            )?;
            let data: Data = self.graphql(&scope.origin, request).await?;
            let ws = data.workspace.ok_or(RemoteError::PermissionRevoked)?;
            let role = WorkspaceRole::from(ws.role);
            Ok(WorkspaceCapabilities {
                users_read: ws.permissions.users_read,
                users_manage: ws.permissions.users_manage,
                administrators_manage: ws.permissions.administrators_manage,
                transfer_owner: ws.permissions.transfer_owner,
                is_owner: role == WorkspaceRole::Owner,
                is_admin: role == WorkspaceRole::Admin,
                seat_limit: ws.quota.member_limit.map(count).transpose()?,
                member_count: count(ws.member_count)?,
                is_team: ws.team,
                is_selfhosted: decode_server_deployment(&data.server_config.kind)?
                    == ServerDeployment::Selfhosted,
            })
        })
    }

    fn list_members<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        member_query: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Ws {
                member_count: i64,
                members: Vec<Member>,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Member {
                id: String,
                name: Option<String>,
                email: Option<String>,
                avatar_url: Option<String>,
                role: WireRole,
                status: WireStatus,
                #[serde(default)]
                created_at: Option<String>,
                #[serde(default)]
                has_password: Option<bool>,
            }
            let skip = i32::try_from(member_query.skip)
                .map_err(|_| protocol("Member query skip exceeds GraphQL Int"))?;
            let take = member_query.take.clamp(1, MAX_MEMBER_PAGE);
            let search = member_query.query.filter(|text| !text.is_empty());
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "workspaceMembers",
                MEMBERS,
                json!({
                    "id": workspace_id,
                    "skip": skip,
                    "take": take + 1,
                    "query": search,
                }),
            )?;
            let data: Workspace<Ws> = self.graphql(&scope.origin, request).await?;
            let mut ws = data.into_inner()?;
            let total_count = count(ws.member_count)?;
            let has_more = ws.members.len() > take as usize;
            ws.members.truncate(take as usize);
            let members = ws
                .members
                .into_iter()
                .map(|member| {
                    Ok(WorkspaceMember {
                        user_id: Some(member.id).filter(|id| !id.is_empty()),
                        email: member.email,
                        name: member.name,
                        avatar_url: member.avatar_url,
                        role: member.role.into(),
                        status: member.status.into(),
                        created_at_ms: member
                            .created_at
                            .as_deref()
                            .map(parse_time_ms)
                            .transpose()?,
                        has_password: member.has_password,
                    })
                })
                .collect::<RemoteResult<_>>()?;
            Ok(MemberPage {
                members,
                total_count,
                has_more,
            })
        })
    }

    fn invite_by_emails<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        emails: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                invite_members: Vec<Entry>,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Entry {
                email: String,
                invite_id: Option<String>,
                error: Option<Value>,
            }
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "inviteByEmails",
                INVITE,
                json!({ "workspaceId": workspace_id, "emails": emails }),
            )?;
            let data: Data = self.graphql(&scope.origin, request).await?;
            if data.invite_members.len() != emails.len() {
                return Err(protocol("Invitation results do not match the request"));
            }
            let now_ms = self.now_ms;
            Ok(data
                .invite_members
                .into_iter()
                .map(|entry| {
                    let status = match (entry.invite_id, entry.error) {
                        (_, Some(error)) if !error.is_null() => {
                            InviteEntryStatus::Failed(entry_error(&error, now_ms))
                        }
                        (Some(_), _) => InviteEntryStatus::Invited,
                        (None, _) => {
                            InviteEntryStatus::Failed(protocol("Invitation has no receipt"))
                        }
                    };
                    InviteOutcome {
                        email: entry.email,
                        status,
                    }
                })
                .collect())
        })
    }

    fn get_invite_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Ws {
                invite_link: Option<WireInviteLink>,
            }
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "getInviteLink",
                INVITE_LINK,
                json!({ "id": workspace_id }),
            )?;
            let data: Workspace<Ws> = self.graphql(&scope.origin, request).await?;
            data.into_inner()?
                .invite_link
                .map(WireInviteLink::into_info)
                .transpose()
        })
    }

    fn create_invite_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        ttl: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                create_invite_link: WireInviteLink,
            }
            let expire_time = match ttl {
                InviteLinkTtl::OneDay => "OneDay",
                InviteLinkTtl::ThreeDays => "ThreeDays",
                InviteLinkTtl::OneWeek => "OneWeek",
                InviteLinkTtl::OneMonth => "OneMonth",
            };
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "createInviteLink",
                CREATE_LINK,
                json!({ "workspaceId": workspace_id, "expireTime": expire_time }),
            )?;
            let data: Data = self.graphql(&scope.origin, request).await?;
            data.create_invite_link.into_info()
        })
    }

    fn revoke_invite_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "revokeInviteLink",
                REVOKE_LINK,
                json!({ "workspaceId": workspace_id }),
            )?;
            let data: Value = self.graphql(&scope.origin, request).await?;
            // The server returns `false` when no link exists, which is the requested state.
            data["revokeInviteLink"]
                .as_bool()
                .map(|_| ())
                .ok_or_else(|| protocol("Invite link revocation has no receipt"))
        })
    }

    fn preview_invite<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        Box::pin(self.preview(scope, token))
    }

    fn accept_invite<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        Box::pin(async move {
            match self.accept_invite_outcome(scope, token, None).await? {
                AcceptInviteOutcome::Accepted { .. } => Ok(MemberInviteStatus::Accepted),
                AcceptInviteOutcome::PendingReview { status, .. } => Ok(status),
                AcceptInviteOutcome::NeedMoreSeat { .. } => Ok(MemberInviteStatus::NeedMoreSeat),
                AcceptInviteOutcome::PendingConfirmation {
                    reason,
                    retry_after_ms,
                    ..
                } => Err(match reason {
                    InviteConfirmationReason::RateLimited => {
                        RemoteError::RateLimited { retry_after_ms }
                    }
                    InviteConfirmationReason::TransientNetwork => RemoteError::TransientNetwork,
                }),
            }
        })
    }

    fn accept_invite_outcome<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
        known_workspace_id: Option<&'a str>,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        Box::pin(async move {
            // Reuse a known workspace ID from an earlier preview so acceptance skips an extra
            // rate-limited `getInviteInfo` round-trip.
            let workspace_id = match known_workspace_id.filter(|id| !id.trim().is_empty()) {
                Some(workspace_id) => workspace_id.to_owned(),
                None => self.preview(scope, token).await?.workspace_id,
            };
            if workspace_id.trim().is_empty() {
                return Err(protocol("Invitation has no workspace"));
            }
            let data: Value = self
                .invite_graphql(
                    scope,
                    "acceptInviteByInviteId",
                    ACCEPT,
                    json!({ "inviteId": token.as_str() }),
                )
                .await?;
            receipt(&data, "acceptInviteById")?;
            self.confirm_acceptance_readonly(scope, token, &workspace_id)
                .await
        })
    }

    fn confirm_invite_acceptance<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        Box::pin(self.confirm_acceptance_readonly(scope, token, workspace_id))
    }

    fn approve_member<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(self.mutate(
            scope,
            "approveWorkspaceTeamMember",
            APPROVE,
            json!({ "workspaceId": workspace_id, "userId": user_id.0 }),
            "approveMember",
        ))
    }

    fn update_member_role<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        user_id: &'a MemberUserId,
        role: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async move {
            let permission = match role {
                WorkspaceRole::Admin => "Admin",
                WorkspaceRole::Collaborator => "Collaborator",
                // The server treats `Owner` as a transfer and `External` as a removal.
                WorkspaceRole::Owner | WorkspaceRole::External => {
                    return Err(protocol("Unsupported member role change"));
                }
            };
            self.grant(scope, workspace_id, user_id, permission).await
        })
    }

    fn transfer_ownership<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        new_owner_user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(self.grant(scope, workspace_id, new_owner_user_id, "Owner"))
    }

    fn revoke_member<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(self.mutate(
            scope,
            "revokeMemberPermission",
            REVOKE,
            json!({ "workspaceId": workspace_id, "userId": user_id.0 }),
            "revokeMember",
        ))
    }

    fn leave_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(self.mutate(
            scope,
            "leaveWorkspace",
            LEAVE,
            json!({ "workspaceId": workspace_id }),
            "leaveWorkspace",
        ))
    }
}

/// Convert rate-limit or transient confirmation read errors into `PendingConfirmation` after a
/// write receipt has been recorded.
fn pending_confirmation_or_err(
    scope: &AccountScope,
    workspace_id: &str,
    error: RemoteError,
) -> RemoteResult<AcceptInviteOutcome> {
    match error {
        RemoteError::RateLimited { retry_after_ms } => {
            Ok(AcceptInviteOutcome::pending_confirmation(
                scope.clone(),
                workspace_id,
                InviteConfirmationReason::RateLimited,
                retry_after_ms,
            ))
        }
        RemoteError::TransientNetwork => Ok(AcceptInviteOutcome::pending_confirmation(
            scope.clone(),
            workspace_id,
            InviteConfirmationReason::TransientNetwork,
            None,
        )),
        other => Err(other),
    }
}

/// Map the error object of one invitation entry like a request error.
fn entry_error(error: &Value, now_ms: i64) -> RemoteError {
    let response = RawHttpResponse {
        status: 200,
        headers: Vec::new(),
        body: Vec::new(),
    };
    normalize_error(error, 200, &response, now_ms)
}
