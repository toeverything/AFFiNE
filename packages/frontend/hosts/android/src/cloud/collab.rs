//! Collaboration ports (`MobileCloudHost`) for the Android host.
//!
//! Scoped ports use the account worker for credentials. The HTTP transport checks rejection
//! responses before it retries an exchange. Anonymous ports send no account credentials.

use std::sync::Arc;

use affine_client::remote::{
    AcceptInviteOutcome, AccountProfile, AuthorizedBlobSource, BlobPort, BlobReceipt, ByteStream,
    ByteStreamPort, CatalogPort, Comment, CommentChangePage, CommentTarget, CommentsPort,
    CreateCommentInput, CreateReplyInput, DocHistoryEntry, DocHistoryPage, DocHistoryPort,
    DocHistorySnapshot, DocPublicationPort, DocShareState, InviteLinkInfo, InviteLinkTtl,
    InviteOutcome, InvitePreview, InviteToken, MemberInviteStatus, MemberPage, MemberQuery,
    MemberUserId, MentionInput, MentionOutcome, Notification, NotificationsPort, Page, PageQuery,
    PublicDocSummary, PublicDocViewMode, PublicUserLookup, Quota, RemoteError, RemoteFuture,
    RemoteWorkspace, Reply, ServerProbe, ServerProbePort, StreamRequest, WorkspaceCapabilities,
    WorkspaceMembersPort, WorkspaceRole,
};
use affine_compat_v027::CompatV027Adapter;
use affine_mobile::state::MobileCloudHost;
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::Value;

use super::{
    collab_dispatch::{CloudDispatch, ScopedHttp, current_dispatch},
    transport::AndroidHttpTransport,
};

enum HostTarget {
    Active,
    Bound(Arc<CloudDispatch>),
}

/// [`MobileCloudHost`] backed by `CloudRuntime`'s `AuthCoordinator` and `AndroidHttpTransport`.
pub struct AndroidCloudMobileHost {
    target: HostTarget,
}

impl AndroidCloudMobileHost {
    pub fn active() -> Self {
        Self {
            target: HostTarget::Active,
        }
    }

    pub(super) fn bound(dispatch: Arc<CloudDispatch>) -> Self {
        Self {
            target: HostTarget::Bound(dispatch),
        }
    }

    fn resolve_dispatch(&self) -> Option<Arc<CloudDispatch>> {
        match &self.target {
            HostTarget::Active => current_dispatch(),
            HostTarget::Bound(dispatch) => Some(dispatch.clone()),
        }
    }

    fn run_unscoped<R, F>(&self, op: F) -> RemoteFuture<'_, R>
    where
        R: 'static,
        F: for<'a> FnOnce(&'a mut CompatV027Adapter<AndroidHttpTransport>) -> RemoteFuture<'a, R>
            + Send
            + 'static,
    {
        Box::pin(async move {
            let Some(dispatch) = self.resolve_dispatch() else {
                return Err(RemoteError::TransientNetwork);
            };
            let mut adapter = dispatch.unscoped_adapter();
            op(&mut adapter).await
        })
    }

    fn run_scoped<R, F>(&self, scope: AccountScope, op: F) -> RemoteFuture<'_, R>
    where
        R: 'static,
        F: for<'a> FnOnce(&'a mut CompatV027Adapter<ScopedHttp>) -> RemoteFuture<'a, R>
            + Send
            + 'static,
    {
        Box::pin(async move {
            let dispatch = self
                .resolve_dispatch()
                .ok_or(RemoteError::TransientNetwork)?;
            let (mut adapter, epoch) = dispatch.scoped_adapter(&scope).await?;
            match op(&mut adapter).await {
                Ok(value) => Ok(value),
                Err(error) => Err(dispatch.classify(scope, epoch, error).await),
            }
        })
    }
}

impl ServerProbePort for AndroidCloudMobileHost {
    fn probe<'a>(&'a mut self, origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        let origin = origin.clone();
        self.run_unscoped(move |adapter| Box::pin(async move { adapter.probe(&origin).await }))
    }
}

impl CatalogPort for AndroidCloudMobileHost {
    fn list_workspaces<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        let scope = scope.clone();
        self.run_scoped(scope.clone(), move |adapter| {
            let scope = scope.clone();
            Box::pin(async move { adapter.list_workspaces(&scope).await })
        })
    }

    fn create_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        name: &'a str,
        init_update_v1: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        let (scope, name) = (scope.clone(), name.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move {
                adapter
                    .create_workspace(&scope, &name, init_update_v1)
                    .await
            })
        })
    }

    fn delete_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        let (scope, workspace_id) = (scope.clone(), workspace_id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move { adapter.delete_workspace(&scope, &workspace_id).await })
        })
    }

    fn account_profile<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        let scope = scope.clone();
        self.run_scoped(scope.clone(), move |adapter| {
            let scope = scope.clone();
            Box::pin(async move { adapter.account_profile(&scope).await })
        })
    }

    fn quota<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        let scope = scope.clone();
        self.run_scoped(scope.clone(), move |adapter| {
            let scope = scope.clone();
            Box::pin(async move { adapter.quota(&scope).await })
        })
    }
}

/// Forward one scoped port call to the adapter with owned copies of its arguments.
macro_rules! scoped {
    ($host:ident.$run:ident($scope:ident) $call:ident($($arg:ident),*)) => {{
        let scope = $scope.clone();
        $(let $arg = $arg.to_owned();)*
        $host.$run(scope.clone(), move |adapter| {
            let scope = scope.clone();
            $(let $arg = $arg.clone();)*
            Box::pin(async move { adapter.$call(&scope, $(&$arg),*).await })
        })
    }};
}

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

impl DocHistoryPort for AndroidCloudMobileHost {
    fn list_doc_histories<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        before: Option<&'a str>,
        take: u32,
    ) -> RemoteFuture<'a, DocHistoryPage> {
        let (scope, workspace_id, doc_id, before) = (
            scope.clone(),
            workspace_id.to_owned(),
            doc_id.to_owned(),
            before.map(str::to_owned),
        );
        self.run_scoped(scope.clone(), move |adapter| {
            let (scope, workspace_id, doc_id, before) = (
                scope.clone(),
                workspace_id.clone(),
                doc_id.clone(),
                before.clone(),
            );
            Box::pin(async move {
                adapter
                    .list_doc_histories(&scope, &workspace_id, &doc_id, before.as_deref(), take)
                    .await
            })
        })
    }

    fn fetch_history_snapshot<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, DocHistorySnapshot> {
        let (scope, workspace_id, doc_id, entry) = (
            scope.clone(),
            workspace_id.to_owned(),
            doc_id.to_owned(),
            entry.clone(),
        );
        self.run_scoped(scope.clone(), move |adapter| {
            let (scope, workspace_id, doc_id, entry) = (
                scope.clone(),
                workspace_id.clone(),
                doc_id.clone(),
                entry.clone(),
            );
            Box::pin(async move {
                adapter
                    .fetch_history_snapshot(&scope, &workspace_id, &doc_id, &entry)
                    .await
            })
        })
    }

    fn archive_before_recover<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        doc_id: &'a str,
        entry: &'a DocHistoryEntry,
    ) -> RemoteFuture<'a, ()> {
        let (scope, workspace_id, doc_id, entry) = (
            scope.clone(),
            workspace_id.to_owned(),
            doc_id.to_owned(),
            entry.clone(),
        );
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move {
                adapter
                    .archive_before_recover(&scope, &workspace_id, &doc_id, &entry)
                    .await
            })
        })
    }
}

impl CommentsPort for AndroidCloudMobileHost {
    fn list_comments<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Comment>> {
        scoped!(self.run_scoped(scope) list_comments(target, query))
    }

    fn list_comment_changes<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, CommentChangePage> {
        scoped!(self.run_scoped(scope) list_comment_changes(target, query))
    }

    fn create_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a CreateCommentInput,
    ) -> RemoteFuture<'a, Comment> {
        scoped!(self.run_scoped(scope) create_comment(input))
    }

    fn update_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        scoped!(self.run_scoped(scope) update_comment(id, content))
    }

    fn delete_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        scoped!(self.run_scoped(scope) delete_comment(id))
    }

    fn resolve_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        resolved: bool,
    ) -> RemoteFuture<'a, bool> {
        let (scope, id) = (scope.clone(), id.to_owned());
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move { adapter.resolve_comment(&scope, &id, resolved).await })
        })
    }

    fn create_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a CreateReplyInput,
    ) -> RemoteFuture<'a, Reply> {
        scoped!(self.run_scoped(scope) create_reply(input))
    }

    fn update_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        scoped!(self.run_scoped(scope) update_reply(id, content))
    }

    fn delete_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        scoped!(self.run_scoped(scope) delete_reply(id))
    }
}

impl NotificationsPort for AndroidCloudMobileHost {
    fn list_notifications<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>> {
        scoped!(self.run_scoped(scope) list_notifications(query))
    }

    fn read_notification<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        scoped!(self.run_scoped(scope) read_notification(id))
    }

    fn read_all_notifications<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, bool> {
        scoped!(self.run_scoped(scope) read_all_notifications())
    }
}

impl BlobPort for AndroidCloudMobileHost {
    fn upload<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, BlobReceipt> {
        let (scope, workspace_id, key, mime) = (
            scope.clone(),
            workspace_id.to_owned(),
            key.to_owned(),
            mime.to_owned(),
        );
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move {
                adapter
                    .upload(&scope, &workspace_id, &key, &mime, bytes)
                    .await
            })
        })
    }

    fn download<'a>(
        &'a mut self,
        source: &'a AuthorizedBlobSource,
        key: &'a str,
    ) -> RemoteFuture<'a, Vec<u8>> {
        let (AuthorizedBlobSource::Current(address)
        | AuthorizedBlobSource::History { address, .. }) = source;
        let scope = address.scope.clone();
        let (source, key) = (source.clone(), key.to_owned());
        self.run_scoped(scope, move |adapter| {
            Box::pin(async move { adapter.download(&source, &key).await })
        })
    }

    fn delete<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        scoped!(self.run_scoped(scope) delete(workspace_id, key))
    }
}

impl MobileCloudHost for AndroidCloudMobileHost {
    fn account_sessions<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> affine_mobile::state::HostFuture<
        'a,
        Result<Vec<affine_client::remote::SessionInfo>, RemoteError>,
    > {
        let scope = scope.clone();
        self.run_scoped(scope.clone(), move |adapter| {
            let scope = scope.clone();
            Box::pin(
                async move { affine_client::remote::SessionPort::sessions(adapter, &scope).await },
            )
        })
    }

    fn probe_port(&mut self) -> Option<&mut dyn ServerProbePort> {
        Some(self)
    }

    fn catalog_port(&mut self) -> Option<&mut dyn CatalogPort> {
        Some(self)
    }

    fn members_port(&mut self) -> Option<&mut dyn WorkspaceMembersPort> {
        Some(self)
    }

    fn publication_port(&mut self) -> Option<&mut dyn DocPublicationPort> {
        Some(self)
    }

    fn history_port(&mut self) -> Option<&mut dyn DocHistoryPort> {
        Some(self)
    }

    fn comments_port(&mut self) -> Option<&mut dyn CommentsPort> {
        Some(self)
    }

    fn notifications_port(&mut self) -> Option<&mut dyn NotificationsPort> {
        Some(self)
    }
}

impl ByteStreamPort for AndroidCloudMobileHost {
    fn open_stream<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        request: StreamRequest,
    ) -> RemoteFuture<'a, ByteStream> {
        let scope = scope.clone();
        self.run_scoped(scope.clone(), move |adapter| {
            Box::pin(async move { adapter.open_stream(&scope, request).await })
        })
    }
}

/// Builds the default Android collaboration host wired to the active `CloudRuntime`.
pub fn active_mobile_cloud_host() -> Box<dyn MobileCloudHost> {
    Box::new(AndroidCloudMobileHost::active())
}

/// Builds a [`ByteStreamPort`] wired to the active `CloudRuntime`.
pub fn active_byte_stream_port() -> Box<dyn ByteStreamPort> {
    Box::new(AndroidCloudMobileHost::active())
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::Duration,
    };

    use affine_client::{
        auth::CredentialVault,
        remote::{PublicDocAddress, RemoteError},
    };
    use serde_json::{Value, json};

    use super::*;
    use crate::cloud::{
        collab_dispatch::{active_cloud_test_guard, current_epoch_ms},
        host_calls::{HostCallKind, HostCalls, HostReply},
        runtime::{CloudCommand, CloudConfig, CloudRuntime},
        vault::{
            AndroidCredentialVault,
            tests::{FakeKeystore, drive, record_without_access_expiry, scope, temp_files_dir},
        },
    };

    const NOW: i64 = 1_700_000_000_000;
    const INSTALLATION: &str = "6F1C2C1E-0B7E-4D36-9D6A-2A1F3E4B5C6D";

    fn json_reply(value: Value) -> HostReply {
        HostReply {
            status: 200,
            headers: Vec::new(),
            body: value.to_string().into_bytes(),
        }
    }

    fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn seed_runtime(name: &str) -> (std::path::PathBuf, FakeKeystore, AccountScope, CloudRuntime) {
        let dir = temp_files_dir(name);
        let keystore = FakeKeystore::default();
        let account = scope("https://app.affine.pro", "user-1");
        let seed_calls = Arc::new(HostCalls::default());
        let mut vault = AndroidCredentialVault::new(seed_calls.clone(), &dir);
        drive(
            &seed_calls,
            vault.compare_and_swap(None, record_without_access_expiry(&account, 1, 1)),
            |kind| keystore.answer(kind),
        )
        .expect("seed vault");
        let runtime = CloudRuntime::start(CloudConfig {
            installation_id: INSTALLATION.into(),
            device_name: Some("Pixel".into()),
            files_dir: dir.clone(),
        })
        .expect("start cloud runtime");
        (dir, keystore, account, runtime)
    }

    fn wait_for_event(events: &mpsc::Receiver<Value>, pred: impl Fn(&Value) -> bool) -> Value {
        loop {
            let ev = events
                .recv_timeout(Duration::from_secs(5))
                .expect("expected runtime event");
            if pred(&ev) {
                return ev;
            }
        }
    }

    #[test]
    fn cloud_runtime_wires_collab_ports_anonymous_public_reader_and_unscoped_probe() {
        let _guard = active_cloud_test_guard();
        let (dir, keystore, account, runtime) = seed_runtime("collab-ports");
        let host_calls = runtime.host().clone();
        let http_calls = Arc::new(AtomicUsize::new(0));
        let public_calls = Arc::new(AtomicUsize::new(0));
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let http_counter = http_calls.clone();
        let public_counter = public_calls.clone();
        let probe_counter = probe_calls.clone();
        let (ev_tx, ev_rx) = mpsc::channel();

        let responder = std::thread::spawn(move || {
            while let Some((id, kind)) = host_calls.next() {
                if let HostCallKind::Event(text) = &kind {
                    if let Ok(val) = serde_json::from_str::<Value>(text) {
                        let _ = ev_tx.send(val);
                    }
                    continue;
                }
                if let Some(reply) = keystore.answer(&kind) {
                    host_calls.complete(id, reply);
                    continue;
                }
                if let HostCallKind::Http {
                    method,
                    url,
                    headers,
                    body,
                } = kind
                {
                    http_counter.fetch_add(1, Ordering::Relaxed);
                    if url.contains("/public-docs/") {
                        public_counter.fetch_add(1, Ordering::Relaxed);
                        assert!(header_value(&headers, "authorization").is_none());
                        assert!(header_value(&headers, "cookie").is_none());
                        let reply = if method == "HEAD" {
                            HostReply {
                                status: 200,
                                headers: vec![
                                    ("publish-mode".into(), "page".into()),
                                    ("etag".into(), "\"v1\"".into()),
                                ],
                                body: Vec::new(),
                            }
                        } else if url.ends_with("/root-doc") {
                            HostReply {
                                status: 404,
                                headers: Vec::new(),
                                body: json!({ "name": "DOC_NOT_FOUND" }).to_string().into_bytes(),
                            }
                        } else {
                            HostReply {
                                status: 200,
                                headers: vec![("publish-mode".into(), "page".into())],
                                body: vec![1, 2, 3],
                            }
                        };
                        host_calls.complete(id, reply);
                        continue;
                    }

                    if url.ends_with("/api/auth/sign-out") {
                        host_calls.complete(id, json_reply(json!({ "ok": true })));
                        continue;
                    }
                    if url.contains("/histories/") {
                        assert_eq!(
                            header_value(&headers, "authorization"),
                            Some("Bearer access-1")
                        );
                        host_calls.complete(
                            id,
                            HostReply {
                                status: 200,
                                headers: Vec::new(),
                                body: vec![9, 8, 7],
                            },
                        );
                        continue;
                    }
                    let req: Value =
                        serde_json::from_slice(body.as_deref().unwrap_or_default()).expect("gql");
                    let op = req["operationName"].as_str().unwrap_or("");
                    if op == "serverConfig" {
                        probe_counter.fetch_add(1, Ordering::Relaxed);
                        assert!(
                            header_value(&headers, "authorization").is_none(),
                            "probe must send zero authorization header: {headers:?}"
                        );
                        assert!(
                            header_value(&headers, "cookie").is_none(),
                            "probe must send zero cookie header: {headers:?}"
                        );
                        host_calls.complete(
                            id,
                            json_reply(json!({
                                "data": { "serverConfig": {
                                    "name": "AFFiNE Cloud",
                                    "version": "0.27.5",
                                    "features": [],
                                    "type": "Cloud"
                                }}
                            })),
                        );
                        continue;
                    }
                    assert_eq!(
                        header_value(&headers, "authorization"),
                        Some("Bearer access-1"),
                        "scoped collab call must carry live AuthCoordinator bearer: {op}"
                    );
                    let reply = match op {
                        "getDocShareState" => json_reply(json!({
                            "data": { "workspace": { "doc": {
                                "id": "doc-1", "mode": "Page", "public": false,
                                "permissions": { "Doc_Publish": true, "Doc_Unpublish": true }
                            }}}
                        })),
                        "publishPage" => json_reply(json!({
                            "data": { "publishDoc": {
                                "id": "doc-1", "mode": "Edgeless", "public": true,
                                "permissions": { "Doc_Publish": true, "Doc_Unpublish": true }
                            }}
                        })),
                        "revokePublicPage" => json_reply(json!({
                            "data": { "revokePublicDoc": {
                                "id": "doc-1", "mode": "Edgeless", "public": false,
                                "permissions": { "Doc_Publish": true, "Doc_Unpublish": true }
                            }}
                        })),
                        "listHistory" => json_reply(json!({
                            "data": { "workspace": { "histories": [{
                                "id": "h1",
                                "timestamp": "2026-12-06T00:00:00.000Z",
                                "editor": { "name": "Lin", "avatarUrl": null }
                            }]}}
                        })),
                        "recoverDoc" => json_reply(json!({
                            "data": { "recoverDoc": "2026-12-06T00:00:00.000Z" }
                        })),
                        "workspaceCapabilities" => json_reply(json!({
                            "data": {
                                "serverConfig": { "type": "Selfhosted" },
                                "workspace": {
                                    "role": "Owner",
                                    "memberCount": 2,
                                    "permissions": {
                                        "Workspace_Users_Read": true,
                                        "Workspace_Users_Manage": true,
                                        "Workspace_Administrators_Manage": true,
                                        "Workspace_TransferOwner": true
                                    },
                                    "quota": { "memberLimit": 10 }
                                }
                            }
                        })),
                        "workspaceMembers" => json_reply(json!({
                            "data": { "workspace": {
                                "memberCount": 1,
                                "members": [{
                                    "id": "user-1",
                                    "name": "Lin",
                                    "email": "lin@example.com",
                                    "avatarUrl": null,
                                    "role": "Owner",
                                    "status": "Accepted",
                                    "createdAt": "2026-12-06T00:00:00.000Z",
                                    "hasPassword": true
                                }]
                            }}
                        })),
                        "getInviteInfo" => json_reply(json!({
                            "data": { "getInviteInfo": {
                                "workspace": { "id": "ws-2", "name": "Team" },
                                "user": { "name": "Lin" },
                                "invitee": { "email": "guest@example.com" },
                                "status": "Accepted"
                            }}
                        })),
                        "acceptInviteByInviteId" => json_reply(json!({
                            "data": { "acceptInviteById": true }
                        })),
                        "leaveWorkspace" => json_reply(json!({
                            "data": { "leaveWorkspace": true }
                        })),
                        other => panic!("unexpected graphql op: {other}"),
                    };
                    host_calls.complete(id, reply);
                }
            }
        });

        assert!(runtime.send(CloudCommand::Restore, NOW));
        wait_for_event(&ev_rx, |ev| {
            ev["type"] == "account" && ev["access"] == "active"
        });
        let mut host = runtime.mobile_cloud_host();
        let mut reader = runtime.public_doc_reader();

        futures::executor::block_on(async {
            // Unscoped probe while signed in must carry zero authorization/cookie headers.
            let probe = host
                .probe_port()
                .expect("probe port")
                .probe(&account.origin)
                .await
                .expect("probe");
            assert_eq!(probe.version, "0.27.5");
            assert_eq!(probe_calls.load(Ordering::Relaxed), 1);

            // Publication port
            let pub_port = host.publication_port().expect("publication port");
            let initial = pub_port
                .get_doc_share_state(&account, "ws-1", "doc-1")
                .await
                .expect("share state");
            assert!(!initial.public && initial.can_publish);
            let published = pub_port
                .publish_doc(&account, "ws-1", "doc-1", PublicDocViewMode::Edgeless)
                .await
                .expect("publish");
            assert!(published.public && published.mode == PublicDocViewMode::Edgeless);
            let revoked = pub_port
                .revoke_public_doc(&account, "ws-1", "doc-1")
                .await
                .expect("revoke");
            assert!(!revoked.public);

            // History port
            let hist_port = host.history_port().expect("history port");
            let page = hist_port
                .list_doc_histories(&account, "ws-1", "doc-1", None, 10)
                .await
                .expect("histories");
            assert_eq!(page.entries.len(), 1);
            let entry = &page.entries[0];
            let snap = hist_port
                .fetch_history_snapshot(&account, "ws-1", "doc-1", entry)
                .await
                .expect("snapshot");
            assert_eq!(snap.update_v1, vec![9, 8, 7]);
            hist_port
                .archive_before_recover(&account, "ws-1", "doc-1", entry)
                .await
                .expect("archive");

            // Members, invite confirm, and leave workspace
            let members = host.members_port().expect("members port");
            let caps = members
                .workspace_capabilities(&account, "ws-1")
                .await
                .expect("caps");
            assert!(caps.is_owner && caps.users_manage);
            let list = members
                .list_members(
                    &account,
                    "ws-1",
                    MemberQuery {
                        skip: 0,
                        take: 20,
                        query: None,
                    },
                )
                .await
                .expect("members");
            assert_eq!(list.members.len(), 1);
            let token = InviteToken::new("invite-1");
            let preview = members
                .preview_invite(&account, &token)
                .await
                .expect("preview");
            assert_eq!(preview.workspace_id, "ws-2");
            let accepted = members
                .accept_invite_outcome(&account, &token, Some("ws-2"))
                .await
                .expect("accept");
            assert_eq!(
                accepted,
                AcceptInviteOutcome::Accepted {
                    workspace_id: "ws-2".into()
                }
            );
            let confirmed = members
                .confirm_invite_acceptance(&account, &token, "ws-2")
                .await
                .expect("confirm");
            assert_eq!(
                confirmed,
                AcceptInviteOutcome::Accepted {
                    workspace_id: "ws-2".into()
                }
            );
            members
                .leave_workspace(&account, "ws-2")
                .await
                .expect("leave");

            // Anonymous PublicDocReader while signed in must still send zero credentials.
            let address = PublicDocAddress {
                origin: account.origin.clone(),
                workspace_id: "ws-pub".into(),
                doc_id: "doc-pub".into(),
            };
            let head = reader.head_public_doc(&address).await.expect("public head");
            assert_eq!(head.mode, PublicDocViewMode::Page);
            let bundle = reader.fetch_public_doc(&address).await.expect("public doc");
            assert_eq!(bundle.doc_update_v1, vec![1, 2, 3]);
            assert_eq!(public_calls.load(Ordering::Relaxed), 3);

            // Sign-out immediately invalidates collab credentials in AuthCoordinator.
            assert!(runtime.send(
                CloudCommand::SignOut {
                    scope: account.clone(),
                    pending_unsynced: 0,
                    choice: None,
                },
                NOW + 1,
            ));
            wait_for_event(&ev_rx, |ev| {
                ev["type"] == "signOut" && ev["state"] == "signedOut"
            });
            let before_check = http_calls.load(Ordering::Relaxed);
            let err = host
                .publication_port()
                .expect("publication port")
                .get_doc_share_state(&account, "ws-1", "doc-1")
                .await
                .expect_err("signed-out account must fail");
            assert_eq!(err, RemoteError::SessionExpired);
            assert_eq!(http_calls.load(Ordering::Relaxed), before_check);
        });

        runtime.close();
        responder.join().expect("responder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn close_does_not_deadlock_while_unpolled_collab_future_is_alive() {
        let _guard = active_cloud_test_guard();
        let (dir, keystore, account, runtime) = seed_runtime("collab-close-deadlock");
        let runtime = Arc::new(runtime);
        let host_calls = runtime.host().clone();
        let (ev_tx, ev_rx) = mpsc::channel();
        let (http_tx, http_rx) = mpsc::channel();

        let responder = std::thread::spawn(move || {
            while let Some((id, kind)) = host_calls.next() {
                if let HostCallKind::Event(text) = &kind {
                    if let Ok(val) = serde_json::from_str::<Value>(text) {
                        let _ = ev_tx.send(val);
                    }
                    continue;
                }
                if let Some(reply) = keystore.answer(&kind) {
                    host_calls.complete(id, reply);
                    continue;
                }
                if matches!(kind, HostCallKind::Http { .. }) {
                    // Leave the HTTP call unanswered to keep the collab future pending.
                    let _ = http_tx.send(id);
                }
            }
        });

        assert!(runtime.send(CloudCommand::Restore, NOW));
        wait_for_event(&ev_rx, |ev| {
            ev["type"] == "account" && ev["access"] == "active"
        });

        let mut host = runtime.mobile_cloud_host();
        let mut fut = host
            .publication_port()
            .expect("publication port")
            .get_doc_share_state(&account, "ws-1", "doc-1");
        let waker = futures::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        // Poll until the token lookup completes and the HTTP request is queued.
        let deadline_ms = current_epoch_ms() + 2_000;
        while http_rx.try_recv().is_err() {
            assert!(
                futures::Future::poll(fut.as_mut(), &mut cx).is_pending(),
                "unanswered HTTP must stay pending"
            );
            assert!(
                current_epoch_ms() < deadline_ms,
                "HTTP call was never queued"
            );
            std::thread::yield_now();
        }

        // Keep `fut` alive and unpolled while closing `CloudRuntime`.
        let close_rt = runtime.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let closer = std::thread::spawn(move || {
            close_rt.close();
            let _ = done_tx.send(());
        });
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("CloudRuntime::close deadlocked with live unpolled collab future");
        closer.join().expect("closer");
        drop(fut);
        responder.join().expect("responder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slow_collab_and_probe_http_do_not_block_worker_tick_or_sign_out() {
        let _guard = active_cloud_test_guard();
        let (dir, keystore, account, runtime) = seed_runtime("collab-no-hol-blocking");
        let host_calls = runtime.host().clone();
        let (ev_tx, ev_rx) = mpsc::channel();
        let (slow_tx, slow_rx) = mpsc::channel();

        let responder = std::thread::spawn(move || {
            while let Some((id, kind)) = host_calls.next() {
                if let HostCallKind::Event(text) = &kind {
                    if let Ok(val) = serde_json::from_str::<Value>(text) {
                        let _ = ev_tx.send(val);
                    }
                    continue;
                }
                if let Some(reply) = keystore.answer(&kind) {
                    host_calls.complete(id, reply);
                    continue;
                }
                if let HostCallKind::Http { url, .. } = kind {
                    if url.ends_with("/api/auth/sign-out") {
                        host_calls.complete(id, json_reply(json!({ "ok": true })));
                    } else {
                        // Hang slow history and probe HTTP requests.
                        let _ = slow_tx.send(url);
                    }
                }
            }
        });

        assert!(runtime.send(CloudCommand::Restore, NOW));
        wait_for_event(&ev_rx, |ev| {
            ev["type"] == "account" && ev["access"] == "active"
        });

        let mut hist_host = runtime.mobile_cloud_host();
        let mut probe_host = runtime.mobile_cloud_host();
        let entry = DocHistoryEntry {
            timestamp_ms: 1_764_979_200_000,
            opaque_version_token: "2025-12-06T00:00:00.000Z".into(),
            editor_name: None,
            editor_avatar_url: None,
        };
        let mut hist_fut = hist_host
            .history_port()
            .expect("history port")
            .fetch_history_snapshot(&account, "ws-1", "doc-1", &entry);
        let mut probe_fut = probe_host
            .probe_port()
            .expect("probe port")
            .probe(&account.origin);
        let waker = futures::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        let mut queued = 0;
        let deadline_ms = current_epoch_ms() + 2_000;
        while queued < 2 {
            let _ = futures::Future::poll(hist_fut.as_mut(), &mut cx);
            let _ = futures::Future::poll(probe_fut.as_mut(), &mut cx);
            while slow_rx.try_recv().is_ok() {
                queued += 1;
            }
            assert!(
                current_epoch_ms() < deadline_ms,
                "slow HTTP calls not queued"
            );
            std::thread::yield_now();
        }

        // While both slow HTTP calls remain hanging, worker still processes Tick and SignOut.
        assert!(runtime.send(CloudCommand::Tick, NOW + 1_000));
        assert!(runtime.send(
            CloudCommand::SignOut {
                scope: account.clone(),
                pending_unsynced: 0,
                choice: None,
            },
            NOW + 2_000,
        ));
        wait_for_event(&ev_rx, |ev| {
            ev["type"] == "signOut" && ev["state"] == "signedOut"
        });

        drop((hist_fut, probe_fut));
        runtime.close();
        responder.join().expect("responder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_401_reads_share_refresh_and_unsafe_write_sends_once() {
        let _guard = active_cloud_test_guard();
        let (dir, keystore, account, runtime) = seed_runtime("collab-401-refresh");
        let host_calls = runtime.host().clone();
        let (ev_tx, ev_rx) = mpsc::channel();
        let write_attempts = Arc::new(AtomicUsize::new(0));
        let write_counter = write_attempts.clone();
        let fail_refresh = Arc::new(Mutex::new(false));
        let fail_refresh_flag = fail_refresh.clone();
        let refreshes = Arc::new(AtomicUsize::new(0));
        let refresh_count = refreshes.clone();

        let responder = std::thread::spawn(move || {
            struct CloseOnDrop(Arc<HostCalls>);
            impl Drop for CloseOnDrop {
                fn drop(&mut self) {
                    self.0.close();
                }
            }
            let _close = CloseOnDrop(host_calls.clone());
            let mut first_old_read = None;
            while let Some((id, kind)) = host_calls.next() {
                if let HostCallKind::Event(text) = &kind {
                    if let Ok(val) = serde_json::from_str::<Value>(text) {
                        let _ = ev_tx.send(val);
                    }
                    continue;
                }
                if let Some(reply) = keystore.answer(&kind) {
                    host_calls.complete(id, reply);
                    continue;
                }
                if let HostCallKind::Http {
                    url, headers, body, ..
                } = kind
                {
                    if url.ends_with("/api/auth/session/refresh") {
                        refresh_count.fetch_add(1, Ordering::Relaxed);
                        let should_fail = *fail_refresh_flag.lock().expect("flag");
                        let reply = if should_fail {
                            HostReply {
                                status: 401,
                                headers: Vec::new(),
                                body: br#"{"code":"REFRESH_TOKEN_REUSED"}"#.to_vec(),
                            }
                        } else {
                            json_reply(json!({
                                "tokenType": "Bearer",
                                "accessToken": "access-2",
                                "refreshToken": "refresh-2",
                                "expiresIn": 300,
                                "session": {
                                    "id": "550e8400-e29b-41d4-a716-446655440000",
                                    "absoluteExpiresAt": "2027-01-01T00:00:00Z"
                                }
                            }))
                        };
                        host_calls.complete(id, reply);
                        continue;
                    }
                    if url.ends_with("/api/auth/session") {
                        host_calls.complete(id, json_reply(json!({ "user": { "id": "user-1" } })));
                        continue;
                    }
                    let req: Value =
                        serde_json::from_slice(body.as_deref().unwrap_or_default()).expect("gql");
                    let op = req["operationName"].as_str().unwrap_or("");
                    let auth = header_value(&headers, "authorization");
                    let reply = match op {
                        "getDocShareState" => {
                            if auth == Some("Bearer access-2")
                                && !*fail_refresh_flag.lock().expect("flag")
                            {
                                json_reply(json!({
                                    "data": { "workspace": { "doc": {
                                        "id": "doc-1", "mode": "Page", "public": true,
                                        "permissions": { "Doc_Publish": true, "Doc_Unpublish": true }
                                    }}}
                                }))
                            } else {
                                HostReply {
                                    status: 401,
                                    headers: Vec::new(),
                                    body: json!({ "name": "ACCESS_TOKEN_EXPIRED" })
                                        .to_string()
                                        .into_bytes(),
                                }
                            }
                        }
                        "leaveWorkspace" => {
                            write_counter.fetch_add(1, Ordering::Relaxed);
                            HostReply {
                                status: 401,
                                headers: Vec::new(),
                                body: json!({ "name": "ACCESS_TOKEN_EXPIRED" })
                                    .to_string()
                                    .into_bytes(),
                            }
                        }
                        other => panic!("unexpected op: {other}"),
                    };
                    if op == "getDocShareState" && auth == Some("Bearer access-1") {
                        if let Some(first) = first_old_read.take() {
                            host_calls.complete(first, reply.clone());
                        } else {
                            first_old_read = Some(id);
                            continue;
                        }
                    }
                    host_calls.complete(id, reply);
                }
            }
        });

        assert!(runtime.send(CloudCommand::Restore, NOW));
        wait_for_event(&ev_rx, |ev| {
            ev["type"] == "account" && ev["access"] == "active"
        });
        let mut host = runtime.mobile_cloud_host();
        let mut other = runtime.mobile_cloud_host();

        futures::executor::block_on(async {
            let (first, second) = futures::future::join(
                host.publication_port()
                    .unwrap()
                    .get_doc_share_state(&account, "ws-1", "doc-1"),
                other
                    .publication_port()
                    .unwrap()
                    .get_doc_share_state(&account, "ws-1", "doc-1"),
            )
            .await;
            assert!(first.unwrap().public);
            assert!(second.unwrap().public);
            assert_eq!(refreshes.load(Ordering::Relaxed), 1);

            // 2) Write 401 -> notifies coordinator, sends ZERO duplicate write retries.
            let err = host
                .members_port()
                .expect("members port")
                .leave_workspace(&account, "ws-1")
                .await
                .expect_err("write must not auto-retry on 401");
            assert_eq!(err, RemoteError::TransientNetwork);
            assert_eq!(write_attempts.load(Ordering::Relaxed), 1);

            // 3) Read 401 when refresh itself fails -> coordinator emits reauth_required.
            *fail_refresh.lock().expect("flag") = true;
            let err = host
                .publication_port()
                .expect("publication port")
                .get_doc_share_state(&account, "ws-1", "doc-1")
                .await
                .expect_err("failed refresh must return SessionExpired");
            assert_eq!(err, RemoteError::SessionExpired);
        });

        wait_for_event(&ev_rx, |ev| {
            ev["type"] == "account" && ev["access"] == "reauth_required"
        });

        runtime.close();
        responder.join().expect("responder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_date_retry_after_uses_live_epoch_clock() {
        let _guard = active_cloud_test_guard();
        let (dir, keystore, account, runtime) = seed_runtime("collab-retry-after");
        let host_calls = runtime.host().clone();
        let (ev_tx, ev_rx) = mpsc::channel();

        let responder = std::thread::spawn(move || {
            while let Some((id, kind)) = host_calls.next() {
                if let HostCallKind::Event(text) = &kind {
                    if let Ok(val) = serde_json::from_str::<Value>(text) {
                        let _ = ev_tx.send(val);
                    }
                    continue;
                }
                if let Some(reply) = keystore.answer(&kind) {
                    host_calls.complete(id, reply);
                    continue;
                }
                if matches!(kind, HostCallKind::Http { .. }) {
                    let retry_at =
                        chrono::DateTime::from_timestamp_millis(current_epoch_ms() + 3_000)
                            .expect("timestamp")
                            .to_rfc2822();
                    host_calls.complete(
                        id,
                        HostReply {
                            status: 429,
                            headers: vec![("retry-after".into(), retry_at)],
                            body: Vec::new(),
                        },
                    );
                }
            }
        });

        // Last CloudCommand timestamp is 60 seconds stale.
        assert!(runtime.send(CloudCommand::Restore, current_epoch_ms() - 60_000));
        wait_for_event(&ev_rx, |ev| {
            ev["type"] == "account" && ev["access"] == "active"
        });

        let mut host = runtime.mobile_cloud_host();
        let mut reader = runtime.public_doc_reader();
        futures::executor::block_on(async {
            let err = host
                .publication_port()
                .expect("publication port")
                .get_doc_share_state(&account, "ws-1", "doc-1")
                .await
                .expect_err("429");
            match err {
                RemoteError::RateLimited {
                    retry_after_ms: Some(ms),
                } => assert!(
                    (1_000..=5_000).contains(&ms),
                    "expected ~3000ms retry-after, got {ms}ms"
                ),
                other => panic!("expected RateLimited, got {other:?}"),
            }

            let address = PublicDocAddress {
                origin: account.origin.clone(),
                workspace_id: "ws-pub".into(),
                doc_id: "doc-pub".into(),
            };
            let err = reader
                .head_public_doc(&address)
                .await
                .expect_err("public 429");
            match err {
                RemoteError::RateLimited {
                    retry_after_ms: Some(ms),
                } => assert!(
                    (1_000..=5_000).contains(&ms),
                    "expected ~3000ms public retry-after, got {ms}ms"
                ),
                other => panic!("expected public RateLimited, got {other:?}"),
            }
        });

        runtime.close();
        responder.join().expect("responder");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
