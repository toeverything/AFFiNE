use affine_client::remote::{
    MAX_PAGE_SIZE, Notification, NotificationDocMode, NotificationKind, NotificationLevel,
    NotificationTarget, NotificationsPort, Page, PageQuery, RemoteError, RemoteFuture,
    RemoteResult,
};
use affine_store::AccountScope;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    api_client::{WirePageInfo, decode_payload, pagination},
    http::{CompatV027Adapter, RawHttpTransport, protocol},
    members::parse_time_ms,
};

const LIST: &str = include_str!("../../../common/graphql/src/graphql/list-notifications.gql");
const READ: &str = include_str!("../../../common/graphql/src/graphql/read-notification.gql");
const READ_ALL: &str =
    include_str!("../../../common/graphql/src/graphql/read-all-notifications.gql");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireNotification {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    level: String,
    read: bool,
    created_at: String,
    updated_at: String,
    #[serde(default)]
    body: Value,
}

impl WireNotification {
    fn into_notification(self) -> RemoteResult<Notification> {
        let kind = match self.kind.as_str() {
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
            _ => NotificationKind::Other(self.kind),
        };
        let level = match self.level.as_str() {
            "Default" => NotificationLevel::Default,
            "High" => NotificationLevel::High,
            "Low" => NotificationLevel::Low,
            "Min" => NotificationLevel::Min,
            "None" => NotificationLevel::None,
            _ => NotificationLevel::Other(self.level),
        };
        let text = |path: &str| {
            self.body
                .pointer(path)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let doc_mode = self
            .body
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
            id: self.id,
            kind,
            level,
            read: self.read,
            created_at_ms: parse_time_ms(&self.created_at)?,
            updated_at_ms: parse_time_ms(&self.updated_at)?,
            target,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireNotificationPage {
    edges: Vec<WireNotificationEdge>,
    page_info: WirePageInfo,
    #[serde(default)]
    total_count: u32,
}

#[derive(Deserialize)]
struct WireNotificationEdge {
    node: WireNotification,
}

impl<T: RawHttpTransport> NotificationsPort for CompatV027Adapter<T> {
    fn list_notifications<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>> {
        Box::pin(async move {
            let mut data = self
                .scoped_graphql(
                    scope,
                    "listNotifications",
                    LIST,
                    json!({ "pagination": pagination(query, query.size()) }),
                )
                .await?;
            let user = data.get_mut("currentUser").filter(|user| !user.is_null());
            let user = user.ok_or(RemoteError::SessionExpired)?;
            let payload = user.get_mut("notifications");
            if payload
                .as_deref()
                .and_then(|page| page.get("edges"))
                .and_then(Value::as_array)
                .is_some_and(|edges| edges.len() > MAX_PAGE_SIZE as usize)
            {
                return Err(protocol("The response exceeds the page size limit"));
            }
            let page: WireNotificationPage = decode_payload(payload)?;
            let items = page
                .edges
                .into_iter()
                .map(|edge| edge.node.into_notification())
                .collect::<RemoteResult<_>>()?;
            page.page_info.into_page(items, page.total_count)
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
