use std::rc::Rc;

use affine_client::remote::{
    Comment, CommentDraftTarget, CommentEntry, comment_plain_text, comment_quote, comment_text,
};
use ui::{
    AnyElement, App, AppContext as _, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, RenderOnce, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px,
};

use super::{button, display_time, vertical_scroll};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView,
    cloud::{
        comments::{CommentAction, Composer, Filter},
        input::CloudTextInput,
    },
    i18n::{CommentsNotificationsStrings, comments_notifications},
};

const ROOT: &str = "desktop.comments";

pub(super) struct CommentsPanel {
    pub(super) shell: Entity<DesktopShellView>,
    pub(super) doc: String,
    pub(super) palette: DesktopPalette,
}

impl RenderOnce for CommentsPanel {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let delete_focus = window
            .use_keyed_state(
                ("desktop.comments.delete_focus", ui::hash(&self.doc)),
                app,
                |_, cx| cx.focus_handle(),
            )
            .read(app)
            .clone();
        let shell = self.shell.read(app);
        let t = comments_notifications(&shell.state.display_language);
        let state = &shell.cloud.comments;
        let palette = self.palette;
        let writable = shell.comments_writable(&self.doc);
        let busy = state.busy;
        let mut filter_bar = div().flex().gap(px(6.0)).p(px(12.0)).flex_shrink(0.0);
        for (filter, label, key) in [
            (Filter::All, t.filter_all, "desktop.comments.filter.all"),
            (Filter::Open, t.filter_open, "desktop.comments.filter.open"),
            (
                Filter::Resolved,
                t.filter_resolved,
                "desktop.comments.filter.resolved",
            ),
        ] {
            let shell = self.shell.clone();
            filter_bar = filter_bar.child(
                button(key, label, palette, true)
                    .snapshot(ui::snap_id!("{key}"), Some(ROOT))
                    .snapshot_focused(filter == state.filter)
                    .when(filter == state.filter, |button| {
                        button.bg(palette.bg_active)
                    })
                    .on_click(move |_, _, app| {
                        shell.update(app, |shell, cx| {
                            shell.cloud.comments.filter = filter;
                            cx.notify();
                        });
                    }),
            );
        }

        let user = state
            .session
            .request()
            .map(|(request, _)| request.scope().user_id.clone());
        let mut threads = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px(px(12.0));
        let visible: Vec<_> = state
            .rows
            .threads
            .iter()
            .filter(|row| state.filter.shows(row))
            .collect();
        if visible.is_empty() && state.error.is_none() {
            threads = threads.child(
                div()
                    .p(px(12.0))
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(if state.waiting_for_first_page() {
                        t.loading_comments
                    } else {
                        t.no_comments
                    }),
            );
        }
        let focused = state.focused.clone();
        let focus = focused.as_deref();
        let thread_actionable = writable && !busy;
        let pending_delete = state.pending_delete.clone();
        for row in visible
            .iter()
            .copied()
            .filter(|row| Some(row.entry.id.as_str()) == focus)
            .chain(
                visible
                    .iter()
                    .copied()
                    .filter(|row| Some(row.entry.id.as_str()) != focus),
            )
        {
            threads = threads.child(thread(
                row,
                user.as_deref(),
                thread_actionable,
                focus,
                pending_delete.as_ref(),
                &delete_focus,
                &self.shell,
                t,
                palette,
            ));
        }
        if let Some(error) = &state.error {
            let shell = self.shell.clone();
            threads = threads
                .child(
                    div()
                        .p(px(8.0))
                        .text_color(palette.danger)
                        .child(error.clone()),
                )
                .child(
                    button("desktop.comments.retry", t.retry, palette, !busy).on_click(
                        move |_, _, app| {
                            shell.update(app, |shell, cx| shell.retry_comment_action(cx))
                        },
                    ),
                );
        }
        if state.has_more() {
            let shell = self.shell.clone();
            threads = threads.child(
                button("desktop.comments.more", t.load_more, palette, !busy).on_click(
                    move |_, _, app| {
                        shell.update(app, |shell, cx| {
                            shell.run_comment_action(CommentAction::List, None, cx);
                        })
                    },
                ),
            );
        }
        let composer = writable
            .then(|| self.render_composer(t, window, app))
            .flatten();
        div()
            .snapshot(ui::snap_id!("{ROOT}"), Some("desktop.inspector"))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .text_color(palette.text_primary)
            .child(filter_bar)
            .child(vertical_scroll(
                (
                    "desktop.comments.list",
                    ui::hash(&(self.doc.as_str(), focus)),
                ),
                threads,
            ))
            .children(composer)
    }
}

impl CommentsPanel {
    fn render_composer(
        &self,
        t: &'static CommentsNotificationsStrings,
        window: &mut Window,
        app: &mut App,
    ) -> Option<AnyElement> {
        let state = &self.shell.read(app).cloud.comments;
        let palette = self.palette;
        let mut area = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(8.0))
            .p(px(12.0))
            .border_t_1()
            .border_color(palette.border);
        let Some(composer) = state.composer.clone() else {
            let shell = self.shell.clone();
            return Some(
                area.child(
                    button("desktop.comments.new", t.add_comment, palette, !state.busy).on_click(
                        move |_, _, app| {
                            shell.update(app, |shell, cx| {
                                shell.open_comment_composer(
                                    Composer::New(CommentDraftTarget::Root),
                                    cx,
                                );
                            })
                        },
                    ),
                )
                .into_any_element(),
            );
        };
        let (request, _) = state.session.request()?;
        let revision = state.composer_revision;
        let text = state.composer_text();
        let busy = state.busy;
        let quote = if composer == Composer::New(CommentDraftTarget::Root) {
            state.quote().map(str::to_owned)
        } else {
            None
        };
        let placeholder = match &composer {
            Composer::New(CommentDraftTarget::Reply(_)) => t.write_reply,
            Composer::New(CommentDraftTarget::Root) => t.write_comment,
            Composer::Edit { .. } => t.edit_comment,
        };
        let entry = window.use_keyed_state(
            (
                "desktop.comments.input",
                ui::hash(&(self.doc.as_str(), revision)),
            ),
            app,
            |_, cx| {
                (
                    cx.new(|cx| {
                        CloudTextInput::new(
                            "desktop.comments.input".into(),
                            ui::snap_id!("desktop.comments.input"),
                            &text,
                            placeholder,
                            false,
                            palette,
                            cx,
                        )
                    }),
                    true,
                )
            },
        );
        let (input, focus) = entry.read(app).clone();
        if focus {
            let handle = input.read(app).focus().clone();
            window.focus(&handle, app);
            entry.update(app, |entry, _| entry.1 = false);
        }

        let draft = match composer {
            Composer::New(target) => Some(target),
            Composer::Edit { .. } => None,
        };
        let submit_request = request.clone();
        let button_request = request.clone();
        let edit_shell = self.shell.clone();
        let submit_shell = self.shell.clone();
        let button_shell = self.shell.clone();
        let cancel_shell = self.shell.clone();
        let submit_input = input.clone();
        input.update(app, |input, _| {
            input.sync_sign_in(
                busy,
                palette,
                placeholder,
                false,
                Rc::new(move |text, _, app| {
                    submit_shell.update(app, |shell, cx| {
                        if shell.cloud.comments.session.accepts(&submit_request)
                            && shell.cloud.comments.composer_revision == revision
                        {
                            shell.run_comment_action(CommentAction::Submit, Some(text), cx);
                        }
                    });
                }),
                Rc::new(move |text, _, app| {
                    if let Some(target) = &draft {
                        edit_shell.update(app, |shell, _| {
                            shell.set_comment_draft(&request, target.clone(), text)
                        });
                    }
                }),
            )
        });
        if let Some(quote) = quote {
            area = area.child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(quote),
            );
        }
        Some(
            area.child(input)
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(div().flex_1())
                        .child(
                            button("desktop.comments.cancel", t.cancel, palette, !busy).on_click(
                                move |_, _, app| {
                                    cancel_shell.update(app, |shell, cx| {
                                        if !shell.cloud.comments.busy {
                                            shell.cancel_comment_composer(cx);
                                        }
                                    })
                                },
                            ),
                        )
                        .child(
                            button("desktop.comments.send", t.send, palette, !busy).on_click(
                                move |_, _, app| {
                                    let text = submit_input.read(app).text().to_owned();
                                    button_shell.update(app, |shell, cx| {
                                        if shell.cloud.comments.session.accepts(&button_request)
                                            && shell.cloud.comments.composer_revision == revision
                                        {
                                            shell.run_comment_action(
                                                CommentAction::Submit,
                                                Some(text),
                                                cx,
                                            );
                                        }
                                    });
                                },
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn thread(
    comment: &Comment,
    user: Option<&str>,
    writable: bool,
    focused: Option<&str>,
    pending_delete: Option<&(String, Option<String>)>,
    delete_focus: &FocusHandle,
    shell: &Entity<DesktopShellView>,
    t: &'static CommentsNotificationsStrings,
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
        .border_color(if focus {
            palette.accent
        } else {
            palette.border
        })
        .bg(if focus {
            palette.accent_soft
        } else {
            palette.bg_canvas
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
        t,
        palette,
    ));
    for reply in &comment.replies {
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
                    t,
                    palette,
                )),
        );
    }
    if writable {
        let reply_shell = shell.clone();
        let resolve_shell = shell.clone();
        let reply_id = thread_id.clone();
        let resolve_id = thread_id.clone();
        let resolved = comment.resolved;
        card = card.child(
            div()
                .flex()
                .gap(px(4.0))
                .child(
                    button(
                        ("desktop.comments.reply", thread_key),
                        t.reply,
                        palette,
                        !resolved,
                    )
                    .when(!resolved, |button| {
                        button.on_click(move |_, _, app| {
                            reply_shell.update(app, |shell, cx| {
                                shell.open_comment_composer(
                                    Composer::New(CommentDraftTarget::Reply(reply_id.clone())),
                                    cx,
                                );
                            })
                        })
                    }),
                )
                .child(
                    button(
                        ("desktop.comments.resolve", thread_key),
                        if resolved { t.unresolve } else { t.resolve },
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
                                CommentAction::Resolve(resolve_id.clone(), !resolved),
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
    t: &'static CommentsNotificationsStrings,
    palette: DesktopPalette,
) -> impl IntoElement {
    let author = entry.author.as_ref();
    let entry_key = ui::hash(&(&entry.id, parent));
    let mut row = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .min_w_0()
        .snapshot(
            ui::snap_id!("desktop.comments.entry.{}", entry.id),
            Some(ROOT),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            author
                                .map(|user| user.name.as_str())
                                .unwrap_or(t.unknown_user)
                                .to_owned(),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .child(display_time(Some(entry.created_at_ms))),
                ),
        )
        .child(
            div()
                .text_size(px(13.0))
                .child(comment_text(&entry.content)),
        );
    if writable && author.is_some_and(|author| Some(author.id.as_str()) == user) {
        let confirming =
            pending_delete.is_some_and(|(id, p)| id == &entry.id && p.as_deref() == parent);
        let parent_owned = parent.map(str::to_owned);
        if confirming {
            let delete = CommentAction::Delete {
                id: entry.id.clone(),
                parent: parent_owned,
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
                            .child(t.delete_confirm_prompt),
                    )
                    .child(
                        button(
                            ("desktop.comments.delete.confirm", entry_key),
                            t.delete,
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
                            t.cancel,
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
            let edit = comment_plain_text(&entry.content)
                .is_some()
                .then(|| Composer::Edit {
                    id: entry.id.clone(),
                    parent: parent_owned.clone(),
                    original: entry.content.clone(),
                });
            let pending = (entry.id.clone(), parent_owned);
            let edit_shell = shell.clone();
            let delete_shell = shell.clone();
            let focus = delete_focus.clone();
            row = row.child(
                div()
                    .flex()
                    .gap(px(4.0))
                    // A plain text editor would drop the formatting and blocks of a rich body.
                    .when_some(edit, |actions, edit| {
                        actions.child(
                            button(("desktop.comments.edit", entry_key), t.edit, palette, true)
                                .snapshot(
                                    ui::snap_id!("desktop.comments.edit.{}", entry.id),
                                    Some(ROOT),
                                )
                                .on_click(move |_, _, app| {
                                    edit_shell.update(app, |shell, cx| {
                                        shell.open_comment_composer(edit.clone(), cx);
                                    })
                                }),
                        )
                    })
                    .child(
                        button(
                            ("desktop.comments.delete", entry_key),
                            t.delete,
                            palette,
                            true,
                        )
                        .snapshot(
                            ui::snap_id!("desktop.comments.delete.{}", entry.id),
                            Some(ROOT),
                        )
                        .on_click(move |_, window, app| {
                            delete_shell.update(app, |shell, cx| {
                                shell.cloud.comments.pending_delete = Some(pending.clone());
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

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ui::ElementId;

    fn assert_non_empty(id: &ElementId) {
        if let ElementId::Name(name) = id {
            assert!(!name.is_empty(), "element id must not be empty");
        }
    }

    #[test]
    fn comment_interactive_element_ids_are_static_or_tuple_and_unique() {
        let mut ids: Vec<ElementId> = vec![
            ElementId::from("desktop.comments.filter.all"),
            ElementId::from("desktop.comments.filter.open"),
            ElementId::from("desktop.comments.filter.resolved"),
            ElementId::from("desktop.comments.retry"),
            ElementId::from("desktop.comments.more"),
            ElementId::from("desktop.comments.new"),
            ElementId::from("desktop.comments.cancel"),
            ElementId::from("desktop.comments.send"),
            ElementId::from(("desktop.comments.delete_focus", ui::hash(&"doc-1"))),
            ElementId::from(("desktop.comments.list", ui::hash(&("doc-1", Some("t1"))))),
            ElementId::from(("desktop.comments.input", ui::hash(&("doc-1", 1_u64)))),
        ];

        for (entry_id, parent) in [
            ("t1", None),
            ("t2", None),
            ("r1", Some("t1")),
            ("t1", Some("t2")),
        ] {
            if parent.is_none() {
                let thread_key = ui::hash(&entry_id);
                ids.push(ElementId::from(("desktop.comments.anchor", thread_key)));
                ids.push(ElementId::from(("desktop.comments.reply", thread_key)));
                ids.push(ElementId::from(("desktop.comments.resolve", thread_key)));
            }
            let entry_key = ui::hash(&(entry_id, parent));
            ids.push(ElementId::from(("desktop.comments.delete.bar", entry_key)));
            ids.push(ElementId::from((
                "desktop.comments.delete.confirm",
                entry_key,
            )));
            ids.push(ElementId::from((
                "desktop.comments.delete.cancel",
                entry_key,
            )));
            ids.push(ElementId::from(("desktop.comments.edit", entry_key)));
            ids.push(ElementId::from(("desktop.comments.delete", entry_key)));
        }

        let unique: HashSet<_> = ids.iter().cloned().collect();
        assert_eq!(unique.len(), ids.len());
        for id in &ids {
            assert_non_empty(id);
        }
    }
}
