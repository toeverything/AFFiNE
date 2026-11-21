#[cfg(not(target_family = "wasm"))]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{AppContext as _, WindowOptions};

    use crate::{MentionInsertedEvent, PlaygroundView, directory::MentionUserState};

    #[test]
    fn member_only_refresh_keeps_document_and_environment_revisions() {
        let platform = ui::HeadlessPlatform::new(1040, 760, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let window = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        app.update(|cx| {
            window.update(cx, |view, _, cx| {
                let doc_revision = view.doc_rev();
                let env_revision = view.preview_revisions().0;
                let member_revision = view.doc_directory().members_revision();
                view.default_doc_directory
                    .set_mention_user_state("other", MentionUserState::Removed);
                view.notify_member_directory_changed(cx);
                assert!(view.doc_directory().members_revision() > member_revision);
                assert_eq!(view.doc_rev(), doc_revision);
                assert_eq!(view.preview_revisions().0, env_revision);
            })
        })
        .unwrap();
    }

    #[test]
    fn cold_and_warm_member_enter_agree_and_a_moved_selection_survives_results() {
        use blocksuite_editor::{
            directory::EditorMemberSummary,
            overlays::{LinkedDocRowKind, OverlayEvent},
        };
        use ui::{KeyDownEvent, Keystroke};

        let platform = ui::HeadlessPlatform::new(1040, 760, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        for (warm, moved) in [(false, false), (true, false), (false, true)] {
            let window = app
                .update(|cx| {
                    cx.open_window(WindowOptions::default(), |_, cx| {
                        cx.new(PlaygroundView::new)
                    })
                })
                .unwrap();
            app.update(|cx| {
                window.update(cx, |view, window, cx| {
                    let before = view.state.workspace.list_pages().unwrap().len();
                    let block_id = view
                        .page_snapshot()
                        .unwrap()
                        .root
                        .as_ref()
                        .unwrap()
                        .walk()
                        .find(|node| {
                            matches!(
                                node.content,
                                blocksuite_playground_doc::read::BlockContent::Paragraph { .. }
                            )
                        })
                        .unwrap()
                        .id
                        .clone();
                    let member = EditorMemberSummary {
                        id: "maya".into(),
                        name: "Maya Patel".into(),
                        avatar_url: None,
                    };
                    if warm {
                        view.default_doc_directory.upsert_member(member.clone());
                    }
                    view.dispatch_overlay(
                        OverlayEvent::OpenLinkedDocMenu {
                            block_id,
                            query: "Maya".into(),
                        },
                        window,
                        cx,
                    );
                    let key = |key: &str| KeyDownEvent {
                        keystroke: Keystroke {
                            key: key.into(),
                            ..Default::default()
                        },
                        is_held: false,
                        prefer_character_input: false,
                    };
                    if moved {
                        view.editor_key_down(&key("up"), window, cx);
                        view.editor_key_down(&key("down"), window, cx);
                    }
                    if !warm {
                        view.default_doc_directory.upsert_member(member);
                        view.notify_member_directory_changed(cx);
                    }
                    let menu = view.overlays.linked_doc_menu().unwrap();
                    let expected = if moved {
                        LinkedDocRowKind::CreatePage
                    } else {
                        LinkedDocRowKind::Member(0)
                    };
                    assert_eq!(
                        menu.rows()[menu.selected],
                        expected,
                        "warm={warm}, moved={moved}"
                    );
                    if !moved {
                        view.editor_key_down(&key("enter"), window, cx);
                        assert_eq!(view.state.workspace.list_pages().unwrap().len(), before);
                        assert!(view.mentioned_members().unwrap().contains("maya"));
                    }
                })
            })
            .unwrap();
        }
    }

    #[test]
    fn mention_notification_uses_original_page_instance_after_navigation() {
        let platform = ui::HeadlessPlatform::new(1040, 760, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let window = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        app.update(|cx| {
            window.update(cx, |view, window, cx| {
                let original = view.active_page_id().unwrap().to_owned();
                let block = view
                    .page_snapshot()
                    .unwrap()
                    .root
                    .iter()
                    .flat_map(|root| root.walk())
                    .find(|block| {
                        matches!(
                            block.content,
                            blocksuite_playground_doc::read::BlockContent::Paragraph { .. }
                        )
                    })
                    .unwrap()
                    .id
                    .clone();
                let offset = view
                    .page()
                    .unwrap()
                    .read_editable_text(&block)
                    .unwrap()
                    .0
                    .plain
                    .encode_utf16()
                    .count() as u64;
                let events = Rc::new(RefCell::new(Vec::<MentionInsertedEvent>::new()));
                let sink = events.clone();
                view.set_mention_inserted_handler(Some(Box::new(move |event, _, _| {
                    sink.borrow_mut().push(event)
                })));
                assert!(
                    view.insert_linked_doc_mention(&block, None, offset, 0, "other", window, cx)
                        .unwrap()
                );
                assert_eq!(events.borrow().len(), 1);
                let event = events.borrow()[0].clone();
                assert_eq!(event.doc_id, original);
                assert_eq!(event.page_instance, view.page().unwrap().instance_id());
                assert!(view.has_pending_mention(&event));

                view.state
                    .workspace
                    .create_page("another", "Another", 1000)
                    .unwrap();
                let page = view.state.workspace.ensure_page("another").unwrap();
                page.add_block(
                    &block,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Other page".into(),
                    },
                    None,
                    None,
                    1001,
                )
                .unwrap();
                view.set_active_page_id("another", cx);
                let other_revision = view.page().unwrap().revision();
                let mut stale = event.clone();
                stale.page_instance = view.page().unwrap().instance_id();
                assert!(
                    !view
                        .attach_mention_notification(&stale, "late", cx)
                        .unwrap()
                );
                assert_eq!(view.page().unwrap().revision(), other_revision);
                assert!(
                    view.attach_mention_notification(&event, "receipt", cx)
                        .unwrap()
                );
                assert_eq!(view.active_page_id(), Some("another"));
                assert_eq!(view.page().unwrap().revision(), other_revision);
                assert!(
                    !view
                        .state
                        .workspace
                        .page(&original)
                        .unwrap()
                        .has_pending_mention(&event.anchor)
                        .unwrap()
                );

                assert_eq!(events.borrow().len(), 1);
            })
        })
        .unwrap();
    }
}
