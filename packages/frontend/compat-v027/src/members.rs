use affine_client::remote::{
    AcceptInviteOutcome, CatalogPort, InviteConfirmationReason, InviteEntryStatus, InviteLinkInfo,
    InviteLinkTtl, InviteOutcome, InvitePreview, InviteToken, MemberInviteStatus, MemberPage,
    MemberQuery, MemberUserId, MentionInput, MentionOutcome, PublicUserLookup, RemoteError,
    RemoteFuture, RemoteResult, ServerDeployment, WorkspaceCapabilities, WorkspaceMember,
    WorkspaceMembersPort, WorkspaceRole,
};
use affine_store::AccountScope;
use serde_json::{Map, Value, json};

use crate::{
    http::{
        CompatV027Adapter, RawHttpResponse, RawHttpTransport, check_status, decode_graphql_value,
        error_name, normalize_error, protocol, query,
    },
    json_decode::{
        as_object, default_bool, opt_bool, opt_i64, opt_object, opt_str, opt_string, opt_value,
        req_array, req_bool, req_i64, req_object, req_str, req_string,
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

fn decode_role(raw: &str) -> RemoteResult<WorkspaceRole> {
    match raw {
        "Owner" => Ok(WorkspaceRole::Owner),
        "Admin" => Ok(WorkspaceRole::Admin),
        "Collaborator" => Ok(WorkspaceRole::Collaborator),
        "External" => Ok(WorkspaceRole::External),
        _ => Err(protocol("Invalid workspace role")),
    }
}

fn decode_status(raw: &str) -> RemoteResult<MemberInviteStatus> {
    match raw {
        "Accepted" => Ok(MemberInviteStatus::Accepted),
        "Pending" => Ok(MemberInviteStatus::Pending),
        "UnderReview" => Ok(MemberInviteStatus::UnderReview),
        "NeedMoreSeat" => Ok(MemberInviteStatus::NeedMoreSeat),
        "NeedMoreSeatAndReview" => Ok(MemberInviteStatus::NeedMoreSeatAndReview),
        "AllocatingSeat" => Ok(MemberInviteStatus::AllocatingSeat),
        _ => Err(protocol("Invalid member invite status")),
    }
}

fn decode_invite_link(obj: &Map<String, Value>) -> RemoteResult<InviteLinkInfo> {
    let link = req_string(obj, "link")?;
    let expire_time = req_str(obj, "expireTime")?;
    Ok(InviteLinkInfo {
        expire_at_ms: parse_time_ms(expire_time)?,
        link,
    })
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

fn decode_invite_response(response: &RawHttpResponse, now_ms: i64) -> RemoteResult<Value> {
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
    decode_graphql_value(response, now_ms)
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    async fn invite_graphql(
        &mut self,
        scope: &AccountScope,
        operation: &str,
        document: &str,
        variables: Value,
    ) -> RemoteResult<Value> {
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
        let data = self
            .invite_graphql(
                scope,
                "getInviteInfo",
                INVITE_INFO,
                json!({ "inviteId": token.as_str() }),
            )
            .await?;
        let info = req_object(as_object(&data)?, "getInviteInfo")?;
        let ws = req_object(info, "workspace")?;
        let workspace_id =
            opt_string(ws, "id")?.ok_or_else(|| protocol("Invitation has no workspace"))?;
        let workspace_name = opt_string(ws, "name")?.filter(|name| !name.is_empty());
        let inviter_name = opt_object(info, "user")?
            .map(|u| {
                let _ = opt_str(u, "id")?;
                opt_string(u, "name")
            })
            .transpose()?
            .flatten();
        let email = opt_object(info, "invitee")?
            .map(|i| opt_string(i, "email"))
            .transpose()?
            .flatten();
        let status = opt_str(info, "status")?.map(decode_status).transpose()?;
        Ok(InvitePreview {
            workspace_id,
            workspace_name,
            inviter_name,
            email,
            status,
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
        let data = self.graphql_value(&scope.origin, request).await?;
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
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "workspaceCapabilities",
                CAPABILITIES,
                json!({ "id": workspace_id }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let obj = as_object(&data)?;
            let server_kind = req_str(req_object(obj, "serverConfig")?, "type")?;
            let ws = opt_object(obj, "workspace")?.ok_or(RemoteError::PermissionRevoked)?;
            let role = decode_role(req_str(ws, "role")?)?;
            let is_team = default_bool(ws, "team")?;
            let member_count = req_i64(ws, "memberCount")?;
            let perms = req_object(ws, "permissions")?;
            let quota = req_object(ws, "quota")?;
            Ok(WorkspaceCapabilities {
                users_read: req_bool(perms, "Workspace_Users_Read")?,
                users_manage: req_bool(perms, "Workspace_Users_Manage")?,
                administrators_manage: req_bool(perms, "Workspace_Administrators_Manage")?,
                transfer_owner: req_bool(perms, "Workspace_TransferOwner")?,
                is_owner: role == WorkspaceRole::Owner,
                is_admin: role == WorkspaceRole::Admin,
                seat_limit: opt_i64(quota, "memberLimit")?.map(count).transpose()?,
                member_count: count(member_count)?,
                is_team,
                is_selfhosted: decode_server_deployment(server_kind)?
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
            let data = self.graphql_value(&scope.origin, request).await?;
            let ws = opt_object(as_object(&data)?, "workspace")?
                .ok_or(RemoteError::PermissionRevoked)?;
            let total_count = count(req_i64(ws, "memberCount")?)?;
            let raw_members = req_array(ws, "members")?;
            let has_more = raw_members.len() > take as usize;
            let mut validated = Vec::with_capacity(raw_members.len().min(take as usize));
            for (idx, item) in raw_members.iter().enumerate() {
                let m = as_object(item)?;
                let id = req_string(m, "id")?;
                let email = opt_string(m, "email")?;
                let name = opt_string(m, "name")?;
                let avatar_url = opt_string(m, "avatarUrl")?;
                let role = decode_role(req_str(m, "role")?)?;
                let status = decode_status(req_str(m, "status")?)?;
                let created_at = opt_str(m, "createdAt")?;
                let has_password = opt_bool(m, "hasPassword")?;
                if idx < take as usize {
                    validated.push((
                        id,
                        email,
                        name,
                        avatar_url,
                        role,
                        status,
                        created_at,
                        has_password,
                    ));
                }
            }
            let members = validated
                .into_iter()
                .map(
                    |(id, email, name, avatar_url, role, status, created_at, has_password)| {
                        Ok(WorkspaceMember {
                            user_id: Some(id).filter(|id| !id.is_empty()),
                            email,
                            name,
                            avatar_url,
                            role,
                            status,
                            created_at_ms: created_at.map(parse_time_ms).transpose()?,
                            has_password,
                        })
                    },
                )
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
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "inviteByEmails",
                INVITE,
                json!({ "workspaceId": workspace_id, "emails": emails }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let entries = req_array(as_object(&data)?, "inviteMembers")?;
            if entries.len() != emails.len() {
                return Err(protocol("Invitation results do not match the request"));
            }
            let now_ms = self.now_ms;
            entries
                .iter()
                .map(|item| {
                    let entry = as_object(item)?;
                    let email = req_string(entry, "email")?;
                    let invite_id = opt_string(entry, "inviteId")?;
                    let error = opt_value(entry, "error");
                    let status = match (invite_id, error) {
                        (_, Some(error)) => InviteEntryStatus::Failed(entry_error(&error, now_ms)),
                        (Some(_), _) => InviteEntryStatus::Invited,
                        (None, _) => {
                            InviteEntryStatus::Failed(protocol("Invitation has no receipt"))
                        }
                    };
                    Ok(InviteOutcome { email, status })
                })
                .collect()
        })
    }

    fn get_invite_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "getInviteLink",
                INVITE_LINK,
                json!({ "id": workspace_id }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let ws = opt_object(as_object(&data)?, "workspace")?
                .ok_or(RemoteError::PermissionRevoked)?;
            opt_object(ws, "inviteLink")?
                .map(decode_invite_link)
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
            let data = self.graphql_value(&scope.origin, request).await?;
            decode_invite_link(req_object(as_object(&data)?, "createInviteLink")?)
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
            let data = self.graphql_value(&scope.origin, request).await?;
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
