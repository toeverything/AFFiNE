use std::{cmp::Reverse, rc::Rc};

use affine_client::remote::{
    Comment, CommentDraftTarget, CommentEntry, comment_plain_text, comment_quote, comment_text,
};
use ui::{
    AnyElement, App, AppContext as _, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, RenderOnce, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px, svg,
};

use super::{button, display_time, vertical_scroll};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView,
    cloud::{
        comments::{CommentAction, Composer},
        input::CloudTextInput,
    },
    i18n::{CommentsNotificationsStrings, comment_filters, comments_notifications},
    split_view::DocViewMode,
};

const ROOT: &str = "desktop.comments";

#[derive(Clone, Copy, Default)]
struct Filters {
    open: bool,
    resolved: bool,
    mine: bool,
    mode: bool,
}

fn authored_by(entry: &CommentEntry, user: &str) -> bool {
    entry
        .author
        .as_ref()
        .is_some_and(|author| author.id == user)
}

impl Filters {
    fn shows(self, row: &Comment, user: Option<&str>, mode: &str) -> bool {
        (self.resolved || !row.resolved)
            && user.is_none_or(|user| {
                authored_by(&row.entry, user)
                    || row
                        .replies
                        .iter()
                        .any(|reply| authored_by(&reply.entry, user))
            })
            && (!self.mode
                || row.entry.content["mode"]
                    .as_str()
                    .is_none_or(|value| value == mode))
    }
}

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
        let filter_key = ui::hash(&(
            self.shell
                .read(app)
                .state
                .store
                .active_workspace()
                .id
                .as_str(),
            self.doc.as_str(),
        ));
        let filter_state =
            window.use_keyed_state(("desktop.comments.filters", filter_key), app, |_, _| {
                Filters::default()
            });
        let shell = self.shell.read(app);
        let t = comments_notifications(&shell.state.display_language);
        let state = &shell.cloud.comments;
        let palette = self.palette;
        let writable = shell.comments_writable(&self.doc);
        let busy = state.busy;
        let has_threads = !state.rows.threads.is_empty();
        let copy = comment_filters(&shell.state.display_language);
        let filters = *filter_state.read(app);
        let menu_state = filter_state.clone();
        let mut filter_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .px(px(12.0))
            .h(px(40.0))
            .flex_shrink(0.0)
            .font_weight(FontWeight::SEMIBOLD)
            .child(copy.title);
        if has_threads {
            filter_bar = filter_bar.child(
                button("desktop.comments.filter", "", palette, true)
                    .snapshot(ui::snap_id!("desktop.comments.filter"), Some(ROOT))
                    .size(px(26.0))
                    .px(px(0.0))
                    .child(
                        svg()
                            .data(ui_tokens::icons::FILTER.svg.as_bytes())
                            .size(px(18.0))
                            .text_color(palette.text_secondary),
                    )
                    .on_click(move |_, window, app| {
                        menu_state.update(app, |state, _| state.open = !state.open);
                        window.refresh();
                    }),
            );
        }
        let mut menu = div()
            .absolute()
            .right(px(10.0))
            .top(px(36.0))
            .w(px(232.0))
            .flex()
            .flex_col()
            .p(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(
                shell.state.theme,
                "--affine-menu-shadow",
            ))
            .occlude();
        for (key, label, checked, toggle) in [
            (
                "desktop.comments.filter.resolved",
                copy.resolved,
                filters.resolved,
                (|s: &mut Filters| s.resolved = !s.resolved) as fn(&mut Filters),
            ),
            (
                "desktop.comments.filter.mine",
                copy.mine,
                filters.mine,
                |s| s.mine = !s.mine,
            ),
            (
                "desktop.comments.filter.mode",
                copy.mode,
                filters.mode,
                |s| s.mode = !s.mode,
            ),
        ] {
            let filter_state = filter_state.clone();
            menu = menu.child(
                button(key, label, palette, true)
                    .snapshot(ui::snap_id!("{key}"), Some(ROOT))
                    .snapshot_text(label)
                    .snapshot_focused(checked)
                    .h(px(30.0))
                    .w_full()
                    .justify_between()
                    .when(checked, |item| {
                        item.child(
                            svg()
                                .data(ui_tokens::icons::DONE.svg.as_bytes())
                                .size(px(16.0))
                                .text_color(palette.accent),
                        )
                    })
                    .on_click(move |_, window, app| {
                        filter_state.update(app, |state, _| {
                            toggle(state);
                            state.open = false;
                        });
                        window.refresh();
                    }),
            );
        }
        let mode = match shell.state.split.active().active_mode() {
            DocViewMode::Page => "page",
            DocViewMode::Edgeless => "edgeless",
        };
        let user = state
            .session
            .request()
            .map(|(request, _)| request.scope().user_id.clone());
        let mine = user.as_deref().filter(|_| filters.mine);
        let mut threads = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px(px(12.0));
        let focused = state.focused.clone();
        let focus = focused.as_deref();
        let mut visible: Vec<_> = state
            .rows
            .threads
            .iter()
            .filter(|row| focus == Some(row.entry.id.as_str()) || filters.shows(row, mine, mode))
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
        let thread_actionable = writable && !busy;
        let pending_delete = state.pending_delete.clone();
        visible.sort_by_key(|row| {
            (
                Some(row.entry.id.as_str()) != focus,
                Reverse(row.entry.created_at_ms),
            )
        });
        for row in visible {
            threads = threads.child(thread(
                row,
                user.as_deref(),
                mine,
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
            .when(filters.open && has_threads, |panel| {
                panel
                    .relative()
                    .child(
                        div()
                            .id("desktop.comments.filter.dismiss")
                            .absolute()
                            .inset_0()
                            .occlude()
                            .on_click(move |_, window, app| {
                                filter_state.update(app, |filters, _| filters.open = false);
                                window.refresh();
                            }),
                    )
                    .child(menu)
            })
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
        let area = div()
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
        let edit_shell = self.shell.clone();
        let submit_shell = self.shell.clone();
        let cancel_shell = self.shell.clone();
        let submit_input = input.clone();
        let submit = Rc::new(move |text, _: &mut Window, app: &mut App| {
            submit_shell.update(app, |shell, cx| {
                if shell.cloud.comments.session.accepts(&submit_request)
                    && shell.cloud.comments.composer_revision == revision
                {
                    shell.run_comment_action(CommentAction::Submit, Some(text), cx);
                }
            });
        });
        let submit_from_input = submit.clone();
        input.update(app, |input, _| {
            input.sync_sign_in(
                busy,
                palette,
                placeholder,
                false,
                submit_from_input,
                Rc::new(move |text, _, app| {
                    if let Some(target) = &draft {
                        edit_shell.update(app, |shell, _| {
                            shell.set_comment_draft(&request, target.clone(), text)
                        });
                    }
                }),
            )
        });
        Some(
            area.children(quote.map(|quote| {
                div()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(quote)
            }))
            .child(input)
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
                            move |_, window, app| {
                                submit(submit_input.read(app).text().to_owned(), window, app);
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
    mine: Option<&str>,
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
        t,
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
    let name = author
        .map_or(t.unknown_user, |user| user.name.as_str())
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

    use super::{Comment, CommentEntry, Filters, authored_by};

    fn assert_non_empty(id: &ElementId) {
        if let ElementId::Name(name) = id {
            assert!(!name.is_empty(), "element id must not be empty");
        }
    }

    #[test]
    fn filters_compose_resolved_author_and_current_mode() {
        use affine_client::remote::{CommentAuthor, Reply};
        use serde_json::json;

        let entry = |id: &str, author: &str, content| CommentEntry {
            id: id.to_owned(),
            author: Some(CommentAuthor {
                id: author.to_owned(),
                name: author.to_owned(),
                avatar_url: None,
            }),
            content,
            created_at_ms: 0,
            updated_at_ms: 0,
        };
        let mut row = Comment {
            entry: entry("thread", "other", json!({"mode": "edgeless"})),
            resolved: true,
            replies: vec![Reply {
                entry: entry("reply", "me", json!({})),
                comment_id: "thread".to_owned(),
            }],
        };
        let full = Filters {
            resolved: true,
            mine: true,
            mode: true,
            ..Filters::default()
        };
        assert!(full.shows(&row, Some("me"), "edgeless"));
        assert!(!full.shows(&row, Some("other-user"), "edgeless"));
        assert!(!full.shows(&row, Some("me"), "page"));
        assert!(
            !Filters {
                resolved: false,
                ..full
            }
            .shows(&row, Some("me"), "edgeless")
        );
        row.entry.content = json!({});
        assert!(full.shows(&row, Some("me"), "page"));
        assert!(full.shows(&row, None, "page"));
        assert!(authored_by(&row.replies[0].entry, "me"));
        assert!(!authored_by(&row.replies[0].entry, "other"));
    }

    #[test]
    fn comment_interactive_element_ids_are_static_or_tuple_and_unique() {
        let mut ids: Vec<ElementId> = vec![
            ElementId::from("desktop.comments.filter"),
            ElementId::from("desktop.comments.filter.resolved"),
            ElementId::from("desktop.comments.filter.mine"),
            ElementId::from("desktop.comments.filter.mode"),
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
