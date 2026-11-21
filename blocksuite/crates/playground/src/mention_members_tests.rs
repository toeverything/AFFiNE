#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use std::sync::Arc;

    use blocksuite_editor::clipboard::{
        Slice, SliceBlock, read_slice, write_slice_with_blobs_and_mentions,
    };
    use blocksuite_editor::directory::{
        EditorDocMode, EditorDocSummary, EditorMemberSummary, InMemoryDocDirectory,
        MentionUserState, WorkspaceDocDirectory,
    };
    use blocksuite_editor::i18n::Locale;
    use blocksuite_editor::overlays::LinkedDocRowKind;
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{AppContext as _, KeyDownEvent, Keystroke, Modifiers, WindowOptions};
    use y_octo::{Any, TextDeltaOp, TextInsert};

    use crate::{MentionInsertedEvent, PlaygroundMode, PlaygroundTheme, PlaygroundView};
    use blocksuite_editor::editor_session::{DocPoint, DocumentSelection};

    fn key_event(key: &str, modifiers: Modifiers) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: key.to_string(),
                key_char: if key.len() == 1 {
                    Some(key.to_string())
                } else {
                    None
                },
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn mention_delta_op(member: &str, notification: Option<&str>) -> TextDeltaOp {
        let mut entries = vec![("member".to_string(), Any::String(member.to_string()))];
        if let Some(n) = notification {
            entries.push(("notification".to_string(), Any::String(n.to_string())));
        }
        let mut attrs = BTreeMap::new();
        attrs.insert(
            "mention".to_string(),
            Any::Object(Box::new(entries.into_iter().collect())),
        );
        TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".to_string()),
            format: Some(attrs),
        }
    }

    fn seed_fictitious_directory() -> InMemoryDocDirectory {
        let mut dir = InMemoryDocDirectory::default();
        dir.upsert(EditorDocSummary {
            id: "doc-roadmap".into(),
            title: "Q4 Product Roadmap".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 1_700_000_000_000,
        });
        dir.upsert(EditorDocSummary {
            id: "doc-notes".into(),
            title: "Design Review Notes".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 1_700_000_001_000,
        });
        for (id, name) in [
            ("member-lin", "Lin Chen"),
            ("member-alex", "Alex Rivera"),
            ("member-sam", "Sam Patel"),
            ("member-morgan", "Morgan Wu"),
            ("member-taylor", "Taylor Kim"),
        ] {
            dir.upsert_member(EditorMemberSummary {
                id: id.into(),
                name: name.into(),
                avatar_url: None,
            });
        }
        dir.set_mention_user_state("member-inactive", MentionUserState::Removed);
        dir.set_mention_user_state("member-loading", MentionUserState::Loading);
        dir
    }

    fn reset_note_with_blocks(
        view: &mut PlaygroundView,
        blocks: Vec<(&str, BlockSpec)>,
        base_time: u64,
    ) -> String {
        let page = view.page_mut().unwrap();
        let snap = page.read_page_snapshot().unwrap();
        let note = snap
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|c| c.is_page_visible_note())
            .unwrap();
        let note_id = note.id.clone();
        let mut t = base_time;
        for c in &note.children {
            t += 1;
            let _ = page.delete_block_subtree(&note_id, &c.id, t);
        }
        for (id, spec) in blocks {
            t += 1;
            page.add_block(id, spec, Some(&note_id), None, t).unwrap();
        }
        note_id
    }

    fn sync_view_snapshot(view: &mut PlaygroundView) {
        view.snapshot = view
            .page()
            .and_then(|p| p.read_page_snapshot().ok())
            .map(Arc::new);
    }

    #[test]
    fn mention_at_menu_group_order_fold_and_callback() {
        let platform = ui::HeadlessPlatform::new(1040, 760, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();

        let events: Rc<RefCell<Vec<MentionInsertedEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_cb = events.clone();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                reset_note_with_blocks(
                    view,
                    vec![(
                        "p1",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Hello ".into(),
                        },
                    )],
                    100,
                );
                sync_view_snapshot(view);

                // 1. Empty members -> Mention Members group hidden.
                view.set_doc_directory(Box::new(InMemoryDocDirectory::default()));
                view.open_typed_linked_doc_menu("p1".to_string(), 6, cx);
                let menu = view.overlays.linked_doc_menu().expect("menu open");
                assert!(
                    !menu
                        .rows()
                        .iter()
                        .any(|r| matches!(r, LinkedDocRowKind::Member(_)))
                );
                view.editor_key_down(&key_event("escape", Modifiers::default()), w, cx);
                assert!(view.overlays.linked_doc_menu().is_none());

                // 2. Seed 5 fictitious members + 2 docs -> check order, maxDisplay=3, MoreMembers.
                view.set_doc_directory(Box::new(seed_fictitious_directory()));
                view.set_mention_inserted_handler(Some(Box::new(move |ev, _, _| events_cb.borrow_mut().push(ev))));

                // Insert "@" in p1 then open menu at '@' (offset 6).
                view.page_mut()
                    .unwrap()
                    .apply_text_delta(
                        "p1",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 6,
                                format: None,
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text("@".into()),
                                format: None,
                            },
                        ],
                        200,
                    )
                    .unwrap();
                sync_view_snapshot(view);
                view.change_selection(DocumentSelection::caret(DocPoint::new("p1", 7)), w, cx);
                view.open_typed_linked_doc_menu("p1".to_string(), 6, cx);
                let menu = view.overlays.linked_doc_menu().expect("menu open");
                assert_eq!(menu.visible_member_count(), 3);
                assert!(menu.has_more_members_row());
                assert_eq!(menu.more_members_count_text(), "2");

                let rows = menu.rows();
                let first_doc = rows
                    .iter()
                    .position(|r| matches!(r, LinkedDocRowKind::Doc(_)))
                    .unwrap();
                let first_member = rows
                    .iter()
                    .position(|r| matches!(r, LinkedDocRowKind::Member(_)))
                    .unwrap();
                let more_members = rows
                    .iter()
                    .position(|r| matches!(r, LinkedDocRowKind::MoreMembers))
                    .unwrap();
                let first_journal = rows
                    .iter()
                    .position(|r| matches!(r, LinkedDocRowKind::Journal(_)))
                    .unwrap();
                let create_page = rows
                    .iter()
                    .position(|r| matches!(r, LinkedDocRowKind::CreatePage))
                    .unwrap();
                assert!(first_doc < first_member);
                assert!(first_member < more_members);
                assert!(more_members < first_journal);
                assert!(first_journal < create_page);

                // Expand MoreMembers independently of docs expanded.
                view.overlays.linked_doc_menu_mut().unwrap().selected = more_members;
                view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
                let menu_after_expand = view.overlays.linked_doc_menu().expect("menu stays open");
                assert!(menu_after_expand.members_expanded);
                assert!(!menu_after_expand.expanded);
                assert_eq!(menu_after_expand.visible_member_count(), 5);
                assert!(!menu_after_expand.has_more_members_row());

                // Select Member(1) = Alex Rivera and press Enter.
                let alex_idx = menu_after_expand
                    .rows()
                    .iter()
                    .position(|r| matches!(r, LinkedDocRowKind::Member(1)))
                    .unwrap();
                view.overlays.linked_doc_menu_mut().unwrap().selected = alex_idx;
                view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
                assert!(view.overlays.linked_doc_menu().is_none());

                // Verify CRDT delta has 1 UTF-16 ' ' with mention.member == "member-alex"
                let (rt, _) = view.page().unwrap().read_editable_text("p1").unwrap();
                assert_eq!(rt.plain, "Hello  ");
                let has_alex = rt.delta.iter().any(|op| {
                    matches!(
                        op,
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text(s),
                            format: Some(attrs),
                        } if s == " "
                            && matches!(
                                attrs.get("mention"),
                                Some(Any::Object(m))
                                    if matches!(m.get("member"), Some(Any::String(id)) if id == "member-alex")
                            )
                    )
                });
                assert!(
                    has_alex,
                    "expected mention attr for member-alex, got {:?}",
                    rt.delta
                );

                // Verify caret lands at offset 7 (6 + 1)
                let sel = view.editor.selection.as_ref().expect("selection");
                assert_eq!(sel.focus.block_id, "p1");
                assert_eq!(sel.focus.offset(), 7);

                // Verify host callback fired with exact payload
                let fired = events.borrow();
                assert_eq!(fired.len(), 1);
                assert_eq!(fired[0].block_id, "p1");
                assert_eq!(fired[0].table_cell, None);
                assert_eq!(fired[0].utf16_offset, 6);
                assert_eq!(fired[0].member_id, "member-alex");
                assert_eq!(fired[0].mode, PlaygroundMode::Page);
            })
            .unwrap();
        });
        hw.request_frame();
    }

    #[test]
    fn mention_clipboard_plain_markdown_and_slice_roundtrip() {
        let platform = ui::HeadlessPlatform::new(400, 300, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|_| {});
        let dir = seed_fictitious_directory();

        let mut props = BTreeMap::new();
        props.insert(
            "text".to_string(),
            serde_json::json!({
                "$blocksuite:internal:text$": true,
                "delta": [
                    { "insert": "Ping " },
                    { "insert": " ", "attributes": { "mention": { "member": "member-lin", "notification": "notif-99" } } },
                    { "insert": " and " },
                    { "insert": " ", "attributes": { "mention": { "member": "member-inactive" } } },
                ]
            }),
        );
        let slice = Slice {
            kind: "slice".into(),
            content: vec![SliceBlock {
                kind: "block".into(),
                id: "b1".into(),
                flavour: "affine:paragraph".into(),
                version: Some(1),
                props,
                children: Vec::new(),
            }],
            page_id: "doc-1".into(),
            workspace_id: "ws-1".into(),
        };

        let resolver = |uid: &str| dir.resolve_mention_user(uid);
        let md = blocksuite_editor::clipboard::markdown::slice_to_markdown_with_mentions(
            &slice,
            &|_| None,
            &resolver,
            Locale::En,
        );
        assert!(md.contains("@Lin Chen"), "markdown was: {md}");
        assert!(md.contains("@Inactive Member"), "markdown was: {md}");

        app.update(|cx| {
            let skipped =
                write_slice_with_blobs_and_mentions(&slice, |_| None, &resolver, Locale::En, cx);
            assert_eq!(skipped, 0);
            let item = cx.read_from_clipboard().expect("clipboard item");
            let plain = item.text().unwrap_or_default();
            assert!(plain.contains("@Lin Chen"), "plain text was: {plain}");
            assert!(
                plain.contains("@Inactive Member"),
                "plain text was: {plain}"
            );

            // Round-trip via read_slice preserves mention + notification
            let roundtripped = read_slice(&item).expect("slice roundtrip");
            let delta = roundtripped.0.content[0].delta();
            let found_notif = delta.iter().any(|op| {
                matches!(
                    op,
                    TextDeltaOp::Insert { format: Some(attrs), .. }
                    if matches!(
                        attrs.get("mention"),
                        Some(Any::Object(m))
                        if matches!(m.get("member"), Some(Any::String(id)) if id == "member-lin")
                            && matches!(m.get("notification"), Some(Any::String(n)) if n == "notif-99")
                    )
                )
            });
            assert!(
                found_notif,
                "notification lost in clipboard roundtrip: {delta:?}"
            );
        });
    }

    #[test]
    fn mention_4096_plain_paragraphs_zero_regression_and_targeted_relayout() {
        let platform = ui::HeadlessPlatform::new(1040, 760, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, _cx| {
                let mut dir = InMemoryDocDirectory::default();
                dir.set_mention_user_state("member-lin", MentionUserState::Loading);
                view.set_doc_directory(Box::new(dir.clone()));

                let mut blocks = Vec::with_capacity(4097);
                for i in 0..4096 {
                    blocks.push((
                        format!("plain-{i}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!("Paragraph line {i}"),
                        },
                    ));
                }
                let page = view.page_mut().unwrap();
                let snap = page.read_page_snapshot().unwrap();
                let note = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|c| c.is_page_visible_note())
                    .unwrap();
                let note_id = note.id.clone();
                let mut t = 100u64;
                for c in &note.children {
                    t += 1;
                    let _ = page.delete_block_subtree(&note_id, &c.id, t);
                }
                for (id, spec) in blocks {
                    t += 1;
                    page.add_block(&id, spec, Some(&note_id), None, t).unwrap();
                }
                t += 1;
                page.add_block(
                    "mention-p",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Owner: ".into(),
                    },
                    Some(&note_id),
                    None,
                    t,
                )
                .unwrap();
                t += 1;
                page.apply_text_delta(
                    "mention-p",
                    "prop:text",
                    &[
                        TextDeltaOp::Retain {
                            retain: 7,
                            format: None,
                        },
                        mention_delta_op("member-lin", None),
                    ],
                    t,
                )
                .unwrap();
                sync_view_snapshot(view);

                let initial = view.ensure_layout(680.0, w).unwrap();
                let plain0_before = initial.block("plain-0").unwrap().body.clone();
                let plain2000_before = initial.block("plain-2000").unwrap().body.clone();
                let mention_before = initial.block("mention-p").unwrap().body.clone();

                // Transition member-lin: Loading -> Found
                dir.set_mention_user_state(
                    "member-lin",
                    MentionUserState::Found {
                        name: "Lin Chen".into(),
                    },
                );
                view.set_doc_directory(Box::new(dir));

                let updated = view.ensure_layout(680.0, w).unwrap();
                assert_eq!(
                    updated.stats.laid_out, 1,
                    "only the 1 mention paragraph should relayout, got {}",
                    updated.stats.laid_out
                );
                assert!(Rc::ptr_eq(
                    &plain0_before,
                    &updated.block("plain-0").unwrap().body
                ));
                assert!(Rc::ptr_eq(
                    &plain2000_before,
                    &updated.block("plain-2000").unwrap().body
                ));
                assert!(!Rc::ptr_eq(
                    &mention_before,
                    &updated.block("mention-p").unwrap().body
                ));
            })
            .unwrap();
        });
    }

    #[test]
    fn mention_members_visual_evidence_light_and_dark() {
        let dir_out = std::env::var("BS_RENDER_EVIDENCE_DIR").ok();
        for (suffix, theme) in [
            ("light", PlaygroundTheme::Light),
            ("dark", PlaygroundTheme::Dark),
        ] {
            let platform = ui::HeadlessPlatform::new(1040, 760, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(WindowOptions::default(), |_, cx| {
                        cx.new(PlaygroundView::new)
                    })
                })
                .unwrap();
            let hw = platform.windows().into_iter().next().unwrap();

            app.update(|cx| {
                win.update(cx, |view, w, cx| {
                    view.set_theme(theme, cx);
                    view.set_doc_directory(Box::new(seed_fictitious_directory()));
                    reset_note_with_blocks(
                        view,
                        vec![
                            (
                                "h1",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::H2,
                                    text: "Inline @Mention Members (Slice 1)".into(),
                                },
                            ),
                            (
                                "p-states",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "States: ".into(),
                                },
                            ),
                            (
                                "p-selected",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Selected mention pill: ".into(),
                                },
                            ),
                            (
                                "p-menu",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Assign reviewer @".into(),
                                },
                            ),
                        ],
                        100,
                    );
                    let page = view.page_mut().unwrap();
                    page.apply_text_delta(
                        "p-states",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 8,
                                format: None,
                            },
                            mention_delta_op("member-lin", None),
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text("  ·  ".into()),
                                format: None,
                            },
                            mention_delta_op("member-inactive", None),
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text("  ·  ".into()),
                                format: None,
                            },
                            mention_delta_op("member-unknown", None),
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text("  ·  ".into()),
                                format: None,
                            },
                            mention_delta_op("member-loading", None),
                        ],
                        200,
                    )
                    .unwrap();
                    page.apply_text_delta(
                        "p-selected",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 23,
                                format: None,
                            },
                            mention_delta_op("member-alex", None),
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text(" (hover/selection highlight)".into()),
                                format: None,
                            },
                        ],
                        201,
                    )
                    .unwrap();
                    sync_view_snapshot(view);
                    // Open @ menu on p-menu at '@' (utf16 offset 16) and settle enter animation
                    view.change_selection(
                        DocumentSelection::caret(DocPoint::new("p-menu", 17)),
                        w,
                        cx,
                    );
                    // Hover @Alex Rivera in p-selected so the mention pill renders --affine-hover-color
                    view.editor.block_selection = vec!["p-selected".into()];
                    view.open_typed_linked_doc_menu("p-menu".to_string(), 16, cx);
                    if let Some(menu) = view.overlays.linked_doc_menu_mut() {
                        menu.presence = blocksuite_editor::overlays::Presence::opening(-10_000.0);
                    }
                    let _ = view.ensure_layout(680.0, w);
                })
                .unwrap();
            });
            hw.request_frame();
            if let Some(ref out_dir) = dir_out {
                let _ = std::fs::create_dir_all(out_dir);
                app.update(|cx| {
                    win.update(cx, |_, window, _| {
                        let img = window.render_to_image().expect("render_to_image");
                        img.save(format!("{out_dir}/w14g_mention_{suffix}.png"))
                            .expect("save png");
                    })
                    .unwrap();
                });
            }
        }
    }

    // ============================================================================
    // W14-G v2 Regression Tests (Items 1–6)
    // ============================================================================

    struct CountingDirectory {
        inner: Arc<std::sync::RwLock<InMemoryDocDirectory>>,
        resolve_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl CountingDirectory {
        fn new(
            inner: InMemoryDocDirectory,
        ) -> (
            Self,
            Arc<std::sync::RwLock<InMemoryDocDirectory>>,
            Arc<std::sync::atomic::AtomicUsize>,
        ) {
            let shared = Arc::new(std::sync::RwLock::new(inner));
            let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            (
                Self {
                    inner: Arc::clone(&shared),
                    resolve_calls: Arc::clone(&counter),
                },
                shared,
                counter,
            )
        }
    }

    impl WorkspaceDocDirectory for CountingDirectory {
        fn query_linked_docs(
            &self,
            req: &blocksuite_editor::directory::DocQueryRequest,
        ) -> Result<
            blocksuite_editor::directory::DocQueryPage,
            blocksuite_editor::directory::DirectoryError,
        > {
            self.inner.read().unwrap().query_linked_docs(req)
        }

        fn rename_doc_title(
            &mut self,
            id: &blocksuite_editor::directory::EditorDocId,
            title: &str,
        ) -> Result<EditorDocSummary, blocksuite_editor::directory::DirectoryError> {
            self.inner.write().unwrap().rename_doc_title(id, title)
        }

        fn create_linked_doc(
            &mut self,
            title: &str,
            mode: EditorDocMode,
            intent_id: Option<&str>,
        ) -> Result<EditorDocSummary, blocksuite_editor::directory::DirectoryError> {
            self.inner
                .write()
                .unwrap()
                .create_linked_doc(title, mode, intent_id)
        }

        fn has_create_intent(&self, intent_id: &str) -> bool {
            self.inner.read().unwrap().has_create_intent(intent_id)
        }

        fn is_create_intent_linked(&self, intent_id: &str) -> bool {
            self.inner
                .read()
                .unwrap()
                .is_create_intent_linked(intent_id)
        }

        fn mark_create_intent_linked(&mut self, intent_id: &str) {
            self.inner
                .write()
                .unwrap()
                .mark_create_intent_linked(intent_id);
        }

        fn mark_doc_root_registered(&mut self, id: &blocksuite_editor::directory::EditorDocId) {
            self.inner.write().unwrap().mark_doc_root_registered(id);
        }

        fn doc_display(
            &self,
            id: &blocksuite_editor::directory::EditorDocId,
        ) -> Option<blocksuite_editor::directory::EditorDocDisplay> {
            self.inner.read().unwrap().doc_display(id)
        }

        fn doc_snapshot(
            &self,
            id: &blocksuite_editor::directory::EditorDocId,
        ) -> Option<Arc<blocksuite_playground_doc::read::PageSnapshot>> {
            self.inner.read().unwrap().doc_snapshot(id)
        }

        fn doc_preview(
            &self,
            id: &blocksuite_editor::directory::EditorDocId,
        ) -> Option<blocksuite_editor::directory::EditorDocPreview> {
            self.inner.read().unwrap().doc_preview(id)
        }

        fn search_members(&self, query: &str) -> Vec<EditorMemberSummary> {
            self.inner.read().unwrap().search_members(query)
        }

        fn resolve_mention_user(&self, user_id: &str) -> MentionUserState {
            self.resolve_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.read().unwrap().resolve_mention_user(user_id)
        }

        fn members_revision(&self) -> u64 {
            self.inner.read().unwrap().members_revision()
        }
    }

    fn mention_states_in_block(
        layout: &blocksuite_editor::block_flow::FlowLayout,
        block_id: &str,
    ) -> Vec<blocksuite_editor::rich_text::MentionVisualState> {
        let block = layout.block(block_id).expect("block in layout");
        let Some(text) = block.body.text.as_ref() else {
            return Vec::new();
        };
        let blocksuite_editor::block_flow::FlowTextLayout::Rich(rich) = &text.layout else {
            return Vec::new();
        };
        rich.inline_decorations()
            .iter()
            .filter_map(|d| match d.kind {
                blocksuite_editor::rich_text::DecorationKind::MentionChip(_, state) => Some(state),
                _ => None,
            })
            .collect()
    }

    macro_rules! setup_test_playground {
        ($platform:ident, $app:ident, $win:ident, $hw:ident) => {
            let $platform = ui::HeadlessPlatform::new(1040, 760, 1.0);
            let $app = ui::Application::with_platform($platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let $win = $app
                .update(|cx| {
                    cx.open_window(WindowOptions::default(), |_, cx| {
                        cx.new(PlaygroundView::new)
                    })
                })
                .unwrap();
            let $hw = $platform.windows().into_iter().next().unwrap();
        };
    }

    #[test]
    fn mention_v2_directory_swap_same_members_rev_refreshes_layout() {
        setup_test_playground!(_platform, app, win, _hw);

        let mut dir_a = InMemoryDocDirectory::default();
        for _ in 0..5 {
            dir_a.set_mention_user_state("member-lin", MentionUserState::Loading);
        }
        assert_eq!(dir_a.members_revision(), 5);

        let mut dir_b = InMemoryDocDirectory::default();
        for _ in 0..4 {
            dir_b.set_mention_user_state("member-lin", MentionUserState::Loading);
        }
        dir_b.set_mention_user_state(
            "member-lin",
            MentionUserState::Found {
                name: "Lin Chen".into(),
            },
        );
        assert_eq!(dir_b.members_revision(), 5);

        app.update(|cx| {
            win.update(cx, |view, w, _cx| {
                view.set_doc_directory(Box::new(dir_a));
                reset_note_with_blocks(
                    view,
                    vec![(
                        "p-swap",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Ping ".into(),
                        },
                    )],
                    100,
                );
                view.page_mut()
                    .unwrap()
                    .apply_text_delta(
                        "p-swap",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 5,
                                format: None,
                            },
                            mention_delta_op("member-lin", None),
                        ],
                        200,
                    )
                    .unwrap();
                sync_view_snapshot(view);

                let layout1 = view.ensure_layout(680.0, w).unwrap();
                assert_eq!(
                    mention_states_in_block(&layout1, "p-swap"),
                    vec![blocksuite_editor::rich_text::MentionVisualState::Loading]
                );

                // Swap to a distinct directory instance with IDENTICAL members_revision == 5
                view.set_doc_directory(Box::new(dir_b));
                let layout2 = view.ensure_layout(680.0, w).unwrap();
                assert_eq!(
                    mention_states_in_block(&layout2, "p-swap"),
                    vec![blocksuite_editor::rich_text::MentionVisualState::Default]
                );
            })
            .unwrap();
        });
    }

    #[test]
    fn mention_v2_4096_plain_zero_scan_across_all_member_states() {
        setup_test_playground!(_platform, app, win, _hw);

        let mut inner = InMemoryDocDirectory::default();
        inner.set_mention_user_state("member-lin", MentionUserState::Loading);
        let (counting, shared_dir, resolve_counter) = CountingDirectory::new(inner);

        app.update(|cx| {
            win.update(cx, |view, w, _cx| {
                view.set_doc_directory(Box::new(counting));

                let page = view.page_mut().unwrap();
                let snap = page.read_page_snapshot().unwrap();
                let note = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|c| c.is_page_visible_note())
                    .unwrap();
                let note_id = note.id.clone();
                let mut t = 100u64;
                for c in &note.children {
                    t += 1;
                    let _ = page.delete_block_subtree(&note_id, &c.id, t);
                }
                for i in 0..4096 {
                    t += 1;
                    page.add_block(
                        &format!("plain-{i}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!("Plain paragraph {i}"),
                        },
                        Some(&note_id),
                        None,
                        t,
                    )
                    .unwrap();
                }
                t += 1;
                page.add_block(
                    "p-mention",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Owner: ".into(),
                    },
                    Some(&note_id),
                    None,
                    t,
                )
                .unwrap();
                t += 1;
                page.apply_text_delta(
                    "p-mention",
                    "prop:text",
                    &[
                        TextDeltaOp::Retain {
                            retain: 7,
                            format: None,
                        },
                        mention_delta_op("member-lin", None),
                    ],
                    t,
                )
                .unwrap();
                sync_view_snapshot(view);

                let base = view.ensure_layout(680.0, w).unwrap();
                assert_eq!(
                    mention_states_in_block(&base, "p-mention"),
                    vec![blocksuite_editor::rich_text::MentionVisualState::Loading]
                );
                let plain_0_body = base.block("plain-0").unwrap().body.clone();
                let plain_4095_body = base.block("plain-4095").unwrap().body.clone();
                resolve_counter.store(0, std::sync::atomic::Ordering::SeqCst);

                let states = [
                    (
                        MentionUserState::Found {
                            name: "Lin Chen".into(),
                        },
                        blocksuite_editor::rich_text::MentionVisualState::Default,
                    ),
                    (
                        MentionUserState::Removed,
                        blocksuite_editor::rich_text::MentionVisualState::Removed,
                    ),
                    (
                        MentionUserState::Unknown,
                        blocksuite_editor::rich_text::MentionVisualState::Unknown,
                    ),
                    (
                        MentionUserState::Loading,
                        blocksuite_editor::rich_text::MentionVisualState::Loading,
                    ),
                ];
                for (state, expected_visual) in states {
                    shared_dir
                        .write()
                        .unwrap()
                        .set_mention_user_state("member-lin", state);
                    let next = view.ensure_layout(680.0, w).unwrap();
                    assert!(
                        next.stats.reused >= 4096,
                        "expected >= 4096 reused blocks, got {:?}",
                        next.stats
                    );
                    assert_eq!(
                        next.stats.laid_out, 1,
                        "expected exactly 1 relaid-out mention block, got {:?}",
                        next.stats
                    );
                    assert!(Rc::ptr_eq(
                        &plain_0_body,
                        &next.block("plain-0").unwrap().body
                    ));
                    assert!(Rc::ptr_eq(
                        &plain_4095_body,
                        &next.block("plain-4095").unwrap().body
                    ));
                    assert_eq!(
                        mention_states_in_block(&next, "p-mention"),
                        vec![expected_visual]
                    );
                    let calls = resolve_counter.swap(0, std::sync::atomic::Ordering::SeqCst);
                    assert!(
                        calls <= 4,
                        "expected O(1) resolve_mention_user calls (zero 4096 scan), got {calls}"
                    );
                }
            })
            .unwrap();
        });
    }

    #[test]
    fn mention_v2_copy_as_markdown_format_bar_and_edgeless_note() {
        setup_test_playground!(_platform, app, win, hw);
        let dir = seed_fictitious_directory();
        let note_id_holder: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
        let note_id_cb = Rc::clone(&note_id_holder);

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_doc_directory(Box::new(dir));
                let note_id = reset_note_with_blocks(
                    view,
                    vec![(
                        "p-md",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Hi !".into(),
                        },
                    )],
                    100,
                );
                *note_id_cb.borrow_mut() = note_id;
                view.page_mut()
                    .unwrap()
                    .apply_text_delta(
                        "p-md",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 3,
                                format: None,
                            },
                            mention_delta_op("member-lin", None),
                        ],
                        200,
                    )
                    .unwrap();
                sync_view_snapshot(view);
                let _ = view.ensure_layout(680.0, w);
                view.editor.selection = Some(DocumentSelection {
                    anchor: DocPoint::new("p-md", 0),
                    focus: DocPoint::new("p-md", 5),
                });
                let slice = view.clipboard_slice();
                view.copy_markdown(slice, cx);
                let clip = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                assert!(
                    clip.contains("@Lin Chen"),
                    "FormatBar copy_markdown got: {clip}"
                );
                assert!(
                    !clip.contains("@Unknown Member"),
                    "FormatBar copy_markdown fell back to Unknown Member: {clip}"
                );

                // Switch to Edgeless mode so painted_items populates on frame paint
                view.mode = PlaygroundMode::Edgeless;
                cx.notify();
            })
            .unwrap();
        });

        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |view, _w, cx| {
                let note_id = note_id_holder.borrow().clone();
                view.edgeless.authoring.selection = [note_id].into_iter().collect();
                cx.write_to_clipboard(ui::ClipboardItem::new_string("__sentinel__".into()));
                view.copy_element_markdown(cx);
                let clip2 = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                assert!(
                    clip2.contains("@Lin Chen"),
                    "Edgeless copy_element_markdown got: {clip2}"
                );
                assert!(
                    !clip2.contains("@Unknown Member"),
                    "Edgeless copy_element_markdown fell back to Unknown Member: {clip2}"
                );
            })
            .unwrap();
        });
    }

    #[test]
    fn mention_v2_edgeless_note_refreshes_on_members_rev_only() {
        setup_test_playground!(_platform, app, win, hw);
        let mut inner = InMemoryDocDirectory::default();
        inner.set_mention_user_state("member-lin", MentionUserState::Loading);
        let (counting, shared_dir, _counter) = CountingDirectory::new(inner);

        app.update(|cx| {
            win.update(cx, |view, _w, cx| {
                view.set_doc_directory(Box::new(counting));
                reset_note_with_blocks(
                    view,
                    vec![(
                        "p-edge",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Note ".into(),
                        },
                    )],
                    100,
                );
                view.page_mut()
                    .unwrap()
                    .apply_text_delta(
                        "p-edge",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 5,
                                format: None,
                            },
                            mention_delta_op("member-lin", None),
                        ],
                        200,
                    )
                    .unwrap();
                sync_view_snapshot(view);
                view.mode = PlaygroundMode::Edgeless;
                cx.notify();
            })
            .unwrap();
        });

        // Frame 1: Loading state
        hw.request_frame();
        let frame1 = app.update(|cx| {
            win.update(cx, |_, window, _| {
                window
                    .render_to_image()
                    .expect("render_to_image frame1")
                    .into_raw()
            })
            .unwrap()
        });

        // Bump ONLY members_revision() (doc_rev, env_rev, preview_rev all unchanged)
        shared_dir.write().unwrap().set_mention_user_state(
            "member-lin",
            MentionUserState::Found {
                name: "Lin Chen".into(),
            },
        );
        app.update(|cx| {
            win.update(cx, |_view, _w, cx| {
                cx.notify();
            })
            .unwrap();
        });

        // Frame 2: Found state must invalidate Edgeless NoteLayoutKey and repaint differently
        hw.request_frame();
        let frame2 = app.update(|cx| {
            win.update(cx, |_, window, _| {
                window
                    .render_to_image()
                    .expect("render_to_image frame2")
                    .into_raw()
            })
            .unwrap()
        });
        assert_ne!(
            frame1, frame2,
            "Edgeless Note must repaint when only members_revision() increments"
        );
    }

    #[test]
    fn mention_v2_cross_block_selection_forward_reverse_and_boundary() {
        setup_test_playground!(_platform, app, win, _hw);
        let dir = seed_fictitious_directory();

        app.update(|cx| {
            win.update(cx, |view, w, _cx| {
                view.set_doc_directory(Box::new(dir));
                reset_note_with_blocks(
                    view,
                    vec![
                        (
                            "p1",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "ab".into(),
                            },
                        ),
                        (
                            "p2",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: " mid".into(),
                            },
                        ),
                        (
                            "p3",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: " end".into(),
                            },
                        ),
                    ],
                    100,
                );
                let page = view.page_mut().unwrap();
                page.apply_text_delta(
                    "p1",
                    "prop:text",
                    &[
                        mention_delta_op("member-alex", None),
                        TextDeltaOp::Retain {
                            retain: 2,
                            format: None,
                        },
                        mention_delta_op("member-lin", None),
                    ],
                    201,
                )
                .unwrap();
                page.apply_text_delta(
                    "p2",
                    "prop:text",
                    &[mention_delta_op("member-lin", None)],
                    202,
                )
                .unwrap();
                page.apply_text_delta(
                    "p3",
                    "prop:text",
                    &[
                        mention_delta_op("member-lin", None),
                        TextDeltaOp::Retain {
                            retain: 4,
                            format: None,
                        },
                        mention_delta_op("member-alex", None),
                    ],
                    203,
                )
                .unwrap();
                sync_view_snapshot(view);
                let layout = view.ensure_layout(680.0, w).unwrap();

                // Forward selection: p1:2 -> p3:2
                view.editor.selection = Some(DocumentSelection {
                    anchor: DocPoint::new("p1", 2),
                    focus: DocPoint::new("p3", 2),
                });
                let mut paint_fwd = blocksuite_editor::block_flow::PagePaint::default();
                view.apply_selection_highlights(&layout, &mut paint_fwd);
                assert_eq!(paint_fwd.blocks["p1"].text_selection, Some(2..u64::MAX));
                assert_eq!(paint_fwd.blocks["p2"].text_selection, Some(0..u64::MAX));
                assert_eq!(paint_fwd.blocks["p3"].text_selection, Some(0..2));

                // Reverse selection: p3:2 -> p1:2 produces identical ordered ranges
                view.editor.selection = Some(DocumentSelection {
                    anchor: DocPoint::new("p3", 2),
                    focus: DocPoint::new("p1", 2),
                });
                let mut paint_rev = blocksuite_editor::block_flow::PagePaint::default();
                view.apply_selection_highlights(&layout, &mut paint_rev);
                assert_eq!(paint_rev.blocks["p1"].text_selection, Some(2..u64::MAX));
                assert_eq!(paint_rev.blocks["p2"].text_selection, Some(0..u64::MAX));
                assert_eq!(paint_rev.blocks["p3"].text_selection, Some(0..2));

                // Boundary selection ending at p3:0 must NOT highlight p3
                view.editor.selection = Some(DocumentSelection {
                    anchor: DocPoint::new("p1", 1),
                    focus: DocPoint::new("p3", 0),
                });
                let mut paint_boundary = blocksuite_editor::block_flow::PagePaint::default();
                view.apply_selection_highlights(&layout, &mut paint_boundary);
                assert_eq!(
                    paint_boundary.blocks["p1"].text_selection,
                    Some(1..u64::MAX)
                );
                assert_eq!(
                    paint_boundary.blocks["p2"].text_selection,
                    Some(0..u64::MAX)
                );
                assert!(!paint_boundary.blocks.contains_key("p3"));
            })
            .unwrap();
        });
    }

    #[test]
    fn mention_v2_zero_write_guard_clear_handler_and_undo_redo() {
        setup_test_playground!(_platform, app, win, _hw);
        let dir = seed_fictitious_directory();
        let events: Rc<RefCell<Vec<MentionInsertedEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_cb = Rc::clone(&events);

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_doc_directory(Box::new(dir));
                view.set_mention_inserted_handler(Some(Box::new(move |ev, _, _| {
                    events_cb.borrow_mut().push(ev);
                })));
                reset_note_with_blocks(
                    view,
                    vec![(
                        "p-guard",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Hello @".into(),
                        },
                    )],
                    100,
                );
                sync_view_snapshot(view);
                let _ = view.ensure_layout(680.0, w);

                // 1. Empty member_id rejected with 0 callbacks
                let ok = view
                    .insert_linked_doc_mention("p-guard", None, 6, 1, "", w, cx)
                    .expect("empty member_id should not error");
                assert!(!ok, "empty member_id must return false");
                assert!(events.borrow().is_empty());

                // 2. Deleted/missing table row Enter -> Ok(false), 0 callbacks
                let tbl_ok = view
                    .insert_table_cell_mention_chip(
                        "nonexistent-table",
                        "deleted-row",
                        "deleted-col",
                        0,
                        1,
                        "member-lin",
                        w,
                        cx,
                    )
                    .expect("missing table row should return Ok(false)");
                assert!(!tbl_ok);
                assert!(events.borrow().is_empty());

                // 3. Valid mention insert fires callback once; Undo + Redo does NOT re-fire
                let ok = view
                    .insert_linked_doc_mention("p-guard", None, 6, 1, "member-lin", w, cx)
                    .expect("valid mention insert");
                assert!(ok);
                assert_eq!(events.borrow().len(), 1);
                assert_eq!(events.borrow()[0].member_id, "member-lin");

                let mut cmd = Modifiers::default();
                cmd.platform = true;
                view.editor_key_down(&key_event("z", cmd), w, cx);
                let mut cmd_shift = cmd;
                cmd_shift.shift = true;
                view.editor_key_down(&key_event("z", cmd_shift), w, cx);
                assert_eq!(
                    events.borrow().len(),
                    1,
                    "Redo must not re-fire on_mention_inserted"
                );

                // 4. Clearing handler suppresses further callbacks while CRDT insert still succeeds
                view.set_mention_inserted_handler(None);
                view.page_mut()
                    .unwrap()
                    .apply_text_delta(
                        "p-guard",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 7,
                                format: None,
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text(" @".into()),
                                format: None,
                            },
                        ],
                        300,
                    )
                    .unwrap();
                sync_view_snapshot(view);
                let ok2 = view
                    .insert_linked_doc_mention("p-guard", None, 8, 1, "member-alex", w, cx)
                    .expect("insert after clearing handler");
                assert!(ok2);
                assert_eq!(events.borrow().len(), 1);
            })
            .unwrap();
        });
    }

    #[test]
    fn mention_v2_members_expanded_preserved_on_same_trimmed_query() {
        setup_test_playground!(_platform, app, win, _hw);
        let dir = seed_fictitious_directory();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_doc_directory(Box::new(dir));
                reset_note_with_blocks(
                    view,
                    vec![(
                        "p-exp",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "@a".into(),
                        },
                    )],
                    100,
                );
                sync_view_snapshot(view);
                let _ = view.ensure_layout(680.0, w);
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p-exp", 2)));
                view.open_typed_linked_doc_menu("p-exp".to_string(), 0, cx);
                view.sync_linked_doc_trigger(cx);
                if let Some(menu) = view.overlays.linked_doc_menu_mut() {
                    menu.members_expanded = true;
                }

                // Same trimmed query ("a " -> trim "a" == "a") keeps members_expanded = true
                view.page_mut()
                    .unwrap()
                    .apply_text_delta(
                        "p-exp",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 2,
                                format: None,
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text(" ".into()),
                                format: None,
                            },
                        ],
                        200,
                    )
                    .unwrap();
                sync_view_snapshot(view);
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p-exp", 3)));
                view.sync_linked_doc_trigger(cx);
                assert!(
                    view.overlays
                        .linked_doc_menu()
                        .is_some_and(|m| m.members_expanded),
                    "members_expanded must stay true for same trimmed query"
                );

                // Different trimmed query ("a l") resets members_expanded = false
                view.page_mut()
                    .unwrap()
                    .apply_text_delta(
                        "p-exp",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 3,
                                format: None,
                            },
                            TextDeltaOp::Insert {
                                insert: TextInsert::Text("l".into()),
                                format: None,
                            },
                        ],
                        201,
                    )
                    .unwrap();
                sync_view_snapshot(view);
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p-exp", 4)));
                view.sync_linked_doc_trigger(cx);
                assert!(
                    view.overlays
                        .linked_doc_menu()
                        .is_some_and(|m| !m.members_expanded),
                    "members_expanded must reset to false when trimmed query changes"
                );
            })
            .unwrap();
        });
    }

    #[test]
    fn mention_v3_split_splice_with_same_frame_member_change_refreshes_mention_block() {
        setup_test_playground!(_platform, app, win, _hw);
        let mut base_dir = InMemoryDocDirectory::default();
        base_dir.set_mention_user_state("u-lin", MentionUserState::Loading);
        let (dir, inner, _calls) = CountingDirectory::new(base_dir);

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_doc_directory(Box::new(dir));
                {
                    let page = view.page_mut().unwrap();
                    let snap = page.read_page_snapshot().unwrap();
                    let note = snap
                        .root
                        .as_ref()
                        .unwrap()
                        .children
                        .iter()
                        .find(|c| c.is_page_visible_note())
                        .unwrap();
                    let note_id = note.id.clone();
                    let mut t = 100u64;
                    for c in &note.children {
                        t += 1;
                        let _ = page.delete_block_subtree(&note_id, &c.id, t);
                    }
                    for (id, text) in [("p-a", "hello world"), ("p-b", "ping "), ("p-c", "tail")] {
                        t += 1;
                        page.add_block(
                            id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: text.into(),
                            },
                            Some(&note_id),
                            None,
                            t,
                        )
                        .unwrap();
                    }
                    t += 1;
                    page.apply_text_delta(
                        "p-b",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 5,
                                format: None,
                            },
                            mention_delta_op("u-lin", None),
                        ],
                        t,
                    )
                    .unwrap();
                }
                sync_view_snapshot(view);

                let layout0 = view.ensure_layout(680.0, w).expect("initial layout");
                assert_eq!(
                    mention_states_in_block(&layout0, "p-b"),
                    vec![blocksuite_editor::rich_text::MentionVisualState::Loading],
                    "initial state should be Loading"
                );
                drop(layout0);

                // Split p-a at offset 5 to arm pending_flow_splice (with dirty_text = None)
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p-a", 5)));
                view.editor_key_down(&key_event("enter", Modifiers::default()), w, cx);
                assert!(
                    view.pending_flow_splice.is_some(),
                    "Enter on p-a must arm pending_flow_splice"
                );
                assert!(
                    view.dirty_text.is_none(),
                    "structural split leaves dirty_text None"
                );

                // Same frame, before ensure_layout: u-lin resolves Loading -> Found
                inner.write().unwrap().upsert_member(EditorMemberSummary {
                    id: "u-lin".into(),
                    name: "Lin Chen".into(),
                    avatar_url: None,
                });

                let inc_layout = view.ensure_layout(680.0, w).expect("post-split layout");
                assert_eq!(
                    mention_states_in_block(&inc_layout, "p-b"),
                    vec![blocksuite_editor::rich_text::MentionVisualState::Default],
                    "p-b must refresh to Found (Default) instead of taking stale splice fast path"
                );

                // Compare against fresh full layout
                view.layout = None;
                view.flow = blocksuite_editor::block_flow::BlockFlow::default();
                let full_layout = view.ensure_layout(680.0, w).expect("full layout");
                assert_eq!(
                    mention_states_in_block(&inc_layout, "p-b"),
                    mention_states_in_block(&full_layout, "p-b"),
                );
            })
            .unwrap();
        });
    }

    #[test]
    fn mention_v3_embed_synced_doc_mention_refreshes_incrementally_matching_full_layout() {
        setup_test_playground!(_platform, app, win, _hw);
        let mut base_dir = InMemoryDocDirectory::default();
        base_dir.set_mention_user_state("u-lin", MentionUserState::Loading);
        let (dir, inner, _calls) = CountingDirectory::new(base_dir);

        app.update(|cx| {
            win.update(cx, |view, w, _cx| {
                // 1. Build target doc snapshot with a mention paragraph via the view's PageSession
                let target_snap = {
                    let page = view.page_mut().unwrap();
                    let snap = page.read_page_snapshot().unwrap();
                    let note = snap
                        .root
                        .as_ref()
                        .unwrap()
                        .children
                        .iter()
                        .find(|c| c.is_page_visible_note())
                        .unwrap();
                    let note_id = note.id.clone();
                    let mut t = 100u64;
                    for c in &note.children {
                        t += 1;
                        let _ = page.delete_block_subtree(&note_id, &c.id, t);
                    }
                    t += 1;
                    page.add_block(
                        "target-p",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "synced ".into(),
                        },
                        Some(&note_id),
                        None,
                        t,
                    )
                    .unwrap();
                    t += 1;
                    page.apply_text_delta(
                        "target-p",
                        "prop:text",
                        &[
                            TextDeltaOp::Retain {
                                retain: 7,
                                format: None,
                            },
                            mention_delta_op("u-lin", None),
                        ],
                        t,
                    )
                    .unwrap();
                    let mut s = page.read_page_snapshot().unwrap();
                    s.doc_id = "doc-target".into();
                    s
                };
                inner.write().unwrap().upsert_snapshot(
                    blocksuite_editor::directory::EditorDocId::from("doc-target"),
                    Arc::new(target_snap),
                );

                // 2. Replace host note blocks with plain-top + affine:embed-synced-doc -> doc-target
                {
                    let page = view.page_mut().unwrap();
                    let snap = page.read_page_snapshot().unwrap();
                    let note = snap
                        .root
                        .as_ref()
                        .unwrap()
                        .children
                        .iter()
                        .find(|c| c.is_page_visible_note())
                        .unwrap();
                    let note_id = note.id.clone();
                    let mut t = 200u64;
                    for c in &note.children {
                        t += 1;
                        let _ = page.delete_block_subtree(&note_id, &c.id, t);
                    }
                    t += 1;
                    page.add_block(
                        "plain-top",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "plain top".into(),
                        },
                        Some(&note_id),
                        None,
                        t,
                    )
                    .unwrap();
                    t += 1;
                    page.add_block(
                        "embed-1",
                        BlockSpec::EmbedSyncedDoc {
                            page_id: "doc-target".into(),
                            caption: String::new(),
                        },
                        Some(&note_id),
                        None,
                        t,
                    )
                    .unwrap();
                }

                view.set_doc_directory(Box::new(dir));
                sync_view_snapshot(view);

                let layout0 = view.ensure_layout(680.0, w).expect("initial embed layout");
                assert!(
                    view.flow.mention_block_ids().any(|id| id == "embed-1"),
                    "embed-synced-doc containing a mention must be registered in mention_block_ids"
                );
                let plain0 = layout0
                    .block("plain-top")
                    .expect("plain-top in layout0")
                    .body
                    .clone();
                let embed0 = layout0
                    .block("embed-1")
                    .expect("embed-1 in layout0")
                    .body
                    .clone();

                // Resolve u-lin Loading -> Found and verify incremental refresh matches full layout
                inner.write().unwrap().upsert_member(EditorMemberSummary {
                    id: "u-lin".into(),
                    name: "Lin Chen".into(),
                    avatar_url: None,
                });

                let inc_layout = view
                    .ensure_layout(680.0, w)
                    .expect("incremental embed layout");
                let plain_inc = inc_layout
                    .block("plain-top")
                    .expect("plain-top in inc_layout");
                let embed_inc = inc_layout.block("embed-1").expect("embed-1 in inc_layout");
                assert!(
                    std::rc::Rc::ptr_eq(&plain0, &plain_inc.body),
                    "plain-top must be reused without relayout"
                );
                assert!(
                    !std::rc::Rc::ptr_eq(&embed0, &embed_inc.body),
                    "embed-1 body must be rebuilt incrementally when nested mention resolves"
                );

                // Compare against fresh full layout
                view.layout = None;
                view.flow = blocksuite_editor::block_flow::BlockFlow::default();
                let full_layout = view.ensure_layout(680.0, w).expect("full embed layout");
                let embed_full = full_layout
                    .block("embed-1")
                    .expect("embed-1 in full_layout");

                assert_eq!(
                    embed_inc.rect(),
                    embed_full.rect(),
                    "incremental embed rect must match full layout"
                );
                assert_eq!(
                    embed_inc.body.height, embed_full.body.height,
                    "incremental embed body height must match full layout"
                );
            })
            .unwrap();
        });
    }
}
