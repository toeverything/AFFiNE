//! `Comments` sheet of a cloud document: open and resolved threads with their replies, a
//! comment field for new comments, replies, and edits, and an inline confirmation before a
//! delete. A tap on a thread shows its commented text in the page. Each control shows only
//! when the signed-in account may use it.

use affine_client::remote::{
    Comment, CommentAuthor, CommentDraftTarget, CommentEntry, DocCommentPermissions, comment_quote,
    comment_text,
};
use affine_i18n::Key;
use ui::{
    Context, Direction, FocusHandle, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, Window, div, px,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;

use crate::state::{
    CLOUD_FIELD_TEXT_SIZE, CommentComposer, CommentFilter, CommentsPanel, MobileAppState,
    SignInField, avatar_initials,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    collab_widgets::{
        ButtonKind, Segment, avatar, badge, button, card, cell, column, message_line, note,
        segmented, tappable,
    },
    field_text::LineText,
    format_local_ms, row_dir,
    sign_in_sheet::{CloudFieldSpec, render_cloud_field},
};

const ROOT: &str = "mobile.sheet.comments";

/// What a row of a thread may offer to the signed-in account.
struct Rights {
    perms: DocCommentPermissions,
    accepts_input: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_comments_content(
    state: &MobileAppState,
    accepts_input: bool,
    (text_focus, focused): (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let panel = &state.discussion.comments;
    let rights = Rights {
        perms: state.active_comment_permissions(),
        accepts_input: accepts_input && !panel.busy,
    };
    let open_count = panel.rows.threads.iter().filter(|t| !t.resolved).count();
    let resolved_count = panel.rows.threads.len() - open_count;
    let open_label = format!(
        "{} · {open_count}",
        Key::MobileDiscussionFilterOpen.t(locale)
    );
    let resolved_label = format!(
        "{} · {resolved_count}",
        Key::MobileDiscussionFilterResolved.t(locale)
    );
    let mut body = column().child(segmented(
        vec![
            Segment {
                id: format!("{ROOT}.filter.open"),
                label: &open_label,
                selected: panel.filter == CommentFilter::Open,
            },
            Segment {
                id: format!("{ROOT}.filter.resolved"),
                label: &resolved_label,
                selected: panel.filter == CommentFilter::Resolved,
            },
        ],
        accepts_input,
        palette,
        dir,
        a11y_bounds,
        cx,
    ));
    if let Some(message) = &panel.message {
        body = body.child(message_line(
            "mobile.sheet.comments.message",
            message,
            palette,
            dir,
            a11y_bounds,
        ));
    }
    // The field stays above the threads, so the keyboard never covers it.
    if rights.perms.can_create_comment() {
        body = body.child(composer(
            state,
            accepts_input,
            (text_focus, focused),
            palette,
            dir,
            locale,
            a11y_bounds,
            window,
            cx,
        ));
    }
    let mut shown = 0;
    for (idx, thread) in panel.visible_threads().enumerate() {
        shown += 1;
        body = body.child(thread_card(
            panel,
            idx,
            thread,
            &rights,
            state.utc_offset_minutes,
            palette,
            dir,
            locale,
            a11y_bounds,
            cx,
        ));
    }
    // A first page that failed offers its retry in place of the loading note.
    if !panel.loaded && panel.message.is_some() {
        body = body.child(button(
            "mobile.sheet.comments.retry",
            Key::MobileDiscussionRetry.t(locale),
            ButtonKind::Secondary,
            panel.busy,
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    } else if shown == 0 {
        let text = if !panel.loaded {
            Key::MobileCollabReaderLoading.t(locale)
        } else if panel.filter == CommentFilter::Open {
            Key::MobileDiscussionCommentsEmpty.t(locale)
        } else {
            Key::MobileDiscussionResolvedEmpty.t(locale)
        };
        body = body.child(div().w_full().py(px(16.0)).child(note(text, palette, dir)));
    }
    if panel.has_more() {
        body = body.child(button(
            "mobile.sheet.comments.load_more",
            Key::MobileCollabLoadMore.t(locale),
            ButtonKind::Secondary,
            panel.busy,
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    }
    body.into_any_element()
}

fn author_name(author: Option<&CommentAuthor>, locale: Locale) -> &str {
    author
        .map(|author| author.name.as_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(Key::MobileCollabUnknownEditor.t(locale))
}

/// The avatar, name, time, and text of a comment or a reply.
fn entry_block(
    entry: &CommentEntry,
    row_id: &str,
    quote: Option<&str>,
    utc_offset_minutes: i32,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
) -> ui::Div {
    let name = author_name(entry.author.as_ref(), locale);
    let updated = SharedString::from(format_local_ms(entry.updated_at_ms, utc_offset_minutes));
    let mut text = column().gap(px(4.0)).flex_1().min_w(px(0.0)).child(
        row_dir(dir)
            .w_full()
            .gap(px(6.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(14.0))
                    .font_weight(ui::FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(name.to_owned()),
            )
            .child(
                div()
                    .flex_shrink(0.0)
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .snapshot(ui::snap_id!("{row_id}.updated"), None)
                    .snapshot_text(updated.as_str())
                    .child(updated),
            ),
    );
    if let Some(quote) = quote {
        text = text.child(
            div()
                .w_full()
                .ps(px(8.0), dir)
                .border_s(px(2.0), dir)
                .border_color(palette.border)
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .truncate()
                .align_start_for(dir)
                .child(quote.to_owned()),
        );
    }
    text = text.child(
        div()
            .w_full()
            .text_size(px(14.0))
            .text_color(palette.text_primary)
            .align_start_for(dir)
            .child(comment_text(&entry.content)),
    );
    row_dir(dir)
        .w_full()
        .items_start()
        .gap(px(10.0))
        .child(avatar(&avatar_initials(name), palette))
        .child(text)
}

/// A small text control of a thread row.
#[allow(clippy::too_many_arguments)]
fn chip(
    id: impl Into<SharedString>,
    label: &str,
    danger: bool,
    accepts_input: bool,
    palette: MobilePalette,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let el = div()
        .h(px(32.0))
        .px(px(10.0))
        .flex_shrink(0.0)
        .rounded(px(8.0))
        .flex()
        .items_center()
        .text_size(px(13.0))
        .font_weight(ui::FontWeight::MEDIUM)
        .text_color(if danger {
            palette.danger
        } else {
            palette.text_secondary
        })
        .child(label.to_owned());
    tappable(el, id, accepts_input, a11y_bounds, cx)
}

/// The inline confirmation of a delete: `Cancel` and `Delete` below the question.
fn confirm_row(
    question: &str,
    rights: &Rights,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    column()
        .gap(px(8.0))
        .p(px(10.0))
        .rounded(px(12.0))
        .bg(palette.danger_soft)
        .child(
            div()
                .w_full()
                .text_size(px(13.0))
                .text_color(palette.danger)
                .align_start_for(dir)
                .child(question.to_owned()),
        )
        .child(
            row_dir(dir)
                .w_full()
                .gap(px(8.0))
                .child(cell(button(
                    "mobile.sheet.comments.delete_cancel",
                    Key::MobileShellCancelLabel.t(locale),
                    ButtonKind::Secondary,
                    false,
                    rights.accepts_input,
                    palette,
                    a11y_bounds,
                    cx,
                )))
                .child(cell(button(
                    "mobile.sheet.comments.delete_confirm",
                    Key::MobileDiscussionDelete.t(locale),
                    ButtonKind::Danger,
                    false,
                    rights.accepts_input,
                    palette,
                    a11y_bounds,
                    cx,
                ))),
        )
}

/// Whether the delete of `entry` waits for its confirmation.
fn confirms_delete(panel: &CommentsPanel, (id, parent): (&str, Option<&str>)) -> bool {
    panel
        .confirm_delete
        .as_ref()
        .is_some_and(|(confirm, thread)| confirm == id && thread.as_deref() == parent)
}

#[allow(clippy::too_many_arguments)]
fn thread_card(
    panel: &CommentsPanel,
    idx: usize,
    thread: &Comment,
    rights: &Rights,
    utc_offset_minutes: i32,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let id = SharedString::from(format!("{ROOT}.thread.{idx}"));
    let mut head = column().gap(px(6.0)).p(px(12.0)).child(entry_block(
        &thread.entry,
        &id,
        comment_quote(&thread.entry.content),
        utc_offset_minutes,
        palette,
        dir,
        locale,
    ));
    if thread.resolved {
        head = head.child(row_dir(dir).w_full().child(badge(
            Key::MobileDiscussionResolvedBadge.t(locale),
            palette.accent,
            palette.accent_soft,
        )));
    }
    let focused = panel.focused.as_deref() == Some(thread.entry.id.as_str());
    let mut card = card(palette).child(tappable(
        head,
        id.clone(),
        rights.accepts_input,
        a11y_bounds,
        cx,
    ));
    if focused {
        card = card.border_color(palette.accent);
    }
    for (ridx, reply) in thread.replies.iter().enumerate() {
        let rid = format!("{id}.reply.{ridx}");
        let entry = (reply.entry.id.as_str(), Some(thread.entry.id.as_str()));
        let mut row = column()
            .gap(px(4.0))
            .px(px(12.0))
            .py(px(8.0))
            .border_t(px(1.0))
            .border_color(palette.border)
            .child(entry_block(
                &reply.entry,
                &rid,
                None,
                utc_offset_minutes,
                palette,
                dir,
                locale,
            ));
        let mut controls = row_dir(dir).w_full().gap(px(4.0)).justify_end();
        let mut has_controls = false;
        if panel.can_edit(rights.perms, entry) {
            has_controls = true;
            controls = controls.child(chip(
                format!("{rid}.edit"),
                Key::MobileDiscussionEdit.t(locale),
                false,
                rights.accepts_input,
                palette,
                a11y_bounds,
                cx,
            ));
        }
        if panel.can_delete(rights.perms, entry) {
            has_controls = true;
            controls = controls.child(chip(
                format!("{rid}.delete"),
                Key::MobileDiscussionDelete.t(locale),
                true,
                rights.accepts_input,
                palette,
                a11y_bounds,
                cx,
            ));
        }
        if has_controls {
            row = row.child(controls);
        }
        if panel.can_delete(rights.perms, entry) && confirms_delete(panel, entry) {
            row = row.child(confirm_row(
                Key::MobileDiscussionDeleteReplyConfirm.t(locale),
                rights,
                palette,
                dir,
                locale,
                a11y_bounds,
                cx,
            ));
        }
        card = card.child(row);
    }
    let entry = (thread.entry.id.as_str(), None);
    let mut controls = row_dir(dir)
        .w_full()
        .gap(px(4.0))
        .px(px(6.0))
        .py(px(4.0))
        .border_t(px(1.0))
        .border_color(palette.border);
    let mut has_controls = false;
    if rights.perms.can_create_comment() && !thread.resolved {
        has_controls = true;
        controls = controls.child(chip(
            format!("{id}.reply"),
            Key::MobileDiscussionReply.t(locale),
            false,
            rights.accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    }
    if rights.perms.can_resolve() {
        has_controls = true;
        controls = controls.child(chip(
            format!("{id}.resolve"),
            if thread.resolved {
                Key::MobileDiscussionReopen.t(locale)
            } else {
                Key::MobileDiscussionResolve.t(locale)
            },
            false,
            rights.accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    }
    if panel.can_edit(rights.perms, entry) {
        has_controls = true;
        controls = controls.child(chip(
            format!("{id}.edit"),
            Key::MobileDiscussionEdit.t(locale),
            false,
            rights.accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    }
    if panel.can_delete(rights.perms, entry) {
        has_controls = true;
        controls = controls.child(chip(
            format!("{id}.delete"),
            Key::MobileDiscussionDelete.t(locale),
            true,
            rights.accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    }
    if has_controls {
        card = card.child(controls);
    }
    if panel.can_delete(rights.perms, entry) && confirms_delete(panel, entry) {
        card = card.child(div().p(px(8.0)).child(confirm_row(
            Key::MobileDiscussionDeleteCommentConfirm.t(locale),
            rights,
            palette,
            dir,
            locale,
            a11y_bounds,
            cx,
        )));
    }
    card
}

/// The comment field below the filter, with what it writes and its `Send` or `Save`.
#[allow(clippy::too_many_arguments)]
fn composer(
    state: &MobileAppState,
    accepts_input: bool,
    (text_focus, focused): (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let panel = &state.discussion.comments;
    let field = &state.discussion.comment_field;
    let (context, placeholder, send) = match &panel.composer {
        CommentComposer::New(CommentDraftTarget::Root) => (
            panel.quote().map(str::to_owned),
            Key::MobileDiscussionCommentPlaceholder.t(locale),
            Key::MobileDiscussionSend.t(locale),
        ),
        CommentComposer::New(CommentDraftTarget::Reply(thread)) => {
            let name = panel
                .thread(thread)
                .map(|t| author_name(t.entry.author.as_ref(), locale))
                .unwrap_or(Key::MobileCollabUnknownEditor.t(locale));
            (
                Some(affine_i18n::mobile_discussion_replying_to(locale, &name)),
                Key::MobileDiscussionReplyPlaceholder.t(locale),
                Key::MobileDiscussionSend.t(locale),
            )
        }
        CommentComposer::Edit { .. } => (
            Some(Key::MobileDiscussionEditing.t(locale).to_owned()),
            Key::MobileDiscussionCommentPlaceholder.t(locale),
            Key::MobileDiscussionSave.t(locale),
        ),
    };
    let mut body = column().gap(px(8.0));
    if let Some(context) = context {
        body = body.child(
            row_dir(dir)
                .w_full()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(palette.text_secondary)
                        .align_start_for(dir)
                        .child(context),
                )
                .child(chip(
                    "mobile.sheet.comments.composer_cancel",
                    Key::MobileShellCancelLabel.t(locale),
                    false,
                    accepts_input,
                    palette,
                    a11y_bounds,
                    cx,
                )),
        );
    }
    let input = render_cloud_field(
        CloudFieldSpec {
            id: "mobile.sheet.comments.field",
            which: SignInField::Email,
            placeholder,
            focused,
            line: LineText::from_field_state(field, CLOUD_FIELD_TEXT_SIZE, focused, false),
            scroll: field.scroll,
            scroll_slot: |s| &mut s.discussion.comment_field.scroll,
        },
        accepts_input,
        text_focus,
        palette,
        dir,
        a11y_bounds,
        window,
        cx,
    );
    let send = button(
        "mobile.sheet.comments.send",
        send,
        ButtonKind::Primary,
        panel.busy || field.text.trim().is_empty(),
        accepts_input,
        palette,
        a11y_bounds,
        cx,
    )
    .w(px(76.0));
    body.child(
        row_dir(dir)
            .w_full()
            .gap(px(8.0))
            .child(div().flex_1().min_w(px(0.0)).child(input))
            .child(send),
    )
}
