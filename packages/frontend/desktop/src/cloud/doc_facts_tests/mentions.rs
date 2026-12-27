use super::*;

impl Shell {
    fn open_mention_doc(&self) -> (String, String) {
        let doc = self.update(|view, cx| {
            let doc = view.state.store.create_doc(
                "Draft",
                affine_store::directory::DocMode::Page,
                None,
                20,
            );
            view.state
                .store
                .append_paragraph(&doc, "Excerpt", 21)
                .unwrap();
            let block = view.state.store.append_paragraph(&doc, "Body", 22).unwrap();
            view.state.open_doc_in_active_pane(&doc);
            view.attach_mention_members_port(Box::new(Members(self.foreground.clone())));
            cx.notify();
            (doc, block)
        });
        self._window.request_frame();
        self.platform.run_until_parked();
        doc
    }

    fn mention_editor(
        &self,
        f: impl FnOnce(
            &mut playground::PlaygroundView,
            &mut ui::Window,
            &mut Context<playground::PlaygroundView>,
        ),
    ) {
        self.mention_editor_at(false, f);
    }

    fn mention_editor_at(
        &self,
        peek: bool,
        f: impl FnOnce(
            &mut playground::PlaygroundView,
            &mut ui::Window,
            &mut Context<playground::PlaygroundView>,
        ),
    ) {
        self.app
            .update(|cx| {
                self.handle.update(cx, |shell, window, cx| {
                    let id = shell.state.split.active().id;
                    let editor = if peek {
                        shell.editor_host().peek_entity()
                    } else {
                        shell.editor_host().pane_entity(id)
                    }
                    .unwrap();
                    editor.update(cx, |editor, cx| f(editor, window, cx));
                    shell.sync_inline_mentions(cx);
                })
            })
            .unwrap();
        self.platform.run_until_parked();
    }
}

#[test]
fn avatar_changes_preserve_queued_mentions_but_workspace_return_drops_old_receipts() {
    use blocksuite_editor::overlays::OverlayEvent;
    for switch_workspace in [false, true] {
        let shell = Shell::open(Server::default(), false);
        let (doc, block) = shell.open_mention_doc();
        let open = |editor: &mut playground::PlaygroundView,
                    window: &mut ui::Window,
                    cx: &mut Context<playground::PlaygroundView>| {
            assert_eq!(editor.active_page_id(), Some(doc.as_str()));
            editor.dispatch_overlay(
                OverlayEvent::OpenLinkedDocMenu {
                    block_id: block.clone(),
                    query: "Bert".into(),
                },
                window,
                cx,
            );
        };
        shell.mention_editor(open);
        assert!(
            shell
                .foreground
                .log
                .borrow()
                .iter()
                .any(|entry| entry == "members:0")
        );
        shell.foreground.held.set(true);
        for index in 0..2 {
            shell.mention_editor(|editor, window, cx| {
                if index != 0 {
                    open(editor, window, cx);
                }
                assert_eq!(
                    editor.mention_menu_request().map(|(query, _)| query),
                    Some("Bert")
                );
                editor.dispatch_overlay(OverlayEvent::LinkedDocSelect(0), window, cx);
                assert!(editor.mentioned_members().unwrap().contains("bert"));
            });
            assert_eq!(shell.foreground.mention_calls.get(), 1);
        }
        shell.update(|view, cx| {
            if switch_workspace {
                shell.bind(view, 1);
                view.sync_inline_mentions(cx);
                shell.bind(view, 0);
                view.sync_inline_mentions(cx);
            } else {
                view.state
                    .store
                    .set_workspace_avatar_key("updated-avatar")
                    .unwrap();
                view.sync_inline_mentions(cx);
            }
        });
        shell.foreground.release();
        shell.platform.run_until_parked();
        assert_eq!(
            shell.foreground.mention_calls.get(),
            if switch_workspace { 1 } else { 2 }
        );
        shell.update(|view, _| {
            let page = view
                .state
                .store
                .get_doc(&doc)
                .unwrap()
                .try_session()
                .unwrap();
            let (_, delta) = page.read_editable_text(&block).unwrap();
            let mut receipts = delta
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|span| {
                    span.pointer("/attributes/mention/notification")
                        .and_then(serde_json::Value::as_str)
                })
                .collect::<Vec<_>>();
            receipts.sort_unstable();
            if switch_workspace {
                assert!(receipts.is_empty());
            } else {
                assert_eq!(receipts, ["notice-1", "notice-2"]);
            }
        });
    }
}

#[test]
fn shell_splice_plain_cloud_edit_adds_no_shell_render_for_stable_mention_demand() {
    use playground::editor_session::{DocPoint, DocumentSelection};
    use ui::PlatformWindow;
    let shell = Shell::open(Server::default(), false);
    let (doc, block) = shell.open_mention_doc();
    shell.mention_editor(|editor, window, cx| {
        editor.select_document_range(
            DocumentSelection::caret(DocPoint::new(&block, 4)),
            window,
            cx,
        );
    });
    shell._window.request_frame();
    shell.platform.run_until_parked();
    let type_letter = |letter: &str| {
        let mut window = shell._window.clone();
        let mut handler = window.take_input_handler().unwrap();
        handler.replace_text_in_range(None, letter);
        window.set_input_handler(handler);
        shell.platform.run_until_parked();
        shell._window.request_frame();
        shell.platform.run_until_parked();
    };
    type_letter("a");
    let before = crate::workbench::shell_splice_tests::shell_render_count();
    type_letter("b");
    assert_eq!(
        crate::workbench::shell_splice_tests::shell_render_count(),
        before
    );
    shell.update(|view, _| {
        let page = view
            .state
            .store
            .get_doc(&doc)
            .unwrap()
            .try_session()
            .unwrap();
        assert_eq!(page.read_editable_text(&block).unwrap().0.plain, "Bodyab");
    });
}

#[test]
fn mention_invites_recheck_access_and_keep_the_original_editor_scope() {
    use blocksuite_editor::overlays::OverlayEvent;
    use ui::{Modifiers, MouseButton, MouseDownEvent, PlatformInput, point, px};
    use ui_kit::MotionPolicy;

    for case in [
        "success",
        "no permission",
        "locked",
        "access changed",
        "peek",
        "stale prompt",
        "lock during resend",
        "lock and switch tab during resend",
        "leave after grant",
        "resend fails",
    ] {
        let shell = Shell::open(Server::default(), false);
        let server = &shell.foreground;
        server.deny_mention_once.set(true);
        server.manage_mention_users.set(case != "no permission");
        server.hold_mention_at.set(match case {
            "stale prompt" => 1,
            "lock during resend" | "lock and switch tab during resend" => 3,
            _ => 0,
        });
        server.hold_mention_grant.set(case == "leave after grant");
        server.fail_mention_resend.set(case == "resend fails");

        let (doc, block) = shell.open_mention_doc();
        let other = shell.update(|view, _| {
            view.state
                .store
                .create_doc("Other", affine_store::directory::DocMode::Page, None, 40)
        });
        let peek = case == "peek";
        if peek {
            shell.update(|view, cx| {
                view.state.open_doc_in_active_pane(&other);
                view.state.open_peek_view(&doc);
                cx.notify();
            });
            shell._window.request_frame();
            shell.platform.run_until_parked();
        }
        shell.mention_editor_at(peek, |editor, window, cx| {
            editor.dispatch_overlay(
                OverlayEvent::OpenLinkedDocMenu {
                    block_id: block.clone(),
                    query: "Bert".into(),
                },
                window,
                cx,
            );
        });
        shell.mention_editor_at(peek, |editor, window, cx| {
            editor.dispatch_overlay(OverlayEvent::LinkedDocSelect(0), window, cx);
        });
        let leave = || {
            shell.update(|view, cx| {
                view.state.open_doc_in_active_pane(&other);
                cx.notify();
            })
        };
        if case == "stale prompt" {
            leave();
            server.release();
            shell.platform.run_until_parked();
        }
        shell._window.request_frame();
        shell.platform.run_until_parked();
        let lock = |view: &mut DesktopShellView| {
            let pane = view.state.split.active();
            assert!(view.toggle_pane_lock(pane.id, pane.active_tab().id, &doc));
        };
        let center = shell.app.update(|cx| shell.handle.update(cx, |view, window, cx| {
            let entries = view.notification_state().entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
            assert_eq!(entries.len(), 1, "{case}");
            let notice = &entries[0].notification;
            if matches!(case, "no permission" | "stale prompt") {
                assert_eq!(notice.title.as_ref(), "Member not notified");
                assert!(notice.actions.is_empty());
                return None;
            }
            assert_eq!(notice.title.as_ref(), "Access needed");
            assert_eq!(notice.message.as_ref().unwrap().as_ref(),
                "Unknown does not have access to this doc, do you want to invite and notify them?");
            assert_eq!(notice.actions[0].label.as_ref(), "Invite");
            let card = window.frame_snapshot().elements["desktop.notify.card.0"].bounds;
            if case == "locked" {
                lock(view);
            }
            Some(point(px(card.x + card.width - 38.0), px(card.y + card.height - 30.0)))
        }).unwrap());
        if case == "stale prompt" {
            assert_eq!(server.mention_permission_reads.get(), 0);
        }
        server.mention_access_changed.set(case == "access changed");
        if let Some(position) = center {
            shell
                ._window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            shell.platform.run_until_parked();
        }
        if case == "lock during resend" {
            assert_eq!(server.mention_calls.get(), 3);
            shell.update(|view, _| lock(view));
            server.release();
            shell.platform.run_until_parked();
        }
        if case == "lock and switch tab during resend" {
            assert_eq!(server.mention_calls.get(), 3);
            let (pane, tab) = shell.update(|view, cx| {
                lock(view);
                let original = view.state.split.active();
                let from = (original.id, original.active_tab().id);
                view.state.open_header_doc_in_new_tab(&other);
                cx.notify();
                from
            });
            shell._window.request_frame();
            shell.platform.run_until_parked();
            shell.update(|view, _| {
                assert_ne!(view.state.split.active().active_tab().id, tab);
                assert!(view.is_pane_locked(pane, tab, &doc));
            });
            server.release();
            shell.platform.run_until_parked();
        }
        if case == "leave after grant" {
            assert_eq!(server.mention_calls.get(), 2);
            assert_eq!(server.mention_grants.borrow().len(), 1);
            leave();
            server.release();
            shell.platform.run_until_parked();
        }
        let (calls, grants, receipt, title) = match case {
            "success" | "peek" | "leave after grant" => {
                (3, 1, Some("notice-3"), Some("Invited and notified"))
            }
            "access changed" => (2, 0, Some("notice-2"), Some("Invited and notified")),
            "resend fails" => (
                3,
                1,
                None,
                Some("Access granted. The notification could not be sent."),
            ),
            "lock during resend" | "lock and switch tab during resend" => (3, 1, None, None),
            _ => (1, 0, None, None),
        };
        assert_eq!(server.mention_calls.get(), calls, "{case}");
        let granted = server.mention_grants.borrow();
        assert_eq!(granted.len(), grants, "{case}");
        if let Some(grant) = granted.first() {
            assert_eq!(grant.doc_id, doc);
            assert_eq!(grant.user_id, "bert");
        }
        shell.update(|view, cx| {
            let page = view
                .state
                .store
                .get_doc(&doc)
                .unwrap()
                .try_session()
                .unwrap();
            let (_, delta) = page.read_editable_text(&block).unwrap();
            let saved = delta.as_array().unwrap().iter().find_map(|span| {
                span.pointer("/attributes/mention/notification")
                    .and_then(serde_json::Value::as_str)
            });
            assert_eq!(saved, receipt, "{case}");
            if let Some(title) = title {
                let entries = view
                    .notification_state()
                    .entries(crate::motion::now_ms(cx), MotionPolicy::INSTANT);
                assert_eq!(entries[0].notification.title.as_ref(), title, "{case}");
            }
        });
    }
}

#[test]
fn member_panel_preserves_successful_capabilities_across_partial_read_failures() {
    use blocksuite_editor::overlays::OverlayEvent;
    let shell = Shell::open(Server::default(), false);
    let (_, block) = shell.open_mention_doc();
    shell.mention_editor(|editor, window, cx| {
        editor.dispatch_overlay(
            OverlayEvent::OpenLinkedDocMenu {
                block_id: block,
                query: String::new(),
            },
            window,
            cx,
        );
    });
    let check = |expected| {
        shell.mention_editor(|editor, _, _| {
            let menu = editor.overlays().linked_doc_menu().unwrap();
            assert_eq!(menu.can_invite_members, expected);
        });
    };
    shell.update(|view, cx| view.load_workspace_members(true, cx));
    check(true);

    shell.foreground.fail_workspace_capabilities.set(true);
    shell.update(|view, cx| view.load_workspace_members(true, cx));
    check(true);

    shell.foreground.fail_workspace_capabilities.set(false);
    shell.foreground.can_manage_workspace_users.set(Some(false));
    shell.foreground.failing_member_page.set(Some(0));
    shell.update(|view, cx| view.load_workspace_members(true, cx));
    check(false);
    shell.update(|view, _| assert!(view.collab.members.error.is_some()));
}
