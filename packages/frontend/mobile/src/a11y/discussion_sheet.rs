//! Accessibility nodes of the `Comments` and `Notifications` sheets. The IDs match the controls
//! that `MobileShellView::perform_collab_a11y_action` activates.

use affine_client::{
    AccessibilityRole,
    remote::{CommentDraftTarget, comment_text},
};

use crate::{
    state::{
        CommentComposer, CommentFilter, CommentRef, MobileAppState, MobileSheet,
        NotificationEmptyStatus,
    },
    strings::MobileStrings,
};

type Row = (String, String, bool, f32);

fn row(id: impl Into<String>, name: impl Into<String>, selected: bool) -> Row {
    (id.into(), name.into(), selected, 44.0)
}

pub(super) fn append_discussion_sheet_a11y_nodes(
    state: &MobileAppState,
    strings: &MobileStrings,
    intro_nodes: &mut Vec<(String, AccessibilityRole, String, f32)>,
    cols: &mut Vec<Vec<Row>>,
) -> Vec<String> {
    let d = strings.discussion;
    let mut rows = Vec::new();
    let mut disabled = Vec::new();
    match state.active_sheet {
        MobileSheet::Comments => {
            const ROOT: &str = "mobile.sheet.comments";
            let panel = &state.discussion.comments;
            let writable = state.comment_field_shown();
            rows.push(row(
                format!("{ROOT}.filter.open"),
                d.filter_open,
                panel.filter == CommentFilter::Open,
            ));
            rows.push(row(
                format!("{ROOT}.filter.resolved"),
                d.filter_resolved,
                panel.filter == CommentFilter::Resolved,
            ));
            for (idx, thread) in panel.visible_threads().enumerate() {
                let id = format!("{ROOT}.thread.{idx}");
                let author = thread
                    .entry
                    .author
                    .as_ref()
                    .map_or(strings.collab.unknown_editor, |a| a.name.as_str());
                rows.push(row(
                    id.clone(),
                    format!("{author}: {}", comment_text(&thread.entry.content)),
                    panel.focused.as_deref() == Some(thread.entry.id.as_str()),
                ));
                let root: CommentRef = (thread.entry.id.clone(), None);
                for (ridx, reply) in thread.replies.iter().enumerate() {
                    let rid = format!("{id}.reply.{ridx}");
                    let entry = (reply.entry.id.as_str(), Some(thread.entry.id.as_str()));
                    if writable && panel.editable(entry) {
                        rows.push(row(format!("{rid}.edit"), d.edit, false));
                    }
                    if writable && panel.owns(entry) {
                        rows.push(row(format!("{rid}.delete"), d.delete, false));
                    }
                    let reply_ref: CommentRef =
                        (reply.entry.id.clone(), Some(thread.entry.id.clone()));
                    if panel.confirm_delete.as_ref() == Some(&reply_ref) {
                        push_confirm(&mut rows, d.delete_reply_confirm, strings);
                    }
                }
                if !writable {
                    continue;
                }
                if !thread.resolved {
                    rows.push(row(format!("{id}.reply"), d.reply, false));
                }
                let resolve = if thread.resolved { d.reopen } else { d.resolve };
                rows.push(row(format!("{id}.resolve"), resolve, false));
                if panel.editable((root.0.as_str(), None)) {
                    rows.push(row(format!("{id}.edit"), d.edit, false));
                }
                if panel.owns((root.0.as_str(), None)) {
                    rows.push(row(format!("{id}.delete"), d.delete, false));
                }
                if panel.confirm_delete.as_ref() == Some(&root) {
                    push_confirm(&mut rows, d.delete_comment_confirm, strings);
                }
            }
            if !panel.loaded && panel.message.is_some() {
                rows.push(row(format!("{ROOT}.retry"), d.retry, false));
            }
            if panel.has_more() {
                rows.push(row(
                    format!("{ROOT}.load_more"),
                    strings.collab.load_more,
                    false,
                ));
            }
            if writable {
                let placeholder = match &panel.composer {
                    CommentComposer::New(CommentDraftTarget::Reply(_)) => d.reply_placeholder,
                    _ => d.comment_placeholder,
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
                        strings.cancel_label,
                        false,
                    ));
                }
                let send = match panel.composer {
                    CommentComposer::Edit { .. } => d.save,
                    CommentComposer::New(_) => d.send,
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
                    d.notifications_sign_in,
                    false,
                ));
                cols.push(rows);
                return disabled;
            }
            if !inbox.available() {
                intro_nodes.push((
                    format!("{ROOT}.status"),
                    AccessibilityRole::Status,
                    NotificationEmptyStatus::Unavailable.label(strings).into(),
                    36.0,
                ));
                return disabled;
            }
            if inbox.unread() > 0 || inbox.may_have_more_unread() {
                rows.push(row(
                    format!("{ROOT}.more"),
                    d.notifications_menu,
                    inbox.menu_open,
                ));
                if inbox.menu_open {
                    rows.push(row(
                        format!("{ROOT}.read_all"),
                        d.delete_all_notifications,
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
                let title = d.kind_title(&entry.kind);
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
                rows.push(row(format!("{ROOT}.read.{idx}"), d.delete, false));
            }
            if let Some(status) = inbox.empty_status() {
                intro_nodes.push((
                    format!("{ROOT}.status"),
                    AccessibilityRole::Status,
                    status.label(strings).into(),
                    36.0,
                ));
            }
            if inbox.shows_load_more() {
                rows.push(row(
                    format!("{ROOT}.load_more"),
                    strings.collab.load_more,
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

fn push_confirm(rows: &mut Vec<Row>, question: &str, strings: &MobileStrings) {
    rows.push(row(
        "mobile.sheet.comments.delete_cancel",
        format!("{question} {}", strings.cancel_label),
        false,
    ));
    rows.push(row(
        "mobile.sheet.comments.delete_confirm",
        format!("{question} {}", strings.discussion.delete),
        false,
    ));
}
