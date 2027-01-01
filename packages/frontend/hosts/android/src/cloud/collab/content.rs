//! History, comments, notifications, and blob ports for [`AndroidCloudMobileHost`].

use affine_client::remote::{
    AuthorizedBlobSource, BlobPort, BlobReceipt, Comment, CommentChangePage, CommentTarget,
    CommentsPort, CreateCommentInput, CreateReplyInput, DocCommentPermissions, DocHistoryEntry,
    DocHistoryPage, DocHistoryPort, DocHistorySnapshot, Notification, NotificationsPort, Page,
    PageQuery, RemoteFuture, Reply,
};
use affine_store::AccountScope;
use serde_json::Value;

use super::AndroidCloudMobileHost;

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
    fn comment_permissions<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
    ) -> RemoteFuture<'a, Option<DocCommentPermissions>> {
        scoped!(self.run_scoped(scope) comment_permissions(target))
    }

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
