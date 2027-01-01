use affine_client::remote::{
    Comment, CommentEntry, DocCommentPermissions, comment_quote, comment_text,
};
use affine_i18n::Key;
use ui::{
    Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use ui_i18n::Locale;

use super::{
    ROOT,
    actions::{Actions, action_group},
    authored_by, button, display_time, involves_user,
};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView, cloud::comments::CommentAction,
};
use ui_kit::LogicalStyled as _;

#[allow(clippy::too_many_arguments)]
pub(super) fn thread(
    comment: &Comment,
    user: Option<&str>,
    mine: Option<&str>,
    perms: DocCommentPermissions,
    busy: bool,
    focused: Option<&str>,
    pending_delete: Option<&(String, Option<String>)>,
    delete_focus: &FocusHandle,
    shell: &Entity<DesktopShellView>,
    direction: ui::Direction,
    locale: Locale,
    palette: DesktopPalette,
) -> impl IntoElement {
    let thread_id = &comment.entry.id;
    let thread_key = ui::hash(thread_id);
    let focus = Some(thread_id.as_str()) == focused;
    let mut card = div()
        .id(("desktop.comments.card", thread_key))
        .group(action_group(thread_id, None))
        .snapshot(
            ui::snap_id!("desktop.comments.thread.{thread_id}"),
            Some(ui::snap_id!("{ROOT}")),
        )
        .snapshot_focused(focus)
        .relative()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_canvas)
        .when(focus, |card| {
            card.border_color(palette.accent).bg(palette.accent_soft)
        });
    let controls = |entry: &CommentEntry, parent: Option<&str>| {
        Actions::new(
            entry,
            parent,
            comment.resolved,
            (perms, busy),
            user,
            delete_focus,
            shell,
            locale,
            palette,
        )
    };
    let quote = comment_quote(&comment.entry.content);
    if let Some(quote) = quote {
        let id = thread_id.clone();
        let action_shell = shell.clone();
        card = card.child(
            div()
                .id(("comments-anchor", thread_key))
                .snapshot(
                    ui::snap_id!("desktop.comments.anchor.{thread_id}"),
                    Some(ui::snap_id!("{ROOT}")),
                )
                .w_full()
                .min_w_0()
                .border_start_1(direction)
                .border_color(palette.accent)
                .ps(px(8.0), direction)
                .pe(px(if perms.can_resolve() { 56.0 } else { 24.0 }), direction)
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .cursor_pointer()
                .child(quote.to_owned())
                .on_click(move |_, _, app| {
                    action_shell.update(app, |shell, cx| shell.reveal_comment(&id, cx))
                }),
        );
    }
    card = card.child(entry(
        &comment.entry,
        None,
        None,
        quote.is_none().then(|| action_group(thread_id, None)),
        pending_delete,
        delete_focus,
        shell,
        locale,
        palette,
    ));
    for reply in comment
        .replies
        .iter()
        .filter(|reply| mine.is_none_or(|user| involves_user(&reply.entry, user)))
    {
        let reply_owned = user.is_some_and(|user| authored_by(&reply.entry, user));
        let reply_has_actions = perms.can_create_comment() || perms.can_delete(reply_owned);
        card = card.child(
            div()
                .border_start_1(direction)
                .border_color(palette.border)
                .ps(px(8.0), direction)
                .child(entry(
                    &reply.entry,
                    Some(thread_id),
                    Some(controls(&reply.entry, Some(thread_id))),
                    reply_has_actions.then(|| action_group(&reply.entry.id, Some(thread_id))),
                    pending_delete,
                    delete_focus,
                    shell,
                    locale,
                    palette,
                )),
        );
    }
    card.child(action_overlay(controls(&comment.entry, None), 10.0))
}

fn action_overlay(actions: Actions, inset: f32) -> ui::Div {
    let mut overlay = div().absolute().inset_0().p(px(inset)).flex().items_start();
    overlay.style().justify_content = Some(ui::JustifyContent::FlexEnd);
    overlay.child(ui::ViewElement::new(actions))
}

#[allow(clippy::too_many_arguments)]
fn entry(
    entry: &CommentEntry,
    parent: Option<&str>,
    actions: Option<Actions>,
    time_hover_group: Option<ui::SharedString>,
    pending_delete: Option<&(String, Option<String>)>,
    delete_focus: &FocusHandle,
    shell: &Entity<DesktopShellView>,
    locale: Locale,
    palette: DesktopPalette,
) -> impl IntoElement {
    let author = entry.author.as_ref();
    let entry_key = ui::hash(&(&entry.id, parent));
    let name = author
        .map_or(Key::CollabDiscussionUnknownUser.t(locale), |user| {
            user.name.as_str()
        })
        .to_owned();
    let time = display_time(Some(entry.created_at_ms));
    let metadata = div()
        .flex()
        .justify_between()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.comments.time.{}", entry.id),
                    Some(ui::snap_id!("{ROOT}")),
                )
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .when_some(time_hover_group, |time, group| {
                    time.group_hover(group, |style| style.invisible())
                })
                .child(time),
        );
    let mut row = div()
        .id(("comments-entry", entry_key))
        .when(parent.is_some(), |row| {
            row.group(action_group(&entry.id, parent))
        })
        .relative()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .min_w_0()
        .snapshot(
            ui::snap_id!("desktop.comments.entry.{}", entry.id),
            Some(ui::snap_id!("{ROOT}")),
        )
        .child(metadata)
        .child(
            div()
                .text_size(px(13.0))
                .child(comment_text(&entry.content)),
        );
    if pending_delete.is_some_and(|(id, p)| id == &entry.id && p.as_deref() == parent) {
        let delete = CommentAction::Delete {
            id: entry.id.clone(),
            parent: parent.map(str::to_owned),
        };
        let confirm_shell = shell.clone();
        let cancel_shell = shell.clone();
        let esc_shell = shell.clone();
        row = row.child(
            div()
                .id(("comments-delete-bar", entry_key))
                .snapshot(
                    ui::snap_id!("desktop.comments.delete.bar.{}", entry.id),
                    Some(ui::snap_id!("{ROOT}")),
                )
                .track_focus(delete_focus)
                .on_key_down(move |event: &KeyDownEvent, window, app| {
                    if event.keystroke.key == "escape" {
                        esc_shell.update(app, |shell, cx| {
                            if shell.cloud.comments.pending_delete.take().is_some() {
                                cx.notify();
                            }
                        });
                        window.prevent_default();
                        app.stop_propagation();
                    }
                })
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(Key::CollabDiscussionDeleteConfirmPrompt.t(locale)),
                )
                .child(
                    button(
                        ("comments-delete-confirm", entry_key),
                        Key::CollabDiscussionDelete.t(locale),
                        palette,
                        true,
                    )
                    .snapshot(
                        ui::snap_id!("desktop.comments.delete.confirm.{}", entry.id),
                        Some(ui::snap_id!("{ROOT}")),
                    )
                    .text_color(palette.danger)
                    .on_click(move |_, _, app| {
                        confirm_shell.update(app, |shell, cx| {
                            shell.cloud.comments.pending_delete = None;
                            shell.run_comment_action(delete.clone(), None, cx);
                        })
                    }),
                )
                .child(
                    button(
                        ("comments-delete-cancel", entry_key),
                        Key::CollabDiscussionCancel.t(locale),
                        palette,
                        true,
                    )
                    .snapshot(
                        ui::snap_id!("desktop.comments.delete.cancel.{}", entry.id),
                        Some(ui::snap_id!("{ROOT}")),
                    )
                    .on_click(move |_, _, app| {
                        cancel_shell.update(app, |shell, cx| {
                            shell.cloud.comments.pending_delete = None;
                            cx.notify();
                        })
                    }),
                ),
        );
    }
    row.children(actions.map(|actions| action_overlay(actions, 0.0)))
}
