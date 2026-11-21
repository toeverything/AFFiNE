use std::sync::Arc;

use affine_store::AccountScope;

use super::{Page, PageProgress, PageQuery, RemoteFuture, ScopedRequest};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NotificationKind {
    Comment,
    CommentMention,
    Invitation,
    InvitationAccepted,
    InvitationBlocked,
    InvitationRejected,
    InvitationReviewApproved,
    InvitationReviewDeclined,
    InvitationReviewRequest,
    Mention,
    Other(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NotificationLevel {
    Default,
    High,
    Low,
    Min,
    None,
    Other(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotificationDocMode {
    Page,
    Edgeless,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NotificationTarget {
    pub workspace_id: Option<String>,
    pub workspace_name: Option<String>,
    pub doc_id: Option<String>,
    pub doc_title: Option<String>,
    pub doc_mode: Option<NotificationDocMode>,
    pub block_id: Option<String>,
    pub element_id: Option<String>,
    pub comment_id: Option<String>,
    pub invite_id: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Notification {
    pub id: String,
    pub kind: NotificationKind,
    pub level: NotificationLevel,
    pub read: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub target: NotificationTarget,
}

pub trait NotificationsPort {
    fn list_notifications<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        query: &'a PageQuery,
    ) -> RemoteFuture<'a, Page<Notification>>;

    fn read_notification<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> RemoteFuture<'a, bool>;

    fn read_all_notifications<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, bool>;
}

/// Holds the inbox cursor for the current account.
#[derive(Default)]
pub struct NotificationInboxSession {
    active: Option<ActiveInbox>,
}

struct ActiveInbox {
    scope: AccountScope,
    generation: Arc<()>,
    notifications: PageProgress,
}

impl NotificationInboxSession {
    pub fn open(&mut self, scope: AccountScope) {
        self.active = Some(ActiveInbox {
            scope,
            generation: Arc::new(()),
            notifications: PageProgress::First,
        });
    }

    pub fn close(&mut self) {
        self.active = None;
    }

    pub fn request(&self) -> Option<ScopedRequest> {
        let active = self.active.as_ref()?;
        Some(ScopedRequest::new(&active.scope, &active.generation))
    }

    pub fn accepts(&self, request: &ScopedRequest) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| request.belongs_to(&active.generation))
    }

    pub fn list_query(&self, size: u32) -> Option<PageQuery> {
        self.active.as_ref()?.notifications.query(size)
    }

    pub fn accept_list_page(
        &mut self,
        request: &ScopedRequest,
        query: &PageQuery,
        page: &Page<Notification>,
    ) -> bool {
        self.active.as_mut().is_some_and(|active| {
            request.belongs_to(&active.generation) && active.notifications.advance(query, page)
        })
    }
}
