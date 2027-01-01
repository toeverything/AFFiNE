mod actions;
mod thread;

use std::{cmp::Reverse, rc::Rc};

use affine_client::remote::{Comment, CommentDraftTarget, CommentEntry, comment_mentions_user};
use affine_i18n::Key;
use ui::{
    AnyElement, App, AppContext as _, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled as _;

use super::{button, display_time, vertical_scroll};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView,
    cloud::{
        comments::{CommentAction, Composer},
        input::CloudTextInput,
    },
    split_view::DocViewMode,
    widgets::menu_item::{MenuRowKind, menu_check, menu_row, menu_surface},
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

pub(super) fn involves_user(entry: &CommentEntry, user: &str) -> bool {
    authored_by(entry, user) || comment_mentions_user(&entry.content, user)
}

impl Filters {
    fn shows(self, row: &Comment, user: Option<&str>, mode: &str) -> bool {
        (self.resolved || !row.resolved)
            && user.is_none_or(|user| {
                involves_user(&row.entry, user)
                    || row
                        .replies
                        .iter()
                        .any(|reply| involves_user(&reply.entry, user))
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
        let locale = shell.state.locale();
        let state = &shell.cloud.comments;
        let palette = self.palette;
        let perms = shell.comment_permissions(&self.doc);
        let busy = state.busy;
        let has_threads = !state.rows.threads.is_empty();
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
            .child(Key::CollabCommentFilterTitle.t(locale));
        if has_threads {
            filter_bar = filter_bar.child(
                button("desktop.comments.filter", "", palette, true)
                    .snapshot(
                        ui::snap_id!("desktop.comments.filter"),
                        Some(ui::snap_id!("{ROOT}")),
                    )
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
        let direction = window.layout_direction();
        let mut menu = menu_surface("desktop.comments.filter.menu", shell.state.theme, palette)
            .absolute()
            .inset_e(px(10.0), direction)
            .top(px(36.0))
            .w(px(232.0));
        for (key, label, checked, toggle) in [
            (
                "desktop.comments.filter.resolved",
                Key::CollabCommentFilterResolved.t(locale),
                filters.resolved,
                (|s: &mut Filters| s.resolved = !s.resolved) as fn(&mut Filters),
            ),
            (
                "desktop.comments.filter.mine",
                Key::CollabCommentFilterMine.t(locale),
                filters.mine,
                |s| s.mine = !s.mine,
            ),
            (
                "desktop.comments.filter.mode",
                Key::CollabCommentFilterMode.t(locale),
                filters.mode,
                |s| s.mode = !s.mode,
            ),
        ] {
            let filter_state = filter_state.clone();
            menu = menu.child(
                menu_row(key, label, None, MenuRowKind::Normal, palette)
                    .snapshot(ui::snap_id!("{key}"), Some(ui::snap_id!("{ROOT}")))
                    .snapshot_text(label)
                    .snapshot_focused(checked)
                    .tab_stop(true)
                    .when(checked, |row| row.child(menu_check(palette)))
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
        let focus = state.focused.as_deref();
        let list_key = ui::hash(&(self.doc.as_str(), focus));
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
                        Key::CollabDiscussionLoadingComments.t(locale)
                    } else {
                        Key::CollabDiscussionNoComments.t(locale)
                    }),
            );
        }
        let pending_delete = state.pending_delete.as_ref().filter(|(id, parent)| {
            !busy
                && state
                    .rows
                    .entry(id, parent.as_deref())
                    .is_some_and(|entry| {
                        perms.can_delete(
                            user.as_deref().is_some_and(|user| authored_by(entry, user)),
                        )
                    })
        });
        affine_client::sort_slice_by(&mut visible, |a, b| {
            (
                Some(a.entry.id.as_str()) != focus,
                Reverse(a.entry.created_at_ms),
            )
                .cmp(&(
                    Some(b.entry.id.as_str()) != focus,
                    Reverse(b.entry.created_at_ms),
                ))
        });
        for row in visible {
            threads = threads.child(thread::thread(
                row,
                user.as_deref(),
                mine,
                perms,
                busy,
                focus,
                pending_delete,
                &delete_focus,
                &self.shell,
                direction,
                locale,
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
                    button(
                        "desktop.comments.retry",
                        Key::CollabDiscussionRetry.t(locale),
                        palette,
                        !busy,
                    )
                    .on_click(move |_, _, app| {
                        shell.update(app, |shell, cx| shell.retry_comment_action(cx))
                    }),
                );
        }
        if state.has_more() {
            let shell = self.shell.clone();
            threads = threads.child(
                button(
                    "desktop.comments.more",
                    Key::CollabDiscussionLoadMore.t(locale),
                    palette,
                    !busy,
                )
                .on_click(move |_, _, app| {
                    shell.update(app, |shell, cx| {
                        shell.run_comment_action(CommentAction::List, None, cx);
                    })
                }),
            );
        }
        let composer = perms
            .can_create_comment()
            .then(|| self.render_composer(locale, window, app))
            .flatten();
        div()
            .snapshot(
                ui::snap_id!("{ROOT}"),
                Some(ui::snap_id!("desktop.inspector")),
            )
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .text_color(palette.text_primary)
            .child(filter_bar)
            .child(vertical_scroll(
                ("desktop.comments.list", list_key),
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
        locale: Locale,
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
                    button(
                        "desktop.comments.new",
                        Key::CollabDiscussionAddComment.t(locale),
                        palette,
                        !state.busy,
                    )
                    .on_click(move |_, _, app| {
                        shell.update(app, |shell, cx| {
                            shell
                                .open_comment_composer(Composer::New(CommentDraftTarget::Root), cx);
                        })
                    }),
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
            Composer::New(CommentDraftTarget::Reply(_)) => {
                Key::CollabDiscussionWriteReply.t(locale)
            }
            Composer::New(CommentDraftTarget::Root) => Key::CollabDiscussionWriteComment.t(locale),
            Composer::Edit { .. } => Key::CollabDiscussionEditComment.t(locale),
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
                        button(
                            "desktop.comments.cancel",
                            Key::CollabDiscussionCancel.t(locale),
                            palette,
                            !busy,
                        )
                        .on_click(move |_, _, app| {
                            cancel_shell.update(app, |shell, cx| {
                                if !shell.cloud.comments.busy {
                                    shell.cancel_comment_composer(cx);
                                }
                            })
                        }),
                    )
                    .child(
                        button(
                            "desktop.comments.send",
                            Key::CollabDiscussionSend.t(locale),
                            palette,
                            !busy,
                        )
                        .on_click(move |_, window, app| {
                            submit(submit_input.read(app).text().to_owned(), window, app);
                        }),
                    ),
            )
            .into_any_element(),
        )
    }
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
                ids.push(ElementId::from(("comments-anchor", thread_key)));
                ids.push(ElementId::from(("desktop.comments.reply", thread_key)));
                ids.push(ElementId::from(("comments-resolve", thread_key)));
            }
            let entry_key = ui::hash(&(entry_id, parent));
            ids.push(ElementId::from(("comments-delete-bar", entry_key)));
            ids.push(ElementId::from(("comments-delete-confirm", entry_key)));
            ids.push(ElementId::from(("comments-delete-cancel", entry_key)));
            ids.push(ElementId::from(("comments-edit", entry_key)));
            ids.push(ElementId::from(("desktop.comments.delete", entry_key)));
        }

        let unique: HashSet<_> = ids.iter().cloned().collect();
        assert_eq!(unique.len(), ids.len());
        for id in &ids {
            assert_non_empty(id);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn comment_without_quote_aligns_its_timestamp_to_the_entry_end() {
        use super::super::comments_tests::{Desktop, DiscussionPorts, THREAD, comment_entry};

        let desktop = Desktop::open_with(
            ui_tokens::ThemeMode::Light,
            DiscussionPorts {
                threads: Some(vec![Comment {
                    entry: comment_entry(
                        THREAD,
                        "lin",
                        "Lin",
                        "A note for the next release.",
                        None,
                    ),
                    resolved: false,
                    replies: Vec::new(),
                }]),
                ..Default::default()
            },
            Box::new(DiscussionPorts::default()),
        );
        desktop.update(|_, window, _| {
            let frame = window.frame_snapshot();
            let entry = frame.elements["desktop.comments.entry.thread"].bounds;
            let time = frame.elements["desktop.comments.time.thread"].bounds;
            assert_eq!(
                entry.x + entry.width,
                time.x + time.width,
                "no-quote comment"
            );
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn comment_menu_dismisses_on_scroll_and_escape_and_supports_keyboard_actions() {
        use super::super::comments_tests::{Desktop, DiscussionPorts, THREAD, TIME, comment_entry};
        use super::{CommentDraftTarget, Composer};

        let threads = (0..40)
            .map(|index| {
                let id = if index == 0 {
                    THREAD.into()
                } else {
                    format!("thread-{index}")
                };
                let mut entry =
                    comment_entry(&id, "lin", "Lin", "A note for the next release.", None);
                entry.created_at_ms = TIME - index * 60_000;
                Comment {
                    entry,
                    resolved: false,
                    replies: Vec::new(),
                }
            })
            .collect();
        let desktop = Desktop::open_with(
            ui_tokens::ThemeMode::Light,
            DiscussionPorts {
                threads: Some(threads),
                ..Default::default()
            },
            Box::new(DiscussionPorts::default()),
        );
        let panel = "desktop.comments.action_menu.thread";
        let trigger = "desktop.comments.actions.thread";
        let thread_visible = || {
            desktop.update(|_, window, _| {
                window
                    .frame_snapshot()
                    .elements
                    .get("desktop.comments.thread.thread")
                    .is_some_and(|row| {
                        row.bounds.bottom() > row.content_mask.y
                            && row.bounds.y < row.content_mask.bottom()
                    })
            })
        };
        desktop.open_actions(THREAD);
        assert!(desktop.has(panel));
        desktop.scroll_comments(-2400.0);
        assert!(!thread_visible());
        assert!(!desktop.has(panel));
        desktop.scroll_comments(2400.0);
        assert!(thread_visible());
        assert!(!desktop.has(panel));

        desktop.open_actions(THREAD);
        assert!(desktop.has(panel));
        desktop.press_key("escape");
        assert!(!desktop.has(panel));
        desktop.update(|_, window, _| {
            assert!(
                window.frame_snapshot().elements[trigger].focused,
                "Escape restores focus"
            );
        });
        desktop.press_key("enter");
        assert!(desktop.has(panel));
        desktop.press_key("down");
        desktop.press_key("space");
        assert!(!desktop.has(panel));
        assert!(desktop.update(|_, _, cx| {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .is_some_and(|text| text.ends_with("commentId=thread"))
        }));

        desktop.press_key("enter");
        assert!(desktop.has(panel));
        desktop.press_key("enter");
        assert!(!desktop.has(panel));
        assert!(desktop.update(|shell, _, _| matches!(shell.cloud.comments.composer, Some(Composer::New(CommentDraftTarget::Reply(ref id))) if id == THREAD)));
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn menus_copy_the_thread_link_and_open_the_selected_edit_or_delete() {
        use affine_client::remote::{CommentAuthor, Reply};
        use serde_json::json;

        use super::super::comments_tests::{Desktop, DiscussionPorts, QUOTE, THREAD, TIME};
        use super::Composer;

        let make_body = |text: &str, preview: Option<&str>| {
            let delta =
                |t: &str| json!({ "$blocksuite:internal:text$": true, "delta": [{ "insert": t }] });
            json!({
                "mode": "page",
                "preview": preview,
                "snapshot": {
                    "type": "page",
                    "meta": { "id": "comment-doc", "title": "", "createDate": TIME, "tags": [] },
                    "blocks": {
                        "type": "block", "id": "page-root", "flavour": "affine:page", "version": 2,
                        "props": { "title": delta("") },
                        "children": [{
                            "type": "block", "id": "note-1", "flavour": "affine:note", "version": 1,
                            "props": { "displayMode": "both" },
                            "children": [{
                                "type": "block", "id": "paragraph-1", "flavour": "affine:paragraph",
                                "version": 1, "props": { "type": "text", "text": delta(text) },
                                "children": []
                            }]
                        }]
                    }
                }
            })
        };
        let make_entry = |id: &str, text: &str, preview: Option<&str>| CommentEntry {
            id: id.into(),
            author: Some(CommentAuthor {
                id: "lin".into(),
                name: "Lin Zhao".into(),
                avatar_url: None,
            }),
            content: make_body(text, preview),
            created_at_ms: TIME - 1_800_000,
            updated_at_ms: TIME - 1_800_000,
        };
        let root_entry = make_entry(THREAD, "Original root", Some(QUOTE));
        let reply_entry = make_entry("reply-own", "Original reply", None);
        let expected_root_content = root_entry.content.clone();
        let expected_reply_content = reply_entry.content.clone();
        let desktop = Desktop::open_with(
            ui_tokens::ThemeMode::Light,
            DiscussionPorts {
                threads: Some(vec![Comment {
                    entry: root_entry,
                    resolved: false,
                    replies: vec![Reply {
                        entry: reply_entry,
                        comment_id: THREAD.into(),
                    }],
                }]),
                ..Default::default()
            },
            Box::new(DiscussionPorts::default()),
        );
        assert!(!desktop.has("desktop.comments.edit.thread"));
        assert!(!desktop.has("desktop.comments.edit.reply-own"));
        desktop.open_actions("thread");
        assert!(desktop.has("desktop.comments.copy_link.thread"));
        desktop.click("desktop.comments.copy_link.thread");
        assert_eq!(
            desktop.update(|_, _, cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some(
                "https://example.com/workspace/design-team/doc-sync?mode=page&commentId=thread"
                    .into()
            )
        );
        desktop.open_actions("thread");
        desktop.click("desktop.comments.edit.thread");
        assert!(
            desktop.update(|shell, _, _| shell.cloud.comments.composer.clone())
                == Some(Composer::Edit {
                    id: THREAD.into(),
                    parent: None,
                    original: expected_root_content,
                })
        );

        desktop.open_actions("reply-own");
        assert!(!desktop.has("desktop.comments.copy_link.reply-own"));
        desktop.click("desktop.comments.edit.reply-own");
        assert!(
            desktop.update(|shell, _, _| shell.cloud.comments.composer.clone())
                == Some(Composer::Edit {
                    id: "reply-own".into(),
                    parent: Some(THREAD.into()),
                    original: expected_reply_content,
                })
        );

        desktop.update(|shell, _, cx| shell.cancel_comment_composer(cx));
        desktop.frame();
        desktop.open_actions("reply-own");
        desktop.click("desktop.comments.delete.reply-own");
        assert_eq!(
            desktop.update(|shell, _, _| shell.cloud.comments.pending_delete.clone()),
            Some(("reply-own".into(), Some(THREAD.into())))
        );
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn only_my_replies_filter_matches_authored_and_mentioned_roots_and_replies() {
        use affine_client::remote::{CommentAuthor, Reply};
        use serde_json::json;

        use super::super::comments_tests::{Desktop, DiscussionPorts, TIME};

        let make_entry = |id: &str, author_id: &str, text: &str, mention: Option<&str>, ts: i64| {
            let mut ops = vec![json!({ "insert": text })];
            if let Some(member) = mention {
                ops.push(json!({
                    "insert": " ",
                    "attributes": { "mention": { "member": member } }
                }));
            }
            CommentEntry {
                id: id.into(),
                author: Some(CommentAuthor {
                    id: author_id.into(),
                    name: author_id.into(),
                    avatar_url: None,
                }),
                content: json!({
                    "mode": "page",
                    "snapshot": {
                        "type": "page",
                        "blocks": {
                            "type": "block", "id": "root", "flavour": "affine:page", "version": 2,
                            "props": { "title": { "delta": [] } },
                            "children": [{
                                "type": "block", "id": "note", "flavour": "affine:note", "version": 1,
                                "props": { "displayMode": "both" },
                                "children": [{
                                    "type": "block", "id": "p", "flavour": "affine:paragraph", "version": 1,
                                    "props": { "type": "text", "text": { "delta": ops } },
                                    "children": []
                                }]
                            }]
                        }
                    }
                }),
                created_at_ms: ts,
                updated_at_ms: ts,
            }
        };

        let threads = vec![
            Comment {
                entry: make_entry("t-authored", "lin", "My thread", None, TIME),
                resolved: false,
                replies: vec![
                    Reply {
                        entry: make_entry(
                            "r-authored-other",
                            "alex",
                            "Other reply",
                            None,
                            TIME + 1,
                        ),
                        comment_id: "t-authored".into(),
                    },
                    Reply {
                        entry: make_entry(
                            "r-authored-mention",
                            "alex",
                            "Ping",
                            Some("lin"),
                            TIME + 2,
                        ),
                        comment_id: "t-authored".into(),
                    },
                ],
            },
            Comment {
                entry: make_entry(
                    "t-root-mention",
                    "alex",
                    "Root ping",
                    Some("lin"),
                    TIME - 10,
                ),
                resolved: false,
                replies: vec![Reply {
                    entry: make_entry("r-root-other", "sam", "Side note", None, TIME - 9),
                    comment_id: "t-root-mention".into(),
                }],
            },
            Comment {
                entry: make_entry("t-reply-mention", "alex", "Other root", None, TIME - 20),
                resolved: false,
                replies: vec![
                    Reply {
                        entry: make_entry("r-reply-other", "sam", "Unrelated", None, TIME - 19),
                        comment_id: "t-reply-mention".into(),
                    },
                    Reply {
                        entry: make_entry(
                            "r-reply-ping",
                            "sam",
                            "Reply ping",
                            Some("lin"),
                            TIME - 18,
                        ),
                        comment_id: "t-reply-mention".into(),
                    },
                ],
            },
            Comment {
                entry: make_entry(
                    "t-unrelated",
                    "alex",
                    "Unrelated root",
                    Some("kai"),
                    TIME - 30,
                ),
                resolved: false,
                replies: vec![Reply {
                    entry: make_entry(
                        "r-unrelated",
                        "sam",
                        "Also unrelated",
                        Some("kai"),
                        TIME - 29,
                    ),
                    comment_id: "t-unrelated".into(),
                }],
            },
        ];

        let desktop = Desktop::open_with(
            ui_tokens::ThemeMode::Light,
            DiscussionPorts {
                threads: Some(threads),
                ..Default::default()
            },
            Box::new(DiscussionPorts::default()),
        );
        // Before enabling filter, all 4 threads are visible.
        for id in [
            "desktop.comments.thread.t-authored",
            "desktop.comments.thread.t-root-mention",
            "desktop.comments.thread.t-reply-mention",
            "desktop.comments.thread.t-unrelated",
        ] {
            assert!(desktop.has(id), "expected {id} before filter");
        }

        // Toggle "Only my replies & mentions".
        desktop.click("desktop.comments.filter");
        desktop.click("desktop.comments.filter.mine");

        // Authored, root-mention, and reply-mention threads stay visible; unrelated is hidden.
        assert!(desktop.has("desktop.comments.thread.t-authored"));
        assert!(desktop.has("desktop.comments.thread.t-root-mention"));
        assert!(desktop.has("desktop.comments.thread.t-reply-mention"));
        assert!(!desktop.has("desktop.comments.thread.t-unrelated"));

        // Inside surviving threads, only replies authored by or mentioning `lin` remain.
        assert!(!desktop.has("desktop.comments.entry.r-authored-other"));
        assert!(desktop.has("desktop.comments.entry.r-authored-mention"));
        assert!(!desktop.has("desktop.comments.entry.r-root-other"));
        assert!(!desktop.has("desktop.comments.entry.r-reply-other"));
        assert!(desktop.has("desktop.comments.entry.r-reply-ping"));
    }
}
