use affine_client::remote::{
    MAX_PAGE_SIZE, Notification, NotificationDocMode, NotificationKind, NotificationLevel,
    NotificationTarget, NotificationsPort, Page, PageQuery, RemoteError, RemoteFuture,
    RemoteResult,
};
use affine_store::AccountScope;
use serde_json::{Value, json};

use crate::{
    api_client::{WirePageInfo, pagination},
    http::{CompatV027Adapter, RawHttpTransport, protocol},
    json_decode::{
        as_object, default_u32, default_value, req_array, req_bool, req_field, req_str, req_string,
    },
    members::parse_time_ms,
};

const LIST: &str = include_str!("../../../common/graphql/src/graphql/list-notifications.gql");
const READ: &str = include_str!("../../../common/graphql/src/graphql/read-notification.gql");
const READ_ALL: &str =
    include_str!("../../../common/graphql/src/graphql/read-all-notifications.gql");

fn decode_notification(value: &Value) -> RemoteResult<Notification> {
    let obj = as_object(value)?;
    let id = req_string(obj, "id")?;
    let raw_kind = req_string(obj, "type")?;
    let raw_level = req_string(obj, "level")?;
    let read = req_bool(obj, "read")?;
    let created_at = req_str(obj, "createdAt")?;
    let updated_at = req_str(obj, "updatedAt")?;
    let body = default_value(obj, "body");
    let kind = match raw_kind.as_str() {
        "Comment" => NotificationKind::Comment,
        "CommentMention" => NotificationKind::CommentMention,
        "Invitation" => NotificationKind::Invitation,
        "InvitationAccepted" => NotificationKind::InvitationAccepted,
        "InvitationBlocked" => NotificationKind::InvitationBlocked,
        "InvitationRejected" => NotificationKind::InvitationRejected,
        "InvitationReviewApproved" => NotificationKind::InvitationReviewApproved,
        "InvitationReviewDeclined" => NotificationKind::InvitationReviewDeclined,
        "InvitationReviewRequest" => NotificationKind::InvitationReviewRequest,
        "Mention" => NotificationKind::Mention,
        _ => NotificationKind::Other(raw_kind),
    };
    let level = match raw_level.as_str() {
        "Default" => NotificationLevel::Default,
        "High" => NotificationLevel::High,
        "Low" => NotificationLevel::Low,
        "Min" => NotificationLevel::Min,
        "None" => NotificationLevel::None,
        _ => NotificationLevel::Other(raw_level),
    };
    let text = |path: &str| {
        body.pointer(path)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let doc_mode = body
        .pointer("/doc/mode")
        .and_then(Value::as_str)
        .and_then(|mode| {
            if mode.eq_ignore_ascii_case("page") {
                Some(NotificationDocMode::Page)
            } else if mode.eq_ignore_ascii_case("edgeless") {
                Some(NotificationDocMode::Edgeless)
            } else {
                None
            }
        });
    let target = NotificationTarget {
        workspace_id: text("/workspaceId").or_else(|| text("/workspace/id")),
        workspace_name: text("/workspace/name"),
        doc_id: text("/doc/id"),
        doc_title: text("/doc/title"),
        doc_mode,
        block_id: text("/doc/blockId"),
        element_id: text("/doc/elementId"),
        comment_id: text("/commentId"),
        invite_id: text("/inviteId"),
    };
    Ok(Notification {
        id,
        kind,
        level,
        read,
        created_at_ms: parse_time_ms(created_at)?,
        updated_at_ms: parse_time_ms(updated_at)?,
        target,
    })
}

impl<T: RawHttpTransport> NotificationsPort for CompatV027Adapter<T> {
    fn list_notifications<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>> {
        Box::pin(async move {
            let data = self
                .scoped_graphql(
                    scope,
                    "listNotifications",
                    LIST,
                    json!({ "pagination": pagination(query, query.size()) }),
                )
                .await?;
            let user = data
                .get("currentUser")
                .filter(|user| !user.is_null())
                .ok_or(RemoteError::SessionExpired)?;
            let page = user
                .get("notifications")
                .ok_or_else(|| protocol("Missing response fields"))?;
            let page_obj = as_object(page)?;
            let edges = req_array(page_obj, "edges")?;
            if edges.len() > MAX_PAGE_SIZE as usize {
                return Err(protocol("The response exceeds the page size limit"));
            }
            let page_info = WirePageInfo::decode(req_field(page_obj, "pageInfo")?)?;
            let total_count = default_u32(page_obj, "totalCount")?;
            let items = edges
                .iter()
                .map(|edge| decode_notification(req_field(as_object(edge)?, "node")?))
                .collect::<RemoteResult<Vec<_>>>()?;
            page_info.into_page(items, total_count)
        })
    }

    fn read_notification<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool> {
        Box::pin(self.scoped_graphql_bool(scope, "readNotification", READ, json!({ "id": id })))
    }

    fn read_all_notifications<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, bool> {
        Box::pin(self.scoped_graphql_bool(scope, "readAllNotifications", READ_ALL, json!({})))
    }
}
