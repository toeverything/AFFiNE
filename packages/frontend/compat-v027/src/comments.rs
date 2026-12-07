use affine_client::remote::{
    Comment, CommentAuthor, CommentChange, CommentChangePage, CommentDocMode, CommentEntry,
    CommentTarget, CommentsPort, CreateCommentInput, CreateReplyInput, MAX_PAGE_SIZE, Page,
    PageQuery, RemoteError, RemoteFuture, RemoteResult, Reply,
};
use affine_store::AccountScope;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    api_client::{WirePageInfo, decode_payload, pagination},
    http::{CompatV027Adapter, RawHttpTransport, protocol},
    members::parse_time_ms,
};

const LIST_COMMENTS: &str = include_str!("../../../common/graphql/src/graphql/comment-list.gql");
const LIST_CHANGES: &str =
    include_str!("../../../common/graphql/src/graphql/comment-change-list.gql");
const CREATE_COMMENT: &str = include_str!("../../../common/graphql/src/graphql/comment-create.gql");
const UPDATE_COMMENT: &str = include_str!("../../../common/graphql/src/graphql/comment-update.gql");
const DELETE_COMMENT: &str = include_str!("../../../common/graphql/src/graphql/comment-delete.gql");
const RESOLVE_COMMENT: &str =
    include_str!("../../../common/graphql/src/graphql/comment-resolve.gql");
const CREATE_REPLY: &str =
    include_str!("../../../common/graphql/src/graphql/comment-reply-create.gql");
const UPDATE_REPLY: &str =
    include_str!("../../../common/graphql/src/graphql/comment-reply-update.gql");
const DELETE_REPLY: &str =
    include_str!("../../../common/graphql/src/graphql/comment-reply-delete.gql");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAuthor {
    id: String,
    name: String,
    avatar_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireEntry {
    id: String,
    content: Value,
    created_at: String,
    updated_at: String,
    user: Option<WireAuthor>,
}

impl WireEntry {
    fn into_entry(self) -> RemoteResult<CommentEntry> {
        Ok(CommentEntry {
            id: self.id,
            author: self.user.map(|author| CommentAuthor {
                id: author.id,
                name: author.name,
                avatar_url: author.avatar_url,
            }),
            content: self.content,
            created_at_ms: parse_time_ms(&self.created_at)?,
            updated_at_ms: parse_time_ms(&self.updated_at)?,
        })
    }
}

#[derive(Deserialize)]
struct WireThread {
    #[serde(flatten)]
    comment: WireComment,
    replies: Vec<WireReply>,
}

#[derive(Deserialize)]
struct WireComment {
    #[serde(flatten)]
    entry: WireEntry,
    resolved: bool,
}

impl WireThread {
    fn into_thread(self) -> RemoteResult<Comment> {
        Ok(Comment {
            entry: self.comment.entry.into_entry()?,
            resolved: self.comment.resolved,
            replies: self
                .replies
                .into_iter()
                .map(WireReply::into_reply)
                .collect::<RemoteResult<_>>()?,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireReply {
    #[serde(flatten)]
    entry: WireEntry,
    comment_id: String,
}

impl WireReply {
    fn into_reply(self) -> RemoteResult<Reply> {
        Ok(Reply {
            entry: self.entry.into_entry()?,
            comment_id: self.comment_id,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum WireAction {
    Delete,
    Update,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireChange {
    id: String,
    comment_id: Option<String>,
    action: WireAction,
    item: Value,
}

impl WireChange {
    fn into_change(mut self) -> RemoteResult<CommentChange> {
        match (self.action, self.comment_id) {
            (WireAction::Delete, None) => Ok(CommentChange::DeleteComment { id: self.id }),
            (WireAction::Delete, Some(comment_id)) => Ok(CommentChange::DeleteReply {
                id: self.id,
                comment_id,
            }),
            (WireAction::Update, None) => {
                let comment: WireComment = decode_payload(Some(&mut self.item))?;
                if comment.entry.id != self.id {
                    return Err(protocol("Invalid comment change ID"));
                }
                Ok(CommentChange::UpdateComment {
                    entry: comment.entry.into_entry()?,
                    resolved: comment.resolved,
                })
            }
            (WireAction::Update, Some(comment_id)) => {
                let reply: WireReply = decode_payload(Some(&mut self.item))?;
                if reply.entry.id != self.id || reply.comment_id != comment_id {
                    return Err(protocol("Invalid reply change ID"));
                }
                Ok(CommentChange::UpdateReply(reply.into_reply()?))
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCommentPage {
    edges: Vec<WireCommentEdge>,
    page_info: WirePageInfo,
    total_count: u32,
}

#[derive(Deserialize)]
struct WireCommentEdge {
    node: WireThread,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireChangePage {
    edges: Vec<WireChangeEdge>,
    page_info: WirePageInfo,
    total_count: u32,
}

#[derive(Deserialize)]
struct WireChangeEdge {
    node: WireChange,
}

fn doc_variables(target: &CommentTarget, query: &PageQuery, first: u32) -> Value {
    json!({
        "workspaceId": target.workspace_id,
        "docId": target.doc_id,
        "pagination": pagination(query, first),
    })
}

fn doc_mode(mode: CommentDocMode) -> &'static str {
    match mode {
        CommentDocMode::Page => "page",
        CommentDocMode::Edgeless => "edgeless",
    }
}

impl<T: RawHttpTransport> CommentsPort for CompatV027Adapter<T> {
    fn list_comments<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Comment>> {
        Box::pin(async move {
            let mut data = self
                .scoped_graphql(
                    scope,
                    "listComments",
                    LIST_COMMENTS,
                    doc_variables(target, query, query.size()),
                )
                .await?;
            let ws = data.get_mut("workspace").filter(|ws| !ws.is_null());
            let ws = ws.ok_or(RemoteError::PermissionRevoked)?;
            let payload = ws.get_mut("comments");
            if payload
                .as_deref()
                .and_then(|page| page.get("edges"))
                .and_then(Value::as_array)
                .is_some_and(|edges| edges.len() > MAX_PAGE_SIZE as usize)
            {
                return Err(protocol("The response exceeds the page size limit"));
            }
            let page: WireCommentPage = decode_payload(payload)?;
            let items = page
                .edges
                .into_iter()
                .map(|edge| edge.node.into_thread())
                .collect::<RemoteResult<_>>()?;
            page.page_info.into_page(items, page.total_count)
        })
    }

    fn list_comment_changes<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, CommentChangePage> {
        Box::pin(async move {
            // The server applies the limit to comments and replies separately.
            let first = query.size().min(MAX_PAGE_SIZE / 2);
            let mut data = self
                .scoped_graphql(
                    scope,
                    "listCommentChanges",
                    LIST_CHANGES,
                    doc_variables(target, query, first),
                )
                .await?;
            let ws = data.get_mut("workspace").filter(|ws| !ws.is_null());
            let ws = ws.ok_or(RemoteError::PermissionRevoked)?;
            let payload = ws.get_mut("commentChanges");
            if payload
                .as_deref()
                .and_then(|page| page.get("edges"))
                .and_then(Value::as_array)
                .is_some_and(|edges| edges.len() > MAX_PAGE_SIZE as usize)
            {
                return Err(protocol("The response exceeds the page size limit"));
            }
            let page: WireChangePage = decode_payload(payload)?;
            let replies = page
                .edges
                .iter()
                .filter(|edge| edge.node.comment_id.is_some())
                .count();
            let comments = page.edges.len() - replies;
            let items = page
                .edges
                .into_iter()
                .map(|edge| edge.node.into_change())
                .collect::<RemoteResult<_>>()?;
            let page = page.page_info.into_page(items, page.total_count)?;
            // A full group can hide changes with the same time as its last entry.
            if comments >= first as usize || replies >= first as usize {
                let resume_after = page
                    .end_cursor
                    .filter(|cursor| query.after() != Some(cursor.as_str()))
                    .ok_or_else(|| protocol("Missing comment change continuation"))?;
                Ok(CommentChangePage::SnapshotRequired { resume_after })
            } else {
                Ok(CommentChangePage::Changes(page))
            }
        })
    }

    fn create_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a CreateCommentInput,
    ) -> RemoteFuture<'a, Comment> {
        Box::pin(async move {
            let mut wire_input = json!({
                "workspaceId": input.workspace_id,
                "docId": input.doc_id,
                "docTitle": input.doc_title,
                "docMode": doc_mode(input.doc_mode),
                "content": input.content,
            });
            if let Some(mentions) = &input.mentions {
                wire_input["mentions"] = json!(mentions);
            }
            let mut data = self
                .scoped_graphql(
                    scope,
                    "createComment",
                    CREATE_COMMENT,
                    json!({ "input": wire_input }),
                )
                .await?;
            let comment: WireThread = decode_payload(data.get_mut("createComment"))?;
            comment.into_thread()
        })
    }

    fn update_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(self.scoped_graphql_bool(
            scope,
            "updateComment",
            UPDATE_COMMENT,
            json!({ "input": { "id": id, "content": content } }),
        ))
    }

    fn delete_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(self.scoped_graphql_bool(
            scope,
            "deleteComment",
            DELETE_COMMENT,
            json!({ "id": id }),
        ))
    }

    fn resolve_comment<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        resolved: bool,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(self.scoped_graphql_bool(
            scope,
            "resolveComment",
            RESOLVE_COMMENT,
            json!({ "input": { "id": id, "resolved": resolved } }),
        ))
    }

    fn create_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        input: &'a CreateReplyInput,
    ) -> RemoteFuture<'a, Reply> {
        Box::pin(async move {
            let mut wire_input = json!({
                "commentId": input.comment_id,
                "docTitle": input.doc_title,
                "docMode": doc_mode(input.doc_mode),
                "content": input.content,
            });
            if let Some(mentions) = &input.mentions {
                wire_input["mentions"] = json!(mentions);
            }
            let mut data = self
                .scoped_graphql(
                    scope,
                    "createReply",
                    CREATE_REPLY,
                    json!({ "input": wire_input }),
                )
                .await?;
            let reply: WireReply = decode_payload(data.get_mut("createReply"))?;
            reply.into_reply()
        })
    }

    fn update_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
        content: &'a Value,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(self.scoped_graphql_bool(
            scope,
            "updateReply",
            UPDATE_REPLY,
            json!({ "input": { "id": id, "content": content } }),
        ))
    }

    fn delete_reply<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(self.scoped_graphql_bool(scope, "deleteReply", DELETE_REPLY, json!({ "id": id })))
    }
}
