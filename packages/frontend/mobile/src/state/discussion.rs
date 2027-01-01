//! Comments of a cloud document and the notification inbox of the signed-in cloud account.
//! The panels keep what the server last confirmed. `collab_actions/{comments,notifications}.rs`
//! call the host ports.

use std::{borrow::Cow, collections::HashMap};

use affine_client::{
    AccountAccess,
    remote::{
        Comment, CommentDraftTarget, CommentPanelSession, CommentPermissionsCache, CommentRows,
        CommentTarget, DocCommentPermissions, Notification, NotificationInboxSession,
        comment_plain_text,
    },
};
use affine_i18n::Key;
use affine_store::{AccountScope, LOCAL_USER_ID};
use playground::CommentSelection;
use serde_json::Value;
use ui_i18n::Locale;

use super::{
    CollabMessage, DocMode, MobileAppState, MobileRoute, MobileSheet, TextFieldState,
    workspace_account_scope,
};

/// Comment threads that one request lists.
pub const COMMENT_PAGE_SIZE: u32 = 20;
/// Notifications that one request lists.
pub const NOTIFICATION_PAGE_SIZE: u32 = 20;

/// The threads that the `Comments` sheet shows.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CommentFilter {
    #[default]
    Open,
    Resolved,
}

impl CommentFilter {
    pub fn shows(self, thread: &Comment) -> bool {
        thread.resolved == (self == Self::Resolved)
    }
}

/// What the field at the bottom of the `Comments` sheet writes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommentComposer {
    /// A new comment (`Root`) or a reply to a thread.
    New(CommentDraftTarget),
    /// A change to the plain text of a comment or a reply. `parent` is the thread of a reply.
    Edit {
        id: String,
        parent: Option<String>,
        original: Value,
    },
}

impl Default for CommentComposer {
    fn default() -> Self {
        Self::New(CommentDraftTarget::Root)
    }
}

/// A comment or a reply: its ID and, for a reply, the ID of its thread.
pub type CommentRef = (String, Option<String>);

/// The `Comments` sheet of one cloud document. The session keeps the drafts of every
/// `(AccountScope, CommentTarget)` while the shell runs.
#[derive(Default)]
pub struct CommentsPanel {
    pub session: CommentPanelSession,
    pub rows: CommentRows,
    pub permissions: CommentPermissionsCache,
    pub(crate) permissions_inflight: bool,
    pub filter: CommentFilter,
    pub composer: CommentComposer,
    /// The comment or reply whose deletion waits for a confirmation.
    pub confirm_delete: Option<CommentRef>,
    /// The thread that a notification or a tap on a comment mark selected.
    pub focused: Option<String>,
    pub message: Option<CollabMessage>,
    pub busy: bool,
    pub loaded: bool,
    pub(crate) account_epoch: Option<u64>,
    /// The text selection that a new comment marks once the server created it.
    pub(crate) anchors: HashMap<(AccountScope, CommentTarget), CommentSelection>,
    pub(crate) sync_tick: Option<ui::Task<()>>,
    /// The editor, document, local write right, and context that the comment handlers of the
    /// editor serve.
    pub(crate) editor_hook: Option<(ui::EntityId, Option<String>, bool, ContextKey)>,
    /// Changes with each composer change. An answer clears only the composer that sent it.
    pub(crate) composer_revision: u64,
}

impl CommentsPanel {
    pub fn key(&self) -> Option<(AccountScope, CommentTarget)> {
        let (request, target) = self.session.request()?;
        Some((request.scope().clone(), target))
    }

    pub fn has_more(&self) -> bool {
        let read_denied = self.session.request().is_some_and(|(r, t)| {
            self.permissions
                .state_for(r.scope(), &t, self.account_epoch)
                .is_read_denied()
        });
        self.loaded && !read_denied && self.session.list_query(COMMENT_PAGE_SIZE).is_some()
    }

    pub fn visible_threads(&self) -> impl Iterator<Item = &Comment> {
        self.rows
            .threads
            .iter()
            .filter(move |thread| self.filter.shows(thread))
    }

    pub fn thread(&self, id: &str) -> Option<&Comment> {
        self.rows
            .threads
            .iter()
            .find(|thread| thread.entry.id == id)
    }

    /// The selected text that a new comment quotes.
    pub fn quote(&self) -> Option<&str> {
        Some(&self.anchors.get(&self.key()?)?.quote)
    }

    /// Whether the signed-in account wrote the comment or reply `entry`.
    pub fn owns(&self, (id, parent): (&str, Option<&str>)) -> bool {
        let Some((scope, _)) = self.key() else {
            return false;
        };
        self.rows
            .entry(id, parent)
            .and_then(|entry| entry.author.as_ref())
            .is_some_and(|author| author.id == scope.user_id)
    }

    /// Whether an edit can replace the text of `entry` without losing marks or blocks.
    ///
    /// Resolved threads cannot be edited (neither root comment nor replies), matching JS
    /// `0.27.5` `comment/sidebar/index.tsx` and desktop comments actions.
    pub fn editable(&self, (id, parent): (&str, Option<&str>)) -> bool {
        let thread_id = parent.unwrap_or(id);
        self.thread(thread_id)
            .is_some_and(|thread| !thread.resolved)
            && self.owns((id, parent))
            && self
                .rows
                .entry(id, parent)
                .is_some_and(|entry| comment_plain_text(&entry.content).is_some())
    }

    /// Whether the signed-in account can edit `entry` under `perms` without losing rich content.
    pub fn can_edit(&self, perms: DocCommentPermissions, entry: (&str, Option<&str>)) -> bool {
        perms.can_create_comment() && self.editable(entry)
    }

    /// Whether the signed-in account can delete `entry` under `perms`:
    /// `(isMyComment && Doc_Comments_Create) || (!isMyComment && Doc_Comments_Moderate)`.
    pub fn can_delete(&self, perms: DocCommentPermissions, entry: (&str, Option<&str>)) -> bool {
        self.rows.entry(entry.0, entry.1).is_some() && perms.can_delete(self.owns(entry))
    }

    /// Select thread `id`, and show the filter that holds it when it is loaded.
    pub fn focus_thread(&mut self, id: String) {
        if let Some(thread) = self.thread(&id) {
            self.filter = if thread.resolved {
                CommentFilter::Resolved
            } else {
                CommentFilter::Open
            };
        }
        self.focused = Some(id);
    }

    /// Clear displayed rows, composer, pending delete, and sync polling when the server
    /// explicitly denies comment read access (`!can_read` / `PermissionRevoked`), keeping
    /// isolated drafts in `session` and resetting pagination so a later reopen reloads via `List`.
    pub(crate) fn apply_read_denial(&mut self) {
        self.rows.clear();
        self.session.reset_pagination();
        self.focused = None;
        self.composer = CommentComposer::default();
        self.confirm_delete = None;
        self.sync_tick = None;
        self.composer_revision += 1;
    }

    fn reset(&mut self) {
        self.session.close();
        self.rows.clear();
        self.filter = CommentFilter::default();
        self.composer = CommentComposer::default();
        self.confirm_delete = None;
        self.focused = None;
        self.message = None;
        self.busy = false;
        self.loaded = false;
        self.account_epoch = None;
        self.sync_tick = None;
        self.composer_revision += 1;
    }
}

/// Where an opened notification leads once its workspace shows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotificationJump {
    pub scope: AccountScope,
    pub workspace_id: String,
    pub doc_id: Option<String>,
    pub comment_id: Option<String>,
    pub mode: Option<DocMode>,
    /// Membership notifications without a document open `Members`.
    pub members: bool,
    /// The route when the jump started. Another route drops the jump.
    pub route: MobileRoute,
}

/// Status notice shown in both the visual sheet and the a11y tree when no unread notification
/// rows are currently displayed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotificationEmptyStatus {
    Unavailable,
    Loading,
    Empty,
}

impl NotificationEmptyStatus {
    pub fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Unavailable => Key::MobileDiscussionNotificationsUnavailable.t(locale),
            Self::Loading => Key::MobileCollabReaderLoading.t(locale),
            Self::Empty => Key::MobileDiscussionNotificationsEmpty.t(locale),
        }
    }
}

/// The notification inbox of the signed-in cloud account.
#[derive(Default)]
pub struct NotificationInbox {
    pub session: NotificationInboxSession,
    pub entries: Vec<Notification>,
    pub busy: bool,
    pub loaded: bool,
    pub marked_all: bool,
    pub menu_open: bool,
    pub message: Option<CollabMessage>,
    /// The host has a notification port. Without one the shell shows no bell and polls
    /// nothing.
    pub supported: bool,
    pub(crate) started: bool,
    /// Unread notifications that were opened while another request ran.
    pub(crate) pending_reads: Vec<String>,
    pub(crate) jump: Option<NotificationJump>,
    pub(crate) refresh: Option<ui::Task<()>>,
    /// The account of the inbox.
    pub(crate) scope: Option<AccountScope>,
}

impl NotificationInbox {
    /// Whether a signed-in cloud account has an inbox that the bell counts and lists.
    pub fn available(&self) -> bool {
        self.supported && self.scope.is_some()
    }

    pub fn scope(&self) -> Option<&AccountScope> {
        self.scope.as_ref()
    }

    pub fn has_more(&self) -> bool {
        self.loaded && self.session.list_query(NOTIFICATION_PAGE_SIZE).is_some()
    }

    /// Whether the notifications sheet has another page or a retryable failed first load.
    pub fn shows_load_more(&self) -> bool {
        self.available() && (self.has_more() || (!self.loaded && self.message.is_some()))
    }

    /// Empty/loading/unavailable status when no unread rows are currently shown.
    ///
    /// Suppressed while an initial failure banner is shown with `load_more` retry, and before the
    /// final page when earlier pages contain only read notifications and `has_more()` is true.
    pub fn empty_status(&self) -> Option<NotificationEmptyStatus> {
        if !self.available() {
            return Some(NotificationEmptyStatus::Unavailable);
        }
        if self.unread() > 0 {
            return None;
        }
        if !self.loaded {
            return (self.busy || self.message.is_none())
                .then_some(NotificationEmptyStatus::Loading);
        }
        (!self.has_more()).then_some(NotificationEmptyStatus::Empty)
    }

    pub fn unread(&self) -> usize {
        self.entries.iter().filter(|entry| !entry.read).count()
    }

    /// The badge of the bell: the unread count, `99+` above 99, and nothing at 0.
    pub fn badge(&self) -> Option<String> {
        match self.unread() {
            0 => None,
            count if count > 99 => Some("99+".into()),
            count => Some(count.to_string()),
        }
    }

    /// Whether the server can hold unread notifications that no loaded page lists.
    pub fn may_have_more_unread(&self) -> bool {
        self.has_more() && !self.marked_all
    }

    fn reset(&mut self) {
        let supported = self.supported;
        *self = Self {
            supported,
            ..Self::default()
        };
    }
}

/// What the comment and inbox rights depend on: the active workspace, its document list, and
/// the access of the accounts. Built each frame without allocation.
pub(crate) type ContextKey = (usize, u64, u64);

/// The `Comments` sheet, the notification inbox, and the comment field.
#[derive(Default)]
pub struct DiscussionState {
    /// The context of the last frame, and the active account that the inbox last followed.
    pub(crate) context: Option<(ContextKey, Option<AccountScope>)>,
    /// The host has a comment port. Without one no document offers `Comments`.
    pub comments_supported: bool,
    pub comments: CommentsPanel,
    pub inbox: NotificationInbox,
    pub comment_field: TextFieldState,
}

impl MobileAppState {
    /// The account and document of the comments of `doc_id` in the active workspace: a cloud
    /// workspace of an active account that is not sealed.
    pub fn comment_key(&self, doc_id: &str) -> Option<(AccountScope, CommentTarget)> {
        let ws = self.active_workspace();
        if !self.discussion.comments_supported {
            return None;
        }
        let scope = workspace_account_scope(ws)?;
        let workspace_id = ws.summary.id.clone();
        (self.cloud.effective_access(&scope) == AccountAccess::Active
            && !self.cloud.is_workspace_sealed(&scope, &workspace_id)
            && ws.docs().iter().any(|doc| doc.id == doc_id))
        .then(|| {
            let target = CommentTarget {
                workspace_id,
                doc_id: doc_id.to_owned(),
            };
            (scope, target)
        })
    }

    /// Borrow the active cloud workspace's `AccountScope` without allocating when it matches
    /// `active_account` or a known account entry; otherwise fall back to `workspace_account_scope`.
    pub(crate) fn active_workspace_comment_scope(&self) -> Option<Cow<'_, AccountScope>> {
        let ws = self.active_workspace();
        if !self.discussion.comments_supported || !ws.summary.is_cloud {
            return None;
        }
        let account_id = ws.scope.account_id.as_str();
        let endpoint = ws.scope.server_endpoint.trim();
        if account_id.is_empty() || account_id == LOCAL_USER_ID || endpoint.is_empty() {
            return None;
        }
        let matches_ws =
            |s: &AccountScope| s.user_id == account_id && s.origin.as_str() == endpoint;
        let scope =
            if let Some(active) = self.cloud.active_account.as_ref().filter(|s| matches_ws(s)) {
                Cow::Borrowed(active)
            } else if let Some(known) = self.cloud.accounts.keys().find(|s| matches_ws(s)) {
                Cow::Borrowed(known)
            } else {
                Cow::Owned(workspace_account_scope(ws)?)
            };
        let ws_id = ws.summary.id.as_str();
        (self.cloud.effective_access(&scope) == AccountAccess::Active
            && !self.cloud.is_workspace_sealed(&scope, ws_id))
        .then_some(scope)
    }

    /// Effective comment permissions on `doc_id`: applies local hard guards (active unsealed
    /// cloud workspace, not write-fenced, not trashed), then uses server-fetched
    /// `DocCommentPermissions` when available for this document, falling back to local
    /// `can_write_doc` when the host/server did not report per-document permissions.
    pub fn comment_permissions(&self, doc_id: &str) -> DocCommentPermissions {
        if self.is_active_workspace_write_fenced()
            || self.doc_by_id(doc_id).is_none_or(|doc| doc.trashed)
        {
            return DocCommentPermissions::NONE;
        }
        let Some(scope) = self.active_workspace_comment_scope() else {
            return DocCommentPermissions::NONE;
        };
        let ws_id = self.active_workspace().summary.id.as_str();
        let local_can_edit = self.can_write_doc(ws_id, doc_id);
        let epoch = self.cloud.session_epoch_for(&scope);
        self.discussion
            .comments
            .permissions
            .state_for_parts(&scope, ws_id, doc_id, epoch)
            .effective(local_can_edit)
    }

    /// Effective comment permissions for the currently open `Comments` panel document.
    pub fn active_comment_permissions(&self) -> DocCommentPermissions {
        self.discussion
            .comments
            .key()
            .map_or(DocCommentPermissions::NONE, |(_, target)| {
                self.comment_permissions(&target.doc_id)
            })
    }

    /// Whether the signed-in account can create comments or replies on `doc_id`.
    pub fn comments_writable(&self, doc_id: &str) -> bool {
        self.comment_permissions(doc_id).can_create_comment()
    }

    /// Whether the `Comments` sheet shows its field: the account can create comments on its
    /// document.
    pub fn comment_field_shown(&self) -> bool {
        self.active_comment_permissions().can_create_comment()
    }

    /// Open `Comments` for `doc_id`. The panel keeps its threads while it shows the same
    /// account and document, and starts again for another one. Return `false` when the
    /// document has no comments.
    pub fn open_comments_sheet(
        &mut self,
        doc_id: &str,
        trigger: Option<&str>,
        now_ms: f64,
    ) -> bool {
        let Some((scope, target)) = self.comment_key(doc_id) else {
            return false;
        };
        let epoch = self.cloud.session_epoch_for(&scope);
        let comments = &mut self.discussion.comments;
        if comments.key() != Some((scope.clone(), target.clone()))
            || comments.account_epoch != epoch
        {
            comments.reset();
            comments.account_epoch = epoch;
            comments.session.open(scope, target);
        } else {
            comments.permissions.mark_stale(&scope, &target, epoch);
        }
        comments.confirm_delete = None;
        comments.message = None;
        let composer = std::mem::take(&mut comments.composer);
        self.load_comment_composer(composer);
        self.open_sheet_from(MobileSheet::Comments, trigger, now_ms);
        true
    }

    /// Store the field as the draft of a new comment or reply.
    pub(crate) fn save_comment_draft(&mut self) {
        if !self.comment_field_shown() {
            return;
        }
        let comments = &mut self.discussion.comments;
        let (Some((request, _)), CommentComposer::New(target)) =
            (comments.session.request(), &comments.composer)
        else {
            return;
        };
        let text = &self.discussion.comment_field.text;
        let draft = (!text.is_empty()).then(|| Value::String(text.clone()));
        comments.session.set_draft(&request, target.clone(), draft);
    }

    /// Flush non-empty `comment_field` text for an open `New` composer into `session` drafts
    /// before read-denial or permission downgrade clears the composer and field.
    pub(crate) fn flush_comment_draft_before_denial(&mut self) {
        let comments = &mut self.discussion.comments;
        if let (Some((request, _)), CommentComposer::New(target)) =
            (comments.session.request(), &comments.composer)
        {
            let text = &self.discussion.comment_field.text;
            if !text.is_empty() {
                comments.session.set_draft(
                    &request,
                    target.clone(),
                    Some(Value::String(text.clone())),
                );
            }
        }
    }

    /// Point the field at `composer`: keep the draft of the previous one, and show the draft
    /// of a new comment or reply, or the text of the edited one.
    pub fn set_comment_composer(&mut self, composer: CommentComposer) {
        self.save_comment_draft();
        self.load_comment_composer(composer);
    }

    fn load_comment_composer(&mut self, composer: CommentComposer) {
        let comments = &mut self.discussion.comments;
        let text = match &composer {
            CommentComposer::New(target) => comments
                .session
                .draft(target)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            CommentComposer::Edit { original, .. } => {
                comment_plain_text(original).unwrap_or_default()
            }
        };
        comments.composer = composer;
        comments.composer_revision += 1;
        comments.confirm_delete = None;
        self.discussion.comment_field.set(text);
    }

    /// Drop the reply, the edit, or the quote of the field with its draft, and go back to a
    /// new comment.
    pub fn cancel_comment_composer(&mut self) {
        let comments = &mut self.discussion.comments;
        if let Some((request, target)) = comments.session.request() {
            if let CommentComposer::New(draft) = &comments.composer {
                comments.session.set_draft(&request, draft.clone(), None);
            }
            if comments.composer == CommentComposer::default() {
                comments.anchors.remove(&(request.scope().clone(), target));
            }
        }
        self.load_comment_composer(CommentComposer::default());
    }

    /// Cancel a confirmation that a sheet shows, as `Escape` and the back gesture do.
    pub fn cancel_discussion_confirm(&mut self) -> bool {
        self.active_sheet == MobileSheet::Comments
            && self.discussion.comments.confirm_delete.take().is_some()
    }

    /// Release what a closed `Comments` or `Notifications` sheet holds. The comment panel keeps
    /// its threads and drafts, and stops its incremental sync.
    pub(crate) fn release_discussion_sheet(&mut self, sheet: MobileSheet) {
        if sheet == MobileSheet::Comments {
            self.save_comment_draft();
            let comments = &mut self.discussion.comments;
            comments.confirm_delete = None;
            comments.sync_tick = None;
            comments.message = None;
        } else if sheet == MobileSheet::Notifications {
            self.discussion.inbox.menu_open = false;
        }
    }

    pub(crate) fn discussion_context_key(&self) -> ContextKey {
        let mut access = (self.discussion.comments_supported as u64)
            | (self.discussion.inbox.supported as u64) << 1
            | (self.cloud.auth_in_flight as u64) << 2
            | (self.cloud.shadow_sealed.len() as u64) << 3;
        for info in self.cloud.accounts.values() {
            let code = match info.access {
                AccountAccess::Active => 1,
                AccountAccess::ReauthRequired => 2,
                AccountAccess::VaultLocked => 3,
                AccountAccess::Sealed => 4,
                _ => 5,
            };
            access = access.wrapping_mul(31).wrapping_add(code);
        }
        if let Some(scope) = self.cloud.active_account.as_ref()
            && let Some(epoch) = self.cloud.session_epoch_for(scope)
        {
            access = access.wrapping_mul(31).wrapping_add(epoch);
        }
        (
            self.active_workspace_idx,
            self.active_workspace().docs_revision(),
            access,
        )
    }

    /// Follow the context of the frame: a changed context or active account checks the inbox
    /// account and the comment panel again. A steady frame allocates nothing.
    /// Return `true` when the inbox needs its first page.
    pub(crate) fn follow_discussion_context(&mut self, now_ms: f64) -> bool {
        let key = self.discussion_context_key();
        let steady = self
            .discussion
            .context
            .as_ref()
            .is_some_and(|(last, account)| {
                *last == key && account.as_ref() == self.cloud.active_account.as_ref()
            });
        if !steady {
            self.discussion.context = Some((key, self.cloud.active_account.clone()));
            self.follow_inbox_account();
            self.check_comment_panel(now_ms);
        }
        let inbox = &self.discussion.inbox;
        inbox.available() && !inbox.started
    }

    /// Close and empty the comment panel when its document has no comments any more. An account
    /// that is no longer signed in also loses its quotes, drafts, and prefetched permissions.
    fn check_comment_panel(&mut self, now_ms: f64) {
        let cloud = &self.cloud;
        self.discussion
            .comments
            .permissions
            .retain_scopes(|scope| cloud.effective_access(scope) == AccountAccess::Active);
        let Some((scope, target)) = self.discussion.comments.key() else {
            return;
        };
        let epoch_matches =
            self.discussion.comments.account_epoch == self.cloud.session_epoch_for(&scope);
        if epoch_matches
            && self.comment_key(&target.doc_id).as_ref() == Some(&(scope.clone(), target))
        {
            return;
        }
        if self.active_sheet == MobileSheet::Comments {
            self.discussion.comments.confirm_delete = None;
            self.close_sheet(now_ms);
        }
        let comments = &mut self.discussion.comments;
        comments.reset();
        if self.cloud.effective_access(&scope) != AccountAccess::Active {
            comments.anchors.retain(|(owner, _), _| *owner != scope);
            comments.session = CommentPanelSession::default();
            self.discussion.comment_field.clear();
        }
    }

    /// The account whose inbox the bell shows: the active account while it is signed in.
    pub fn inbox_scope(&self) -> Option<&AccountScope> {
        self.cloud
            .active_account
            .as_ref()
            .filter(|scope| self.cloud.effective_access(scope) == AccountAccess::Active)
    }

    /// Follow the active account: a new account or a sign-out drops the inbox.
    pub fn follow_inbox_account(&mut self) {
        if self.discussion.inbox.scope.as_ref() == self.inbox_scope() {
            return;
        }
        let scope = self.inbox_scope().cloned();
        let inbox = &mut self.discussion.inbox;
        inbox.reset();
        if let Some(scope) = scope {
            inbox.session.open(scope.clone());
            inbox.scope = Some(scope);
        }
    }
}

#[cfg(test)]
mod tests {
    use affine_client::remote::{
        Comment, CommentAuthor, CommentDocMode, CommentEntry, CommentPermissionsState,
        CommentTarget, Reply, comment_body,
    };
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        Locale, MobileShellView, build_accessibility_tree, register_mobile_fonts,
        seed_showcase_state,
    };

    #[test]
    fn resolved_thread_disables_edit_on_root_and_replies_across_panel_a11y_and_action() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-02");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "author-1".into(),
        };
        let ws_id = state.active_workspace_id().to_owned();
        state.active_workspace_mut().scope.account_id = "author-1".into();
        state.active_workspace_mut().scope.server_endpoint = "https://app.affine.pro".into();
        state.active_workspace_mut().summary.is_cloud = true;
        state.cloud.active_account = Some(scope.clone());
        state.cloud.accounts.insert(
            scope.clone(),
            crate::state::MobileAccountInfo {
                scope: scope.clone(),
                display_name: "Lin".into(),
                email: "lin@example.com".into(),
                server_id: "official".into(),
                plan_label: String::new(),
                access: AccountAccess::Active,
            },
        );
        state.discussion.comments_supported = true;

        let target = CommentTarget {
            workspace_id: ws_id,
            doc_id: "doc-arch".into(),
        };
        let author = Some(CommentAuthor {
            id: "author-1".into(),
            name: "Lin".into(),
            avatar_url: None,
        });
        let make_thread = |id: &str, reply_id: &str, resolved: bool| Comment {
            entry: CommentEntry {
                id: id.into(),
                author: author.clone(),
                content: comment_body("Root body", None, CommentDocMode::Page),
                created_at_ms: 1_000,
                updated_at_ms: 1_000,
            },
            resolved,
            replies: vec![Reply {
                entry: CommentEntry {
                    id: reply_id.into(),
                    author: author.clone(),
                    content: comment_body("Reply body", None, CommentDocMode::Page),
                    created_at_ms: 2_000,
                    updated_at_ms: 2_000,
                },
                comment_id: id.into(),
            }],
        };

        let comments = &mut state.discussion.comments;
        comments.session.open(scope.clone(), target.clone());
        comments
            .permissions
            .set(scope, target, None, CommentPermissionsState::Unsupported);
        comments.loaded = true;
        comments.rows.threads = vec![
            make_thread("t-open", "r-open", false),
            make_thread("t-resolved", "r-resolved", true),
        ];

        assert!(comments.editable(("t-open", None)));
        assert!(comments.editable(("r-open", Some("t-open"))));
        assert!(!comments.editable(("t-resolved", None)));
        assert!(!comments.editable(("r-resolved", Some("t-resolved"))));
        assert!(comments.owns(("t-resolved", None)));
        assert!(comments.owns(("r-resolved", Some("t-resolved"))));

        state.open_sheet_from(MobileSheet::Comments, Some("mobile.page.more_btn"), 0.0);
        state.settle_animations(500.0);

        // Open filter: edit nodes present for root and reply.
        state.discussion.comments.filter = CommentFilter::Open;
        let open_tree = build_accessibility_tree(&mut state, 390.0, 844.0);
        assert!(
            open_tree
                .nodes
                .contains_key("mobile.sheet.comments.thread.0.edit")
        );
        assert!(
            open_tree
                .nodes
                .contains_key("mobile.sheet.comments.thread.0.reply.0.edit")
        );

        // Resolved filter: edit nodes absent for both root and reply, delete & reopen remain.
        state.discussion.comments.filter = CommentFilter::Resolved;
        let resolved_tree = build_accessibility_tree(&mut state, 390.0, 844.0);
        assert!(
            !resolved_tree
                .nodes
                .contains_key("mobile.sheet.comments.thread.0.edit")
        );
        assert!(
            !resolved_tree
                .nodes
                .contains_key("mobile.sheet.comments.thread.0.reply.0.edit")
        );
        assert!(
            resolved_tree
                .nodes
                .contains_key("mobile.sheet.comments.thread.0.delete")
        );
        assert!(
            resolved_tree
                .nodes
                .contains_key("mobile.sheet.comments.thread.0.reply.0.delete")
        );
        assert!(
            resolved_tree
                .nodes
                .contains_key("mobile.sheet.comments.thread.0.resolve")
        );

        // Action layer: resolved root/reply edit rejected; open root/reply edit accepted.
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            register_mobile_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| MobileShellView::new(state, cx))
            })
            .unwrap()
        });
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    assert!(
                        !view.perform_comments_a11y_action(
                            "mobile.sheet.comments.thread.0.edit",
                            cx,
                        )
                    );
                    assert!(!view.perform_comments_a11y_action(
                        "mobile.sheet.comments.thread.0.reply.0.edit",
                        cx,
                    ));
                    assert_eq!(
                        view.state.discussion.comments.composer,
                        CommentComposer::default()
                    );

                    view.state.discussion.comments.filter = CommentFilter::Open;
                    assert!(
                        view.perform_comments_a11y_action(
                            "mobile.sheet.comments.thread.0.edit",
                            cx,
                        )
                    );
                    assert!(matches!(
                        &view.state.discussion.comments.composer,
                        CommentComposer::Edit { id, parent: None, .. } if id == "t-open"
                    ));
                })
                .unwrap();
        });
    }

    #[test]
    fn comment_permissions_uses_workspace_owner_scope_across_multiple_accounts() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-02");
        let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
        let scope_a = AccountScope {
            origin: origin.clone(),
            user_id: "account-a".into(),
        };
        let scope_b = AccountScope {
            origin,
            user_id: "account-b".into(),
        };
        let ws_id = state.active_workspace_id().to_owned();
        // Active account is A, while the active cloud workspace belongs to account B.
        state.active_workspace_mut().scope.account_id = "account-b".into();
        state.active_workspace_mut().scope.server_endpoint = "https://app.affine.pro".into();
        state.active_workspace_mut().summary.is_cloud = true;
        state.cloud.active_account = Some(scope_a.clone());
        for (scope, email) in [
            (scope_a.clone(), "a@example.com"),
            (scope_b.clone(), "b@example.com"),
        ] {
            state.cloud.accounts.insert(
                scope.clone(),
                crate::state::MobileAccountInfo {
                    scope,
                    display_name: "Member".into(),
                    email: email.into(),
                    server_id: "official".into(),
                    plan_label: String::new(),
                    access: AccountAccess::Active,
                },
            );
        }
        state.discussion.comments_supported = true;

        let target = CommentTarget {
            workspace_id: ws_id,
            doc_id: "doc-arch".into(),
        };
        let read_only = DocCommentPermissions {
            can_read: true,
            can_create: false,
            can_moderate: false,
            can_update_doc: false,
        };
        state.discussion.comments.permissions.set(
            scope_a,
            target.clone(),
            None,
            CommentPermissionsState::Resolved(DocCommentPermissions::ALL),
        );
        state.discussion.comments.permissions.set(
            scope_b,
            target,
            None,
            CommentPermissionsState::Resolved(read_only),
        );

        assert_eq!(state.comment_permissions("doc-arch"), read_only);
        assert!(!state.comments_writable("doc-arch"));
    }
}
