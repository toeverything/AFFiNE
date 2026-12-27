//! Workspace membership and document publication ports for [`AndroidCloudMobileHost`].

use affine_client::remote::{
    AcceptInviteOutcome, DocPublicationPort, DocShareState, InviteLinkInfo, InviteLinkTtl,
    InviteOutcome, InvitePreview, InviteToken, MemberInviteStatus, MemberPage, MemberQuery,
    MemberUserId, MentionInput, MentionOutcome, PublicDocSummary, PublicDocViewMode,
    PublicUserLookup, RemoteFuture, WorkspaceCapabilities, WorkspaceMembersPort, WorkspaceRole,
};
use affine_store::AccountScope;

use super::AndroidCloudMobileHost;

impl WorkspaceMembersPort for AndroidCloudMobileHost {
    fn public_user_by_id<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, PublicUserLookup> {
        scoped!(self.run_scoped(scope) public_user_by_id(id))
    }

    fn mention_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, MentionOutcome> {
        scoped!(self.run_scoped(scope) mention_user(input))
    }

    fn can_manage_doc_users<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, bool> {
        scoped!(self.run_scoped(scope) can_manage_doc_users(input))
    }

    fn grant_mention_reader<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a MentionInput,
    ) -> RemoteFuture<'a, ()> {
        scoped!(self.run_scoped(scope) grant_mention_reader(input))
    }

    fn workspace_capabilities<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, WorkspaceCapabilities> {
        let (scope, workspace_id) = (scope.clone(), workspace_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            let (scope, workspace_id) = (scope.clone(), workspace_id.clone());
            Box::pin(async move { adapter.workspace_capabilities(&scope, &workspace_id).await })
        })
    }

    fn list_members<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        query: MemberQuery,
    ) -> RemoteFuture<'a, MemberPage> {
        let (scope, workspace_id) = (scope.clone(), workspace_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            let (scope, workspace_id, query) = (scope.clone(), workspace_id.clone(), query.clone());
            Box::pin(async move { adapter.list_members(&scope, &workspace_id, query).await })
        })
    }

    fn invite_by_emails<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        emails: &'a [String],
    ) -> RemoteFuture<'a, Vec<InviteOutcome>> {
        let (scope, workspace_id, emails) =
            (scope.clone(), workspace_id.to_owned(), emails.to_vec());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move {
                adapter
                    .invite_by_emails(&scope, &workspace_id, &emails)
                    .await
            })
        })
    }

    fn get_invite_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Option<InviteLinkInfo>> {
        let (scope, workspace_id) = (scope.clone(), workspace_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            let (scope, workspace_id) = (scope.clone(), workspace_id.clone());
            Box::pin(async move { adapter.get_invite_link(&scope, &workspace_id).await })
        })
    }

    fn create_invite_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        ttl: InviteLinkTtl,
    ) -> RemoteFuture<'a, InviteLinkInfo> {
        let (scope, workspace_id) = (scope.clone(), workspace_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move { adapter.create_invite_link(&scope, &workspace_id, ttl).await })
        })
    }

    fn revoke_invite_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        let (scope, workspace_id) = (scope.clone(), workspace_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move { adapter.revoke_invite_link(&scope, &workspace_id).await })
        })
    }

    fn preview_invite<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
    ) -> RemoteFuture<'a, InvitePreview> {
        let (scope, token) = (scope.clone(), token.clone());
        self.run_scoped(scope.clone(), move |adapter| {
            let (scope, token) = (scope.clone(), token.clone());
            Box::pin(async move { adapter.preview_invite(&scope, &token).await })
        })
    }

    fn accept_invite<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
    ) -> RemoteFuture<'a, MemberInviteStatus> {
        let (scope, token) = (scope.clone(), token.clone());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move { adapter.accept_invite(&scope, &token).await })
        })
    }

    fn accept_invite_outcome<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
        known_workspace_id: Option<&'a str>,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        let (scope, token, known_workspace_id) = (
            scope.clone(),
            token.clone(),
            known_workspace_id.map(str::to_owned),
        );
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move {
                adapter
                    .accept_invite_outcome(&scope, &token, known_workspace_id.as_deref())
                    .await
            })
        })
    }

    fn confirm_invite_acceptance<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        token: &'a InviteToken,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, AcceptInviteOutcome> {
        let (scope, token, workspace_id) = (scope.clone(), token.clone(), workspace_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            let (scope, token, workspace_id) = (scope.clone(), token.clone(), workspace_id.clone());
            Box::pin(async move {
                adapter
                    .confirm_invite_acceptance(&scope, &token, &workspace_id)
                    .await
            })
        })
    }

    fn approve_member<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        let (scope, workspace_id, user_id) =
            (scope.clone(), workspace_id.to_owned(), user_id.clone());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move {
                adapter
                    .approve_member(&scope, &workspace_id, &user_id)
                    .await
            })
        })
    }

    fn update_member_role<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        user_id: &'a MemberUserId,
        role: WorkspaceRole,
    ) -> RemoteFuture<'a, ()> {
        let (scope, workspace_id, user_id) =
            (scope.clone(), workspace_id.to_owned(), user_id.clone());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move {
                adapter
                    .update_member_role(&scope, &workspace_id, &user_id, role)
                    .await
            })
        })
    }

    fn transfer_ownership<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        new_owner_user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        let (scope, workspace_id, new_owner_user_id) = (
            scope.clone(),
            workspace_id.to_owned(),
            new_owner_user_id.clone(),
        );
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move {
                adapter
                    .transfer_ownership(&scope, &workspace_id, &new_owner_user_id)
                    .await
            })
        })
    }

    fn revoke_member<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        user_id: &'a MemberUserId,
    ) -> RemoteFuture<'a, ()> {
        let (scope, workspace_id, user_id) =
            (scope.clone(), workspace_id.to_owned(), user_id.clone());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move { adapter.revoke_member(&scope, &workspace_id, &user_id).await })
        })
    }

    fn leave_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        let (scope, workspace_id) = (scope.clone(), workspace_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move { adapter.leave_workspace(&scope, &workspace_id).await })
        })
    }
}

impl DocPublicationPort for AndroidCloudMobileHost {
    fn get_doc_share_state<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        let (scope, workspace_id, doc_id) =
            (scope.clone(), workspace_id.to_owned(), doc_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            let (scope, workspace_id, doc_id) =
                (scope.clone(), workspace_id.clone(), doc_id.clone());
            Box::pin(async move {
                adapter
                    .get_doc_share_state(&scope, &workspace_id, &doc_id)
                    .await
            })
        })
    }

    fn publish_doc<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        mode: PublicDocViewMode,
    ) -> RemoteFuture<'a, DocShareState> {
        let (scope, workspace_id, doc_id) =
            (scope.clone(), workspace_id.to_owned(), doc_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move {
                adapter
                    .publish_doc(&scope, &workspace_id, &doc_id, mode)
                    .await
            })
        })
    }

    fn revoke_public_doc<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
    ) -> RemoteFuture<'a, DocShareState> {
        let (scope, workspace_id, doc_id) =
            (scope.clone(), workspace_id.to_owned(), doc_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move {
                adapter
                    .revoke_public_doc(&scope, &workspace_id, &doc_id)
                    .await
            })
        })
    }

    fn list_public_docs<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
        let (scope, workspace_id) = (scope.clone(), workspace_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            let (scope, workspace_id) = (scope.clone(), workspace_id.clone());
            Box::pin(async move { adapter.list_public_docs(&scope, &workspace_id).await })
        })
    }
}
