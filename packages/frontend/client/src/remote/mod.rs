//! Device-neutral ports for remote AFFiNE services.

mod account;
mod billing;
mod blob;
mod catalog;
mod comment_body;
mod comment_rows;
mod comments;
mod document;
mod error;
mod history;
mod license;
mod link_preview;
mod members;
mod mentions;
mod notifications;
mod opaque;
mod probe;
mod public_reader;
mod publication;
mod session;
mod stream;
mod workspace_settings;

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Weak},
};

use affine_store::AccountScope;

pub use account::{
    AccountMail, AccountPort, AccountSecurity, UserSettings, UserSettingsPatch, UserSettingsPort,
};
pub use billing::{
    AccountBilling, BillingInterval, BillingPort, BillingProvider, CloudPlan, InvoiceInfo,
    InvoicePage, InvoiceStatus, LicenseActivationMode, LicenseScopeKind, LicenseVariant,
    MAX_BILLING_INVOICE_PAGE_SIZE, PlanPrice, SubscriptionInfo, SubscriptionStatus,
    WorkspaceBilling, WorkspaceLicense, sanitize_https_url,
};
pub use blob::{
    AuthorizedBlobSource, BlobManagementPort, BlobPort, BlobReceipt, BlobReceiptKind, ManagedBlob,
};
pub use catalog::{AccountProfile, CatalogPort, Quota, RemoteWorkspace};
pub use comment_body::{
    comment_body, comment_mentions, comment_mentions_user, comment_plain_text, comment_quote,
    comment_text, with_comment_plain_text,
};
pub use comment_rows::CommentRows;
pub use comments::{
    Comment, CommentAuthor, CommentChange, CommentChangePage, CommentDocMode, CommentDraftTarget,
    CommentEntry, CommentPanelSession, CommentPermissionsCache, CommentPermissionsState,
    CommentSync, CommentSyncReceipt, CommentTarget, CommentsPort, CreateCommentInput,
    CreateReplyInput, DocCommentPermissions, Reply,
};
pub use document::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate};
pub use error::RemoteError;
pub use history::{DocHistoryEntry, DocHistoryPage, DocHistoryPort, DocHistorySnapshot};
pub use license::{
    DEFAULT_LICENSE_FILENAME, LicenseMutationError, LicenseMutationFuture, LicenseMutationResult,
    LicensePort, MAX_LICENSE_FILE_BYTES, sanitize_license_filename, validate_license_file,
    validate_license_key, validate_workspace_id,
};
pub use link_preview::{LinkPreview, LinkPreviewPort, sanitize_web_url};
pub use members::{
    AcceptInviteOutcome, InviteConfirmationReason, InviteEntryStatus, InviteLinkInfo,
    InviteLinkTtl, InviteOutcome, InvitePreview, InviteToken, MemberActionPermissions,
    MemberInviteStatus, MemberPage, MemberQuery, MemberRowAction, MemberUserId,
    WorkspaceCapabilities, WorkspaceMember, WorkspaceMembersPort, WorkspaceRole,
    member_action_permissions, member_row_actions,
};
pub use mentions::{MentionInput, MentionOutcome, PublicUser, PublicUserLookup};
pub use notifications::{
    Notification, NotificationDocMode, NotificationInboxSession, NotificationKind,
    NotificationLevel, NotificationTarget, NotificationsPort,
};
pub use opaque::{
    MAX_QUEUED_EVENTS, OpaqueEmit, OpaqueEventAck, OpaqueEventHub, OpaqueEventLink,
    OpaqueEventMessage, OpaqueEventSubscription, OpaqueLinkGuard, OpaqueOutbound, OpaqueReady,
    OpaqueReply, ReservedEvent,
};
pub use probe::{
    MIN_SUPPORTED_SERVER_VERSION, OAuthProvider, ServerCapabilities, ServerDeployment, ServerProbe,
    ServerProbePort, ensure_supported_server_version, is_supported_server_version,
};
pub use public_reader::{PublicDocBlob, PublicDocBundle, PublicDocHead, PublicDocReader};
pub use publication::{
    DocPublicationPort, DocShareState, PublicDocAddress, PublicDocSummary, PublicDocViewMode,
};
pub use session::{
    CaptchaProof, LoginExchange, LoginMethod, LoginPreflight, OAuthStart, RefreshAttempt,
    RefreshCredential, SessionCredentials, SessionGrant, SessionInfo, SessionPort,
};
pub use stream::{ByteStream, ByteStreamPort, ChunkSource, StreamMethod, StreamRequest};
pub use workspace_settings::{
    WorkspaceQuota, WorkspaceSettingsPort, WorkspaceSharing, WorkspaceSharingPatch,
};

pub type RemoteResult<T> = Result<T, RemoteError>;
pub type RemoteFuture<'a, T> = Pin<Box<dyn Future<Output = RemoteResult<T>> + 'a>>;

pub const MAX_PAGE_SIZE: u32 = 30;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageQuery {
    after: Option<String>,
    size: u32,
}

impl PageQuery {
    pub fn new(after: Option<String>, size: u32) -> Self {
        Self {
            after,
            size: size.clamp(1, MAX_PAGE_SIZE),
        }
    }

    pub fn after(&self) -> Option<&str> {
        self.after.as_deref()
    }

    pub fn size(&self) -> u32 {
        self.size
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub start_cursor: Option<String>,
    pub end_cursor: Option<String>,
    pub has_next_page: bool,
    pub total_count: u32,
}

#[derive(Default)]
enum PageProgress {
    #[default]
    First,
    After(String),
    End,
}

impl PageProgress {
    fn query(&self, size: u32) -> Option<PageQuery> {
        match self {
            Self::First => Some(PageQuery::new(None, size)),
            Self::After(cursor) => Some(PageQuery::new(Some(cursor.clone()), size)),
            Self::End => None,
        }
    }

    fn advance<T>(&mut self, query: &PageQuery, page: &Page<T>) -> bool {
        let matches = match self {
            Self::First => query.after().is_none(),
            Self::After(cursor) => query.after() == Some(cursor.as_str()),
            Self::End => false,
        };
        if !matches {
            return false;
        }
        *self = match &page.end_cursor {
            Some(cursor) if page.has_next_page && query.after() != Some(cursor.as_str()) => {
                Self::After(cursor.clone())
            }
            _ => Self::End,
        };
        true
    }
}

/// The account and lifetime of a request that a session starts.
#[derive(Clone)]
pub struct ScopedRequest {
    scope: AccountScope,
    generation: Weak<()>,
}

impl ScopedRequest {
    fn new(scope: &AccountScope, generation: &Arc<()>) -> Self {
        Self {
            scope: scope.clone(),
            generation: Arc::downgrade(generation),
        }
    }

    pub fn scope(&self) -> &AccountScope {
        &self.scope
    }

    fn belongs_to(&self, generation: &Arc<()>) -> bool {
        self.generation.ptr_eq(&Arc::downgrade(generation))
    }

    /// Return `None` if the session closed before this call or before the result.
    /// Check the request against the session again before you apply a result.
    pub async fn run<F, T>(&self, start: impl FnOnce() -> F) -> Option<RemoteResult<T>>
    where
        F: Future<Output = RemoteResult<T>>,
    {
        if self.generation.strong_count() == 0 {
            return None;
        }
        let result = start().await;
        (self.generation.strong_count() != 0).then_some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_query_bounds_size_and_keeps_opaque_cursors() {
        let cursor = Some(" +/a==\t\n".to_owned());
        for (size, bounded) in [(0, 1), (1, 1), (15, 15), (30, 30), (u32::MAX, 30)] {
            let query = PageQuery::new(cursor.clone(), size);
            assert_eq!(query.after(), cursor.as_deref());
            assert_eq!(query.size(), bounded);
        }
    }

    #[test]
    fn page_progress_rejects_replayed_pages_and_stops_at_a_repeated_cursor() {
        let mut progress = PageProgress::default();
        let first = progress.query(10).unwrap();
        let page = Page::<()> {
            items: vec![],
            start_cursor: None,
            end_cursor: Some("continuation".into()),
            has_next_page: true,
            total_count: 0,
        };

        assert!(progress.advance(&first, &page));
        assert!(!progress.advance(&first, &page));
        let next = progress.query(10).unwrap();
        assert_eq!(next.after(), Some("continuation"));
        assert!(progress.advance(&next, &page));
        assert!(progress.query(10).is_none());
    }
}
