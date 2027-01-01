use affine_client::remote::{
    Comment, CommentAuthor, CommentChange, CommentChangePage, CommentDocMode, CommentEntry,
    CommentTarget, CommentsPort, CreateCommentInput, CreateReplyInput, DocCommentPermissions,
    MAX_PAGE_SIZE, Page, PageQuery, RemoteError, RemoteFuture, RemoteResult, Reply,
};
use affine_store::AccountScope;
use serde_json::{Map, Value, json};

use crate::{
    api_client::{WirePageInfo, pagination},
    http::{CompatV027Adapter, RawHttpTransport, protocol},
    json_decode::{
        as_object, opt_object, opt_string, req_array, req_bool, req_field, req_str, req_string,
        req_u32,
    },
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
const DOC_COMMENT_PERMISSIONS: &str = "query getDocRolePermissions($workspaceId: String!, $docId: String!) { workspace(id: $workspaceId) { doc(docId: $docId) { permissions { Doc_Update Doc_Comments_Read Doc_Comments_Create Doc_Comments_Moderate } } } }";

fn opt_bool(obj: &Map<String, Value>, key: &str) -> RemoteResult<bool> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(protocol("Invalid comment permission flag")),
    }
}

fn decode_comment_permissions(data: &Value) -> RemoteResult<DocCommentPermissions> {
    let ws = data
        .get("workspace")
        .filter(|ws| !ws.is_null())
        .ok_or(RemoteError::PermissionRevoked)?;
    let Some(doc) = ws.get("doc").filter(|doc| !doc.is_null()) else {
        return Ok(DocCommentPermissions::NONE);
    };
    let doc_obj = as_object(doc)?;
    let Some(perms) = doc_obj.get("permissions").filter(|perms| !perms.is_null()) else {
        return Ok(DocCommentPermissions::NONE);
    };
    let perms_obj = as_object(perms)?;
    Ok(DocCommentPermissions {
        can_read: opt_bool(perms_obj, "Doc_Comments_Read")?,
        can_create: opt_bool(perms_obj, "Doc_Comments_Create")?,
        can_moderate: opt_bool(perms_obj, "Doc_Comments_Moderate")?,
        can_update_doc: opt_bool(perms_obj, "Doc_Update")?,
    })
}

fn decode_entry(obj: &Map<String, Value>) -> RemoteResult<CommentEntry> {
    let author = match opt_object(obj, "user")? {
        Some(user) => Some(CommentAuthor {
            id: req_string(user, "id")?,
            name: req_string(user, "name")?,
            avatar_url: opt_string(user, "avatarUrl")?,
        }),
        None => None,
    };
    Ok(CommentEntry {
        id: req_string(obj, "id")?,
        author,
        content: req_field(obj, "content")?.clone(),
        created_at_ms: parse_time_ms(req_str(obj, "createdAt")?)?,
        updated_at_ms: parse_time_ms(req_str(obj, "updatedAt")?)?,
    })
}

fn decode_reply(value: &Value) -> RemoteResult<Reply> {
    let obj = as_object(value)?;
    Ok(Reply {
        entry: decode_entry(obj)?,
        comment_id: req_string(obj, "commentId")?,
    })
}

fn decode_thread(value: &Value) -> RemoteResult<Comment> {
    let obj = as_object(value)?;
    let entry = decode_entry(obj)?;
    let resolved = req_bool(obj, "resolved")?;
    let replies = req_array(obj, "replies")?
        .iter()
        .map(decode_reply)
        .collect::<RemoteResult<Vec<_>>>()?;
    Ok(Comment {
        entry,
        resolved,
        replies,
    })
}

fn decode_change(value: &Value) -> RemoteResult<(Option<String>, CommentChange)> {
    let obj = as_object(value)?;
    let id = req_string(obj, "id")?;
    let comment_id = opt_string(obj, "commentId")?;
    let action = req_str(obj, "action")?;
    let item = req_field(obj, "item")?;
    let change = match (action, comment_id.clone()) {
        ("delete", None) => CommentChange::DeleteComment { id },
        ("delete", Some(cid)) => CommentChange::DeleteReply {
            id,
            comment_id: cid,
        },
        ("update", None) => {
            let item_obj = as_object(item)?;
            let entry = decode_entry(item_obj)?;
            let resolved = req_bool(item_obj, "resolved")?;
            if entry.id != id {
                return Err(protocol("Invalid comment change ID"));
            }
            CommentChange::UpdateComment { entry, resolved }
        }
        ("update", Some(cid)) => {
            let reply = decode_reply(item)?;
            if reply.entry.id != id || reply.comment_id != cid {
                return Err(protocol("Invalid reply change ID"));
            }
            CommentChange::UpdateReply(reply)
        }
        _ => return Err(protocol("Invalid comment change action")),
    };
    Ok((comment_id, change))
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
    fn comment_permissions<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
    ) -> RemoteFuture<'a, Option<DocCommentPermissions>> {
        Box::pin(async move {
            let data = self
                .scoped_graphql(
                    scope,
                    "getDocRolePermissions",
                    DOC_COMMENT_PERMISSIONS,
                    json!({
                        "workspaceId": target.workspace_id,
                        "docId": target.doc_id,
                    }),
                )
                .await?;
            decode_comment_permissions(&data).map(Some)
        })
    }

    fn list_comments<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        target: &'a CommentTarget,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Comment>> {
        Box::pin(async move {
            let data = self
                .scoped_graphql(
                    scope,
                    "listComments",
                    LIST_COMMENTS,
                    doc_variables(target, query, query.size()),
                )
                .await?;
            let ws = data
                .get("workspace")
                .filter(|ws| !ws.is_null())
                .ok_or(RemoteError::PermissionRevoked)?;
            let page = ws
                .get("comments")
                .ok_or_else(|| protocol("Missing response fields"))?;
            let page_obj = as_object(page)?;
            let edges = req_array(page_obj, "edges")?;
            if edges.len() > MAX_PAGE_SIZE as usize {
                return Err(protocol("The response exceeds the page size limit"));
            }
            let page_info = WirePageInfo::decode(req_field(page_obj, "pageInfo")?)?;
            let total_count = req_u32(page_obj, "totalCount")?;
            let items = edges
                .iter()
                .map(|edge| decode_thread(req_field(as_object(edge)?, "node")?))
                .collect::<RemoteResult<Vec<_>>>()?;
            page_info.into_page(items, total_count)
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
            let data = self
                .scoped_graphql(
                    scope,
                    "listCommentChanges",
                    LIST_CHANGES,
                    doc_variables(target, query, first),
                )
                .await?;
            let ws = data
                .get("workspace")
                .filter(|ws| !ws.is_null())
                .ok_or(RemoteError::PermissionRevoked)?;
            let page = ws
                .get("commentChanges")
                .ok_or_else(|| protocol("Missing response fields"))?;
            let page_obj = as_object(page)?;
            let edges = req_array(page_obj, "edges")?;
            if edges.len() > MAX_PAGE_SIZE as usize {
                return Err(protocol("The response exceeds the page size limit"));
            }
            let page_info = WirePageInfo::decode(req_field(page_obj, "pageInfo")?)?;
            let total_count = req_u32(page_obj, "totalCount")?;
            let mut replies = 0_usize;
            let mut items = Vec::with_capacity(edges.len());
            for edge in edges {
                let (comment_id, change) = decode_change(req_field(as_object(edge)?, "node")?)?;
                if comment_id.is_some() {
                    replies += 1;
                }
                items.push(change);
            }
            let comments = edges.len() - replies;
            let page = page_info.into_page(items, total_count)?;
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
            let data = self
                .scoped_graphql(
                    scope,
                    "createComment",
                    CREATE_COMMENT,
                    json!({ "input": wire_input }),
                )
                .await?;
            decode_thread(
                data.get("createComment")
                    .ok_or_else(|| protocol("Missing response fields"))?,
            )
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
            let data = self
                .scoped_graphql(
                    scope,
                    "createReply",
                    CREATE_REPLY,
                    json!({ "input": wire_input }),
                )
                .await?;
            decode_reply(
                data.get("createReply")
                    .ok_or_else(|| protocol("Missing response fields"))?,
            )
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
