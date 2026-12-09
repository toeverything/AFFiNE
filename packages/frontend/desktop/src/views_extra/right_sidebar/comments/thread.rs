use std::rc::Rc;

use affine_client::remote::{
    Comment, CommentDraftTarget, CommentEntry, comment_plain_text, comment_quote, comment_text,
};
use affine_i18n::Key;
use ui::{
    Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use ui_i18n::Locale;

use super::{ROOT, authored_by, button, display_time};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView,
    cloud::comments::{CommentAction, Composer},
};

#[allow(clippy::too_many_arguments)]
pub(super) fn thread(
    comment: &Comment,
    user: Option<&str>,
    mine: Option<&str>,
    writable: bool,
    focused: Option<&str>,
    pending_delete: Option<&(String, Option<String>)>,
    delete_focus: &FocusHandle,
    shell: &Entity<DesktopShellView>,
    locale: Locale,
    palette: DesktopPalette,
) -> impl IntoElement {
    let thread_id = &comment.entry.id;
    let thread_key = ui::hash(thread_id);
    let focus = Some(thread_id.as_str()) == focused;
    let mut card = div()
        .snapshot(
            ui::snap_id!("desktop.comments.thread.{thread_id}"),
            Some(ROOT),
        )
        .snapshot_focused(focus)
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
    if let Some(quote) = comment_quote(&comment.entry.content) {
        let id = thread_id.clone();
        let action_shell = shell.clone();
        card = card.child(
            div()
                .id(("desktop.comments.anchor", thread_key))
                .snapshot(
                    ui::snap_id!("desktop.comments.anchor.{thread_id}"),
                    Some(ROOT),
                )
                .border_l_1()
                .border_color(palette.accent)
                .pl(px(8.0))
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
        user,
        writable,
        pending_delete,
        delete_focus,
        shell,
        locale,
        palette,
    ));
    for reply in comment
        .replies
        .iter()
        .filter(|reply| mine.is_none_or(|user| authored_by(&reply.entry, user)))
    {
        card = card.child(
            div()
                .border_l_1()
                .border_color(palette.border)
                .pl(px(8.0))
                .child(entry(
                    &reply.entry,
                    Some(thread_id),
                    user,
                    writable,
                    pending_delete,
                    delete_focus,
                    shell,
                    locale,
                    palette,
                )),
        );
    }
    if writable {
        let resolved = comment.resolved;
        let action_id: Rc<str> = Rc::from(thread_id.as_str());
        let resolve_shell = shell.clone();
        let resolve_id = Rc::clone(&action_id);
        card = card.child(
            div()
                .flex()
                .gap(px(4.0))
                .child(
                    button(
                        ("desktop.comments.reply", thread_key),
                        Key::CollabDiscussionReply.t(locale),
                        palette,
                        !resolved,
                    )
                    .when(!resolved, |button| {
                        let reply_shell = shell.clone();
                        button.on_click(move |_, _, app| {
                            reply_shell.update(app, |shell, cx| {
                                shell.open_comment_composer(
                                    Composer::New(CommentDraftTarget::Reply(
                                        action_id.as_ref().to_owned(),
                                    )),
                                    cx,
                                );
                            })
                        })
                    }),
                )
                .child(
                    button(
                        ("desktop.comments.resolve", thread_key),
                        if resolved {
                            Key::CollabDiscussionUnresolve.t(locale)
                        } else {
                            Key::CollabDiscussionResolve.t(locale)
                        },
                        palette,
                        true,
                    )
                    .snapshot(
                        ui::snap_id!("desktop.comments.resolve.{thread_id}"),
                        Some(ROOT),
                    )
                    .on_click(move |_, _, app| {
                        resolve_shell.update(app, |shell, cx| {
                            shell.run_comment_action(
                                CommentAction::Resolve(resolve_id.as_ref().to_owned(), !resolved),
                                None,
                                cx,
                            );
                        })
                    }),
                ),
        );
    }
    card
}

#[allow(clippy::too_many_arguments)]
fn entry(
    entry: &CommentEntry,
    parent: Option<&str>,
    user: Option<&str>,
    writable: bool,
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
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .child(time),
        );
    let mut row = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .min_w_0()
        .snapshot(
            ui::snap_id!("desktop.comments.entry.{}", entry.id),
            Some(ROOT),
        )
        .child(metadata)
        .child(
            div()
                .text_size(px(13.0))
                .child(comment_text(&entry.content)),
        );
    if writable && author.is_some_and(|author| Some(author.id.as_str()) == user) {
        let confirming =
            pending_delete.is_some_and(|(id, p)| id == &entry.id && p.as_deref() == parent);
        if confirming {
            let delete = CommentAction::Delete {
                id: entry.id.clone(),
                parent: parent.map(str::to_owned),
            };
            let confirm_shell = shell.clone();
            let cancel_shell = shell.clone();
            let esc_shell = shell.clone();
            row = row.child(
                div()
                    .id(("desktop.comments.delete.bar", entry_key))
                    .snapshot(
                        ui::snap_id!("desktop.comments.delete.bar.{}", entry.id),
                        Some(ROOT),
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
                            ("desktop.comments.delete.confirm", entry_key),
                            Key::CollabDiscussionDelete.t(locale),
                            palette,
                            true,
                        )
                        .snapshot(
                            ui::snap_id!("desktop.comments.delete.confirm.{}", entry.id),
                            Some(ROOT),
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
                            ("desktop.comments.delete.cancel", entry_key),
                            Key::CollabDiscussionCancel.t(locale),
                            palette,
                            true,
                        )
                        .snapshot(
                            ui::snap_id!("desktop.comments.delete.cancel.{}", entry.id),
                            Some(ROOT),
                        )
                        .on_click(move |_, _, app| {
                            cancel_shell.update(app, |shell, cx| {
                                shell.cloud.comments.pending_delete = None;
                                cx.notify();
                            })
                        }),
                    ),
            );
        } else {
            let can_edit = comment_plain_text(&entry.content).is_some();
            let entry_id: Rc<str> = Rc::from(entry.id.as_str());
            let parent_id: Option<Rc<str>> = parent.map(Rc::from);
            let delete_shell = shell.clone();
            let focus = delete_focus.clone();
            row = row.child(
                div()
                    .flex()
                    .gap(px(4.0))
                    // A plain text editor would drop the formatting and blocks of a rich body.
                    .when(can_edit, |actions| {
                        let edit_id = Rc::clone(&entry_id);
                        let edit_parent = parent_id.clone();
                        let edit_shell = shell.clone();
                        actions.child(
                            button(
                                ("desktop.comments.edit", entry_key),
                                Key::CollabDiscussionEdit.t(locale),
                                palette,
                                true,
                            )
                            .snapshot(
                                ui::snap_id!("desktop.comments.edit.{}", entry.id),
                                Some(ROOT),
                            )
                            .on_click(move |_, _, app| {
                                edit_shell.update(app, |shell, cx| {
                                    let parent_ref = edit_parent.as_deref();
                                    if let Some(original) = shell
                                        .cloud
                                        .comments
                                        .rows
                                        .entry(&edit_id, parent_ref)
                                        .map(|entry| entry.content.clone())
                                    {
                                        shell.open_comment_composer(
                                            Composer::Edit {
                                                id: edit_id.as_ref().to_owned(),
                                                parent: parent_ref.map(str::to_owned),
                                                original,
                                            },
                                            cx,
                                        );
                                    }
                                })
                            }),
                        )
                    })
                    .child(
                        button(
                            ("desktop.comments.delete", entry_key),
                            Key::CollabDiscussionDelete.t(locale),
                            palette,
                            true,
                        )
                        .snapshot(
                            ui::snap_id!("desktop.comments.delete.{}", entry.id),
                            Some(ROOT),
                        )
                        .on_click(move |_, window, app| {
                            delete_shell.update(app, |shell, cx| {
                                shell.cloud.comments.pending_delete = Some((
                                    entry_id.as_ref().to_owned(),
                                    parent_id.as_deref().map(str::to_owned),
                                ));
                                cx.notify();
                            });
                            window.focus(&focus, app);
                        }),
                    ),
            );
        }
    }
    row
}
