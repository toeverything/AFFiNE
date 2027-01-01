//! Accessibility nodes of the `Comments` and `Notifications` sheets. The IDs match the controls
//! that `MobileShellView::perform_collab_a11y_action` activates.

use affine_client::{
    AccessibilityRole,
    remote::{CommentDraftTarget, comment_text},
};
use affine_i18n::Key;
use ui_i18n::Locale;

use crate::locale_format;
use crate::state::{
    CommentComposer, CommentFilter, CommentRef, MobileAppState, MobileSheet,
    NotificationEmptyStatus,
};

type Row = (String, String, bool, f32);

fn row(id: impl Into<String>, name: impl Into<String>, selected: bool) -> Row {
    (id.into(), name.into(), selected, 44.0)
}

pub(super) fn append_discussion_sheet_a11y_nodes(
    state: &MobileAppState,
    locale: Locale,
    intro_nodes: &mut Vec<(String, AccessibilityRole, String, f32)>,
    cols: &mut Vec<Vec<Row>>,
) -> Vec<String> {
    let mut rows = Vec::new();
    let mut disabled = Vec::new();
    match state.active_sheet {
        MobileSheet::Comments => {
            const ROOT: &str = "mobile.sheet.comments";
            let panel = &state.discussion.comments;
            let perms = state.active_comment_permissions();
            rows.push(row(
                format!("{ROOT}.filter.open"),
                Key::MobileDiscussionFilterOpen.t(locale),
                panel.filter == CommentFilter::Open,
            ));
            rows.push(row(
                format!("{ROOT}.filter.resolved"),
                Key::MobileDiscussionFilterResolved.t(locale),
                panel.filter == CommentFilter::Resolved,
            ));
            for (idx, thread) in panel.visible_threads().enumerate() {
                let id = format!("{ROOT}.thread.{idx}");
                let author = thread
                    .entry
                    .author
                    .as_ref()
                    .map_or(Key::MobileCollabUnknownEditor.t(locale), |a| {
                        a.name.as_str()
                    });
                rows.push(row(
                    id.clone(),
                    format!("{author}: {}", comment_text(&thread.entry.content)),
                    panel.focused.as_deref() == Some(thread.entry.id.as_str()),
                ));
                let root: CommentRef = (thread.entry.id.clone(), None);
                for (ridx, reply) in thread.replies.iter().enumerate() {
                    let rid = format!("{id}.reply.{ridx}");
                    let entry = (reply.entry.id.as_str(), Some(thread.entry.id.as_str()));
                    if panel.can_edit(perms, entry) {
                        rows.push(row(
                            format!("{rid}.edit"),
                            Key::MobileDiscussionEdit.t(locale),
                            false,
                        ));
                    }
                    if panel.can_delete(perms, entry) {
                        rows.push(row(
                            format!("{rid}.delete"),
                            Key::MobileDiscussionDelete.t(locale),
                            false,
                        ));
                    }
                    let reply_ref: CommentRef =
                        (reply.entry.id.clone(), Some(thread.entry.id.clone()));
                    if panel.can_delete(perms, entry)
                        && panel.confirm_delete.as_ref() == Some(&reply_ref)
                    {
                        push_confirm(
                            &mut rows,
                            Key::MobileDiscussionDeleteReplyConfirm.t(locale),
                            locale,
                        );
                    }
                }
                if perms.can_create_comment() && !thread.resolved {
                    rows.push(row(
                        format!("{id}.reply"),
                        Key::MobileDiscussionReply.t(locale),
                        false,
                    ));
                }
                if perms.can_resolve() {
                    let resolve = if thread.resolved {
                        Key::MobileDiscussionReopen.t(locale)
                    } else {
                        Key::MobileDiscussionResolve.t(locale)
                    };
                    rows.push(row(format!("{id}.resolve"), resolve, false));
                }
                if panel.can_edit(perms, (root.0.as_str(), None)) {
                    rows.push(row(
                        format!("{id}.edit"),
                        Key::MobileDiscussionEdit.t(locale),
                        false,
                    ));
                }
                if panel.can_delete(perms, (root.0.as_str(), None)) {
                    rows.push(row(
                        format!("{id}.delete"),
                        Key::MobileDiscussionDelete.t(locale),
                        false,
                    ));
                }
                if panel.can_delete(perms, (root.0.as_str(), None))
                    && panel.confirm_delete.as_ref() == Some(&root)
                {
                    push_confirm(
                        &mut rows,
                        Key::MobileDiscussionDeleteCommentConfirm.t(locale),
                        locale,
                    );
                }
            }
            if !panel.loaded && panel.message.is_some() {
                rows.push(row(
                    format!("{ROOT}.retry"),
                    Key::MobileDiscussionRetry.t(locale),
                    false,
                ));
            }
            if panel.has_more() {
                rows.push(row(
                    format!("{ROOT}.load_more"),
                    Key::MobileCollabLoadMore.t(locale),
                    false,
                ));
            }
            if perms.can_create_comment() {
                let placeholder = match &panel.composer {
                    CommentComposer::New(CommentDraftTarget::Reply(_)) => {
                        Key::MobileDiscussionReplyPlaceholder.t(locale)
                    }
                    _ => Key::MobileDiscussionCommentPlaceholder.t(locale),
                };
                intro_nodes.push((
                    format!("{ROOT}.field"),
                    AccessibilityRole::TextField,
                    placeholder.into(),
                    44.0,
                ));
                if panel.composer != CommentComposer::default() || panel.quote().is_some() {
                    rows.push(row(
                        format!("{ROOT}.composer_cancel"),
                        Key::MobileShellCancelLabel.t(locale),
                        false,
                    ));
                }
                let send = match panel.composer {
                    CommentComposer::Edit { .. } => Key::MobileDiscussionSave.t(locale),
                    CommentComposer::New(_) => Key::MobileDiscussionSend.t(locale),
                };
                rows.push(row(format!("{ROOT}.send"), send, false));
                if state.discussion.comment_field.text.trim().is_empty() {
                    disabled.push(format!("{ROOT}.send"));
                }
            }
            if panel.busy {
                disabled.extend(
                    rows.iter()
                        .map(|(id, ..)| id.clone())
                        .filter(|id| !id.contains(".filter.")),
                );
            }
        }
        MobileSheet::Notifications => {
            const ROOT: &str = "mobile.sheet.notifications";
            let inbox = &state.discussion.inbox;
            if inbox.scope().is_none() {
                rows.push(row(
                    crate::views::NOTIFICATIONS_SIGN_IN_ID,
                    Key::MobileDiscussionNotificationsSignIn.t(locale),
                    false,
                ));
                cols.push(rows);
                return disabled;
            }
            if !inbox.available() {
                intro_nodes.push((
                    format!("{ROOT}.status"),
                    AccessibilityRole::Status,
                    NotificationEmptyStatus::Unavailable.label(locale).into(),
                    36.0,
                ));
                return disabled;
            }
            if inbox.unread() > 0 || inbox.may_have_more_unread() {
                rows.push(row(
                    format!("{ROOT}.more"),
                    Key::MobileDiscussionNotificationsMenu.t(locale),
                    inbox.menu_open,
                ));
                if inbox.menu_open {
                    rows.push(row(
                        format!("{ROOT}.read_all"),
                        Key::MobileDiscussionDeleteAllNotifications.t(locale),
                        false,
                    ));
                }
            }
            if let Some(message) = &inbox.message {
                intro_nodes.push((
                    format!("{ROOT}.message"),
                    AccessibilityRole::Status,
                    message.text.clone(),
                    36.0,
                ));
            }
            for (idx, entry) in inbox.entries.iter().enumerate().filter(|(_, e)| !e.read) {
                let title = locale_format::notification_kind_title(locale, &entry.kind);
                let subject = entry
                    .target
                    .doc_title
                    .as_deref()
                    .or(entry.target.workspace_name.as_deref())
                    .unwrap_or_default();
                rows.push(row(
                    format!("{ROOT}.entry.{idx}"),
                    format!("{title} {subject}").trim().to_owned(),
                    false,
                ));
                rows.push(row(
                    format!("{ROOT}.read.{idx}"),
                    Key::MobileDiscussionDelete.t(locale),
                    false,
                ));
            }
            if let Some(status) = inbox.empty_status() {
                intro_nodes.push((
                    format!("{ROOT}.status"),
                    AccessibilityRole::Status,
                    status.label(locale).into(),
                    36.0,
                ));
            }
            if inbox.shows_load_more() {
                rows.push(row(
                    format!("{ROOT}.load_more"),
                    Key::MobileCollabLoadMore.t(locale),
                    false,
                ));
            }
            if inbox.busy {
                disabled.extend(rows.iter().map(|(id, ..)| id.clone()));
            }
        }
        _ => return disabled,
    }
    cols.push(rows);
    disabled
}

fn push_confirm(rows: &mut Vec<Row>, question: &str, locale: Locale) {
    rows.push(row(
        "mobile.sheet.comments.delete_cancel",
        format!("{question} {}", Key::MobileShellCancelLabel.t(locale)),
        false,
    ));
    rows.push(row(
        "mobile.sheet.comments.delete_confirm",
        format!("{question} {}", Key::MobileDiscussionDelete.t(locale)),
        false,
    ));
}
