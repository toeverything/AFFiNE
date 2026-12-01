use affine_client::remote::{
    InviteLinkInfo, InviteLinkTtl, InviteOutcome, InvitePreview, InviteToken, MemberInviteStatus,
    MemberPage, MemberQuery, MemberUserId, MentionInput, MentionOutcome, RemoteError, RemoteFuture,
    WorkspaceCapabilities, WorkspaceMember, WorkspaceMembersPort, WorkspaceRole,
};
use affine_store::AccountScope;

use super::Members;

impl WorkspaceMembersPort for Members {
    fn workspace_capabilities<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        let allowed = self.0.can_manage_workspace_users.get().unwrap_or(true);
        let failed = self.0.fail_workspace_capabilities.get();
        Box::pin(async move {
            if failed {
                return Err(RemoteError::TransientNetwork);
            }
            Ok(WorkspaceCapabilities {
                users_read: true,
                users_manage: allowed,
                administrators_manage: true,
                transfer_owner: true,
                is_owner: true,
                is_admin: true,
                seat_limit: None,
                member_count: 3,
                is_team: false,
                is_selfhosted: false,
            })
        })
    }
    fn list_members<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        query: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        let server = &self.0;
        server.member_pages.set(server.member_pages.get() + 1);
        server.note(format!("members:{}", query.skip));
        let filter_page = query.take == 8;
        if filter_page {
            server.filter_queries.borrow_mut().push((
                scope.clone(),
                workspace_id.to_owned(),
                query.clone(),
            ));
        }
        let stale = server.stale_first.get() && server.member_pages.get() == 1;
        let member = |user_id: Option<&str>, name: Option<&str>, email: &str| WorkspaceMember {
            user_id: user_id.map(Into::into),
            email: Some(email.into()),
            name: name.map(Into::into),
            avatar_url: None,
            role: WorkspaceRole::Collaborator,
            status: MemberInviteStatus::Accepted,
            created_at_ms: None,
            has_password: None,
        };
        let mut members = if stale {
            vec![member(Some("ghost"), Some("Ghost"), "ghost@example.com")]
        } else if workspace_id == "remote-a" {
            vec![
                member(Some("lin"), Some("Lin Chen"), "lin@example.com"),
                member(Some("mei"), Some(" "), "mei@example.com"),
                if server.filter_fixture {
                    member(Some("lin-work"), Some("Lin Chen"), "alias@example.com")
                } else if server.panel_fixture {
                    member(Some("bert"), Some("Bert"), "bert@example.com")
                } else {
                    member(None, Some("Pending"), "pending@example.com")
                },
            ]
        } else {
            vec![member(Some("bert"), Some("Bert"), "bert@example.com")]
        };
        if let Some(query) = &query.query {
            let query = query.to_lowercase();
            members.retain(|member| {
                [member.name.as_deref(), member.email.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|text| text.to_lowercase().contains(&query))
            });
        }
        let (skip, total) = (query.skip as usize, members.len());
        let take = if filter_page { query.take as usize } else { 1 };
        let failed = server.failing_member_page.get() == Some(query.skip);
        if failed {
            server.failing_member_page.set(None);
        }
        let answer = server.answer();
        Box::pin(async move {
            answer.await;
            if failed {
                return Err(RemoteError::TransientNetwork);
            }
            Ok(MemberPage {
                members: members.into_iter().skip(skip).take(take).collect(),
                total_count: total as u32,
                has_more: skip + take < total,
            })
        })
    }
    fn public_user_by_id<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, affine_client::remote::PublicUserLookup> {
        Box::pin(async move {
            Ok(affine_client::remote::PublicUserLookup::Found(
                affine_client::remote::PublicUser {
                    id: id.to_owned(),
                    name: Some(" \r\n ".into()),
                    avatar_url: None,
                },
            ))
        })
    }

    fn mention_user<'a>(
        &'a mut self,
        _: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, MentionOutcome> {
        let server = &self.0;
        let id = server.mention_calls.get() + 1;
        server.mention_calls.set(id);
        if server.hold_mention_at.get() == id {
            server.held.set(true);
        }
        let answer = server.answer();
        Box::pin(async move {
            answer.await;
            assert_eq!(input.user_id, "bert");
            if server.deny_mention_once.get()
                && (id == 1
                    || (!server.mention_access_changed.get()
                        && server.mention_grants.borrow().is_empty()))
            {
                Ok(MentionOutcome::DocAccessDenied)
            } else if server.fail_mention_resend.get() {
                Err(RemoteError::TransientNetwork)
            } else {
                Ok(MentionOutcome::Sent(format!("notice-{id}")))
            }
        })
    }
    fn can_manage_doc_users<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a MentionInput,
    ) -> RemoteFuture<'a, bool> {
        self.0
            .mention_permission_reads
            .set(self.0.mention_permission_reads.get() + 1);
        let allowed = self.0.manage_mention_users.get();
        Box::pin(async move { Ok(allowed) })
    }

    fn grant_mention_reader<'a>(
        &'a mut self,
        _: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, ()> {
        self.0.mention_grants.borrow_mut().push(input.clone());
        if self.0.hold_mention_grant.get() {
            self.0.held.set(true);
        }
        let answer = self.0.answer();
        Box::pin(async move {
            answer.await;
            Ok(())
        })
    }

    fn invite_by_emails<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn get_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn create_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn revoke_invite_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn preview_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        Box::pin(async {
            Ok(InvitePreview {
                workspace_id: "remote-b".into(),
                workspace_name: Some("Team".into()),
                inviter_name: Some("Lin Chen".into()),
                email: None,
                status: None,
            })
        })
    }
    fn accept_invite<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn approve_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn update_member_role<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
        _: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn transfer_ownership<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
    fn revoke_member<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        self.0.note(format!("revoke:{}", user_id.0));
        Box::pin(async { Ok(()) })
    }
    fn leave_workspace<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> RemoteFuture<'a, ()> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
}
