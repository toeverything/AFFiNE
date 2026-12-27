//! Local-only collapse/expand override migration across start-of-line splits and Undo/Redo.

use std::collections::BTreeSet;

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot};

use crate::{PlaygroundView, block_flow::BlockFlow};

const MAX_SPLIT_COLLAPSE_LINKS: usize = 256;

fn migrate_local_collapse_pair(flow: &mut BlockFlow, from_id: &str, to_id: &str) -> bool {
    let mut moved = false;
    if flow.local_collapsed.remove(from_id) {
        flow.local_collapsed.insert(to_id.to_owned());
        moved = true;
    }
    if flow.local_expanded.remove(from_id) {
        flow.local_expanded.insert(to_id.to_owned());
        moved = true;
    }
    moved
}

fn resolve_undo_target<'a>(
    id: &str,
    links: &'a [(String, String)],
    prev_to_present: &[bool],
    snap: &PageSnapshot,
) -> Option<&'a str> {
    if snap.block(id).is_some() {
        return None;
    }
    let mut cur = id;
    for _ in 0..links.len() {
        let (_, (from, _)) = links.iter().enumerate().rev().find(|(idx, (_, to))| {
            to == cur
                && prev_to_present.get(*idx).copied().unwrap_or(false)
                && snap.block(to).is_none()
        })?;
        match snap.block(from) {
            Some(node) if !node.children.is_empty() => return Some(from.as_str()),
            Some(_) => return None,
            None => cur = from.as_str(),
        }
    }
    None
}

fn resolve_redo_target<'a>(
    id: &str,
    links: &'a [(String, String)],
    prev_to_present: &[bool],
    snap: &PageSnapshot,
) -> Option<&'a str> {
    if !snap.block(id).is_some_and(|node| node.children.is_empty()) {
        return None;
    }
    let mut cur = id;
    for _ in 0..links.len() {
        let (_, (_, to)) = links.iter().enumerate().rev().find(|(idx, (from, to))| {
            from == cur
                && !prev_to_present.get(*idx).copied().unwrap_or(true)
                && snap.block(to).is_some()
        })?;
        let node = snap.block(to)?;
        if !node.children.is_empty() {
            return Some(to.as_str());
        }
        cur = to.as_str();
    }
    None
}

fn migrate_history_set(
    set: &mut BTreeSet<String>,
    links: &[(String, String)],
    prev_to_present: &[bool],
    snap: &PageSnapshot,
    redo: bool,
) -> bool {
    let updates: Vec<(String, String)> = set
        .iter()
        .filter_map(|id| {
            let target = if redo {
                resolve_redo_target(id, links, prev_to_present, snap)
            } else {
                resolve_undo_target(id, links, prev_to_present, snap)
            }?;
            Some((id.clone(), target.to_owned()))
        })
        .collect();
    if updates.is_empty() {
        return false;
    }
    for (from, to) in updates {
        set.remove(&from);
        set.insert(to);
    }
    true
}

impl PlaygroundView {
    /// Migrate active local-only collapse/expand overrides from `from_id` to `to_id` after
    /// a start-of-line split that moved `from_id`'s children, and record `(from_id, to_id)`
    /// so Undo/Redo migrates active overrides in the matching direction.
    pub(super) fn record_split_local_collapse(
        &mut self,
        from_id: &str,
        to_id: &str,
        offset: u64,
        node: &BlockNode,
    ) {
        if offset != 0 || node.children.is_empty() {
            return;
        }
        let is_collapsed_heading = (self.flow.local_collapsed.contains(from_id)
            || matches!(
                node.content,
                BlockContent::Paragraph {
                    collapsed: true,
                    ..
                }
            ))
            && node.heading_level().is_some();
        if is_collapsed_heading {
            return;
        }
        migrate_local_collapse_pair(&mut self.flow, from_id, to_id);
        let links = &mut self.editor.split_collapse_links;
        if links.len() >= MAX_SPLIT_COLLAPSE_LINKS {
            links.remove(0);
        }
        links.push((from_id.to_owned(), to_id.to_owned()));
    }

    /// Record which `to_id` blocks in `split_collapse_links` exist in `self.snapshot`
    /// right before Undo/Redo refreshes the snapshot, without holding an `Arc<PageSnapshot>`
    /// across `refresh_document_with_label_history` (which relies on exclusive `Arc::get_mut`
    /// for in-place snapshot patching).
    pub(super) fn snapshot_split_link_presence(&self) -> Option<Vec<bool>> {
        if self.editor.split_collapse_links.is_empty()
            || (self.flow.local_collapsed.is_empty() && self.flow.local_expanded.is_empty())
        {
            return None;
        }
        let snap = self.snapshot.as_ref()?;
        Some(
            self.editor
                .split_collapse_links
                .iter()
                .map(|(_, to_id)| snap.block(to_id).is_some())
                .collect(),
        )
    }

    /// Migrate active local-only collapse/expand overrides after Undo/Redo refreshes
    /// `self.snapshot`, strictly before `prune_local_collapsed` removes missing IDs.
    /// Only edges whose `to` block was removed by this Undo or restored by this Redo
    /// (compared against `prev_to_present`) participate.
    pub(super) fn sync_split_local_collapse_on_history(
        &mut self,
        redo: bool,
        prev_to_present: &[bool],
    ) {
        if self.editor.split_collapse_links.is_empty()
            || (self.flow.local_collapsed.is_empty() && self.flow.local_expanded.is_empty())
        {
            return;
        }
        let Some(snap) = self.snapshot.as_ref() else {
            return;
        };
        let links = &self.editor.split_collapse_links;
        let moved = migrate_history_set(
            &mut self.flow.local_collapsed,
            links,
            prev_to_present,
            snap,
            redo,
        ) | migrate_history_set(
            &mut self.flow.local_expanded,
            links,
            prev_to_present,
            snap,
            redo,
        );
        if moved {
            self.env_rev = self.env_rev.wrapping_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, rc::Rc};

    use super::migrate_history_set;

    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ListType, ParagraphType},
    };
    use ui::{AppContext as _, KeyDownEvent, Keystroke, Modifiers};
    use y_octo::{Any, SessionValue};

    use crate::{
        DocState, HOME_PAGE_ID, PlaygroundView,
        editor_session::{DocPoint, DocumentSelection},
        register_bundled_fonts,
    };

    fn enter_key() -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers::default(),
                key: "enter".into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn text_and_collapsed(content: &BlockContent) -> (&str, bool) {
        match content {
            BlockContent::List {
                text, collapsed, ..
            }
            | BlockContent::Paragraph {
                text, collapsed, ..
            } => (text.plain.as_str(), *collapsed),
            other => panic!("unexpected content {other:?}"),
        }
    }

    fn open_collapsed_fixture(
        use_list: bool,
        prop_collapsed: bool,
        local_collapsed: bool,
        local_expanded: bool,
        with_sibling: bool,
    ) -> (
        Rc<ui::HeadlessPlatform>,
        ui::ApplicationHandle,
        ui::WindowHandle<PlaygroundView>,
        ui::HeadlessWindow,
    ) {
        let mut state = DocState::new(HOME_PAGE_ID, 605).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Collapsed Split", 0)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Collapsed Split".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                Some(0),
                1,
            )
            .unwrap();
            let parent_spec = if use_list {
                BlockSpec::List {
                    list_type: ListType::Toggle,
                    text: "Parent item".into(),
                    checked: false,
                    order: None,
                }
            } else {
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Parent item".into(),
                }
            };
            page.add_block("parent", parent_spec, Some("note"), Some(0), 2)
                .unwrap();
            page.add_block(
                "child",
                BlockSpec::List {
                    list_type: ListType::Bulleted,
                    text: "Nested child".into(),
                    checked: false,
                    order: None,
                },
                Some("parent"),
                Some(0),
                3,
            )
            .unwrap();
            if with_sibling {
                page.add_block(
                    "other",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Other line".into(),
                    },
                    Some("note"),
                    Some(1),
                    3,
                )
                .unwrap();
            }
            if prop_collapsed {
                page.set_block_prop("parent", "prop:collapsed", SessionValue::Any(Any::True), 4)
                    .unwrap();
            }
            page.stop_capturing().unwrap();
        }

        let platform = ui::HeadlessPlatform::new(800, 600, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        let window = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        let headless = platform.windows().pop().unwrap();
        app.update(|cx| {
            window
                .update(cx, |v, _, cx| {
                    v.set_document(state, cx);
                    if local_collapsed {
                        v.flow.local_collapsed.insert("parent".into());
                    }
                    if local_expanded {
                        v.flow.local_expanded.insert("parent".into());
                    }
                })
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();
        (platform, app, window, headless)
    }

    #[test]
    fn enter_at_start_of_collapsed_block_preserves_children_and_local_collapse_across_undo_redo() {
        // (name, use_list, prop_collapsed, local_collapsed, local_expanded, child_visible)
        let cases = [
            ("toggle_prop_collapsed", true, true, false, false, false),
            (
                "paragraph_local_collapsed",
                false,
                false,
                true,
                false,
                false,
            ),
            (
                "toggle_prop_collapsed_with_local_expanded",
                true,
                true,
                false,
                true,
                true,
            ),
        ];

        for (name, use_list, prop_col, local_col, local_exp, expect_visible) in cases {
            let (platform, app, window, headless) =
                open_collapsed_fixture(use_list, prop_col, local_col, local_exp, false);

            // Step 0: Initial frame visibility + press Enter at ("parent", 0).
            app.update(|cx| {
                window
                    .update(cx, |v, w, cx| {
                        assert_eq!(
                            v.layout.as_ref().unwrap().1.block("child").is_some(),
                            expect_visible,
                            "{name}: initial child visibility"
                        );
                        v.change_selection(
                            DocumentSelection::caret(DocPoint::new("parent", 0)),
                            w,
                            cx,
                        );
                        v.editor_key_down(&enter_key(), w, cx);
                    })
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();

            // Step 1: After Enter -> child, prop:collapsed, and local overrides moved to `new_id`.
            let new_id = app.update(|cx| {
                window
                    .update(cx, |v, _, _| {
                        let snap = v.page_snapshot().unwrap();
                        let note_ids: Vec<&str> = snap
                            .block("note")
                            .unwrap()
                            .children
                            .iter()
                            .map(|c| c.id.as_str())
                            .collect();
                        assert_eq!(note_ids.len(), 2, "{name} after Enter");
                        assert_eq!(note_ids[0], "parent", "{name} after Enter");
                        let new_id = note_ids[1].to_string();
                        let focus = &v.editor.selection.as_ref().unwrap().focus;
                        assert_eq!(
                            (focus.block_id.as_str(), focus.offset()),
                            (new_id.as_str(), 0),
                            "{name} focus after Enter"
                        );
                        let parent = snap.block("parent").unwrap();
                        let split = snap.block(&new_id).unwrap();
                        assert!(parent.children.is_empty(), "{name} after Enter");
                        assert_eq!(split.children.len(), 1, "{name} after Enter");
                        assert_eq!(split.children[0].id, "child", "{name} after Enter");
                        assert_eq!(text_and_collapsed(&parent.content), ("", false), "{name}");
                        assert_eq!(
                            text_and_collapsed(&split.content),
                            ("Parent item", prop_col),
                            "{name}"
                        );
                        assert_eq!(
                            v.flow.local_collapsed.iter().cloned().collect::<Vec<_>>(),
                            if local_col {
                                vec![new_id.clone()]
                            } else {
                                Vec::new()
                            },
                            "{name} local_collapsed after Enter"
                        );
                        assert_eq!(
                            v.flow.local_expanded.iter().cloned().collect::<Vec<_>>(),
                            if local_exp {
                                vec![new_id.clone()]
                            } else {
                                Vec::new()
                            },
                            "{name} local_expanded after Enter"
                        );
                        assert_eq!(
                            v.layout.as_ref().unwrap().1.block("child").is_some(),
                            expect_visible,
                            "{name} child visibility after Enter"
                        );
                        new_id
                    })
                    .unwrap()
            });

            // Step 2: Undo -> restores parent text, children, prop:collapsed, and local overrides!
            app.update(|cx| {
                window
                    .update(cx, |v, w, cx| v.history(false, w, cx).unwrap())
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                window
                    .update(cx, |v, _, _| {
                        let snap = v.page_snapshot().unwrap();
                        assert!(snap.block(&new_id).is_none(), "{name} after Undo");
                        let parent = snap.block("parent").unwrap();
                        assert_eq!(parent.children.len(), 1, "{name} after Undo");
                        assert_eq!(parent.children[0].id, "child", "{name} after Undo");
                        assert_eq!(
                            text_and_collapsed(&parent.content),
                            ("Parent item", prop_col),
                            "{name} after Undo"
                        );
                        let focus = &v.editor.selection.as_ref().unwrap().focus;
                        assert_eq!(
                            (focus.block_id.as_str(), focus.offset()),
                            ("parent", 0),
                            "{name} focus after Undo"
                        );
                        assert_eq!(
                            v.flow.local_collapsed.iter().cloned().collect::<Vec<_>>(),
                            if local_col {
                                vec!["parent".to_string()]
                            } else {
                                Vec::new()
                            },
                            "{name} local_collapsed after Undo"
                        );
                        assert_eq!(
                            v.flow.local_expanded.iter().cloned().collect::<Vec<_>>(),
                            if local_exp {
                                vec!["parent".to_string()]
                            } else {
                                Vec::new()
                            },
                            "{name} local_expanded after Undo"
                        );
                        assert_eq!(
                            v.layout.as_ref().unwrap().1.block("child").is_some(),
                            expect_visible,
                            "{name} child visibility after Undo"
                        );
                    })
                    .unwrap()
            });

            // Step 3: Redo -> re-applies split and migrates local overrides back to `new_id`!
            app.update(|cx| {
                window
                    .update(cx, |v, w, cx| v.history(true, w, cx).unwrap())
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                window
                    .update(cx, |v, _, _| {
                        let snap = v.page_snapshot().unwrap();
                        let parent = snap.block("parent").unwrap();
                        let split = snap.block(&new_id).unwrap();
                        assert!(parent.children.is_empty(), "{name} after Redo");
                        assert_eq!(split.children.len(), 1, "{name} after Redo");
                        assert_eq!(
                            text_and_collapsed(&split.content),
                            ("Parent item", prop_col),
                            "{name} after Redo"
                        );
                        assert_eq!(
                            v.flow.local_collapsed.iter().cloned().collect::<Vec<_>>(),
                            if local_col {
                                vec![new_id.clone()]
                            } else {
                                Vec::new()
                            },
                            "{name} local_collapsed after Redo"
                        );
                        assert_eq!(
                            v.flow.local_expanded.iter().cloned().collect::<Vec<_>>(),
                            if local_exp {
                                vec![new_id.clone()]
                            } else {
                                Vec::new()
                            },
                            "{name} local_expanded after Redo"
                        );
                        assert_eq!(
                            v.layout.as_ref().unwrap().1.block("child").is_some(),
                            expect_visible,
                            "{name} child visibility after Redo"
                        );
                    })
                    .unwrap()
            });
        }
    }

    #[test]
    fn start_of_line_split_local_collapse_survives_caret_move_and_chained_splits() {
        // 1. Caret moved to another block before Undo/Redo still migrates local_collapsed/local_expanded.
        for (name, use_list, prop_col, local_col, local_exp, expect_visible) in [
            (
                "caret_moved_local_collapsed",
                false,
                false,
                true,
                false,
                false,
            ),
            ("caret_moved_local_expanded", true, true, false, true, true),
        ] {
            let (platform, app, window, headless) =
                open_collapsed_fixture(use_list, prop_col, local_col, local_exp, true);
            app.update(|cx| {
                window
                    .update(cx, |v, w, cx| {
                        v.change_selection(
                            DocumentSelection::caret(DocPoint::new("parent", 0)),
                            w,
                            cx,
                        );
                        v.editor_key_down(&enter_key(), w, cx);
                    })
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();
            let new_id = app.update(|cx| {
                window
                    .update(cx, |v, w, cx| {
                        let new_id = v.page_snapshot().unwrap().block("note").unwrap().children[1]
                            .id
                            .clone();
                        // Move caret away to an unrelated sibling before Undo.
                        v.change_selection(
                            DocumentSelection::caret(DocPoint::new("other", 5)),
                            w,
                            cx,
                        );
                        new_id
                    })
                    .unwrap()
            });
            headless.request_frame();
            platform.run_until_parked();

            // Undo & Redo while caret started on `other`.
            app.update(|cx| {
                window
                    .update(cx, |v, w, cx| v.history(false, w, cx).unwrap())
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                window
                    .update(cx, |v, _, _| {
                        assert_eq!(
                            v.flow.local_collapsed.contains("parent"),
                            local_col,
                            "{name}"
                        );
                        assert_eq!(
                            v.flow.local_expanded.contains("parent"),
                            local_exp,
                            "{name}"
                        );
                        assert_eq!(
                            v.layout.as_ref().unwrap().1.block("child").is_some(),
                            expect_visible,
                            "{name} after Undo"
                        );
                    })
                    .unwrap()
            });

            app.update(|cx| {
                window
                    .update(cx, |v, w, cx| v.history(true, w, cx).unwrap())
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                window
                    .update(cx, |v, _, _| {
                        assert_eq!(
                            v.flow.local_collapsed.contains(&new_id),
                            local_col,
                            "{name}"
                        );
                        assert_eq!(v.flow.local_expanded.contains(&new_id), local_exp, "{name}");
                        assert_eq!(
                            v.layout.as_ref().unwrap().1.block("child").is_some(),
                            expect_visible,
                            "{name} after Redo"
                        );
                    })
                    .unwrap()
            });
        }

        // 2. Two consecutive start-of-line splits (parent -> n1 -> n2) then Undo×2 and Redo×2.
        for (name, use_list, prop_col, local_col, local_exp, expect_visible) in [
            ("chained_local_collapsed", false, false, true, false, false),
            ("chained_local_expanded", true, true, false, true, true),
        ] {
            let (platform, app, window, headless) =
                open_collapsed_fixture(use_list, prop_col, local_col, local_exp, false);

            // Split 1: parent -> n1
            app.update(|cx| {
                window
                    .update(cx, |v, w, cx| {
                        v.change_selection(
                            DocumentSelection::caret(DocPoint::new("parent", 0)),
                            w,
                            cx,
                        );
                        v.editor_key_down(&enter_key(), w, cx);
                    })
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();

            // Split 2: n1 -> n2 (caret is already at (n1, 0))
            app.update(|cx| {
                window
                    .update(cx, |v, w, cx| {
                        v.page_mut().unwrap().stop_capturing().unwrap();
                        v.editor_key_down(&enter_key(), w, cx);
                    })
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();

            let (n1, n2) = app.update(|cx| {
                window
                    .update(cx, |v, _, _| {
                        let kids = &v.page_snapshot().unwrap().block("note").unwrap().children;
                        assert_eq!(kids.len(), 3, "{name}");
                        (kids[1].id.clone(), kids[2].id.clone())
                    })
                    .unwrap()
            });

            // Check (step_label, redo_opt, expected_owner)
            let steps: [(&str, Option<bool>, &str); 5] = [
                ("after_split2", None, &n2),
                ("undo1", Some(false), &n1),
                ("undo2", Some(false), "parent"),
                ("redo1", Some(true), &n1),
                ("redo2", Some(true), &n2),
            ];
            for (label, redo_opt, owner) in steps {
                if let Some(redo) = redo_opt {
                    app.update(|cx| {
                        window
                            .update(cx, |v, w, cx| v.history(redo, w, cx).unwrap())
                            .unwrap();
                    });
                    headless.request_frame();
                    platform.run_until_parked();
                }
                app.update(|cx| {
                    window
                        .update(cx, |v, _, _| {
                            assert_eq!(
                                v.flow.local_collapsed.iter().cloned().collect::<Vec<_>>(),
                                if local_col {
                                    vec![owner.to_string()]
                                } else {
                                    Vec::new()
                                },
                                "{name} {label} local_collapsed"
                            );
                            assert_eq!(
                                v.flow.local_expanded.iter().cloned().collect::<Vec<_>>(),
                                if local_exp {
                                    vec![owner.to_string()]
                                } else {
                                    Vec::new()
                                },
                                "{name} {label} local_expanded"
                            );
                            assert_eq!(
                                v.layout.as_ref().unwrap().1.block("child").is_some(),
                                expect_visible,
                                "{name} {label} child visibility"
                            );
                        })
                        .unwrap()
                });
            }
        }

        // 3. Pure transitive-closure verification for coalesced multi-hop splits (`parent -> n1 -> n2`)
        // in a single undo/redo step (both `local_collapsed` and `local_expanded`) plus genuine
        // deletion (returns false so `prune_local_collapsed` still removes dead IDs).
        {
            let mut doc = DocState::new(HOME_PAGE_ID, 606).unwrap();
            doc.workspace.create_page(HOME_PAGE_ID, "T", 0).unwrap();
            let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)
                .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                Some(0),
                1,
            )
            .unwrap();
            page.add_block(
                "parent",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Parent".into(),
                },
                Some("note"),
                Some(0),
                2,
            )
            .unwrap();
            page.add_block(
                "child",
                BlockSpec::List {
                    list_type: ListType::Bulleted,
                    text: "Child".into(),
                    checked: false,
                    order: None,
                },
                Some("parent"),
                Some(0),
                3,
            )
            .unwrap();
            let snap_after_single_undo = page.read_page_snapshot().unwrap();

            page.split_text_block_with_collapsed(
                "parent",
                "n1",
                0,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                true,
                4,
            )
            .unwrap();
            page.split_text_block_with_collapsed(
                "n1",
                "n2",
                0,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                true,
                5,
            )
            .unwrap();
            let snap_after_single_redo = page.read_page_snapshot().unwrap();

            let links = vec![
                ("parent".to_string(), "n1".to_string()),
                ("n1".to_string(), "n2".to_string()),
            ];
            let mut set = BTreeSet::from(["n2".to_string()]);
            assert!(migrate_history_set(
                &mut set,
                &links,
                &[true, true],
                &snap_after_single_undo,
                false
            ));
            assert_eq!(set, BTreeSet::from(["parent".to_string()]));
            assert!(migrate_history_set(
                &mut set,
                &links,
                &[false, false],
                &snap_after_single_redo,
                true
            ));
            assert_eq!(set, BTreeSet::from(["n2".to_string()]));

            // Genuine deletion: `dead` not in snap and its ancestor `n1` has no children -> no-op.
            let dead_links = vec![("n1".to_string(), "dead".to_string())];
            let mut dead_set = BTreeSet::from(["dead".to_string()]);
            assert!(!migrate_history_set(
                &mut dead_set,
                &dead_links,
                &[true],
                &snap_after_single_redo,
                false
            ));
            assert_eq!(dead_set, BTreeSet::from(["dead".to_string()]));
        }

        // 4. Branched overwrite: split parent->n1, Undo, split parent->n3, Undo, Redo -> lands on n3.
        let (platform, app, window, headless) =
            open_collapsed_fixture(false, false, true, false, false);
        app.update(|cx| {
            window
                .update(cx, |v, w, cx| {
                    v.change_selection(DocumentSelection::caret(DocPoint::new("parent", 0)), w, cx);
                    v.editor_key_down(&enter_key(), w, cx);
                })
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |v, w, cx| {
                    v.history(false, w, cx).unwrap();
                    v.editor_key_down(&enter_key(), w, cx);
                })
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();
        let n3 = app.update(|cx| {
            window
                .update(cx, |v, _, _| {
                    v.page_snapshot().unwrap().block("note").unwrap().children[1]
                        .id
                        .clone()
                })
                .unwrap()
        });
        for (redo, expected_owner) in [(false, "parent"), (true, n3.as_str())] {
            app.update(|cx| {
                window
                    .update(cx, |v, w, cx| v.history(redo, w, cx).unwrap())
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                window
                    .update(cx, |v, _, _| {
                        assert_eq!(
                            v.flow.local_collapsed.iter().cloned().collect::<Vec<_>>(),
                            vec![expected_owner.to_string()],
                            "branched overwrite redo={redo}"
                        );
                        assert!(
                            v.layout.as_ref().unwrap().1.block("child").is_none(),
                            "branched overwrite child stays hidden redo={redo}"
                        );
                    })
                    .unwrap()
            });
        }
    }

    #[test]
    fn non_split_redo_does_not_steal_local_collapse_from_preexisting_sibling() {
        let tab_key = |shift: bool| KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    shift,
                    ..Default::default()
                },
                key: "tab".into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };

        // Expanded paragraph P(C) -> Enter at (P, 0) -> P, N(C)
        // -> Tab on N -> P(N(C)) -> Shift+Tab on N -> P, N(C) -> Undo -> P(N(C))
        // -> locally collapse P -> Redo (dedent only, N already existed in prev_snap!)
        // -> local_collapsed must stay {P}, C stays visible under N, subsequent Undo keeps {P}.
        let (platform, app, window, headless) =
            open_collapsed_fixture(false, false, false, false, false);

        // 1. Start-of-line Enter on P(C) -> P, N(C).
        app.update(|cx| {
            window
                .update(cx, |v, w, cx| {
                    v.change_selection(DocumentSelection::caret(DocPoint::new("parent", 0)), w, cx);
                    v.editor_key_down(&enter_key(), w, cx);
                })
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();
        let n_id = app.update(|cx| {
            window
                .update(cx, |v, _, _| {
                    v.page_snapshot().unwrap().block("note").unwrap().children[1]
                        .id
                        .clone()
                })
                .unwrap()
        });

        // 2. Indent N under P (Tab), dedent N back out (Shift+Tab), then Undo once -> P(N(C)).
        for key in [tab_key(false), tab_key(true)] {
            app.update(|cx| {
                window
                    .update(cx, |v, w, cx| {
                        v.change_selection(
                            DocumentSelection::caret(DocPoint::new(n_id.clone(), 0)),
                            w,
                            cx,
                        );
                        v.editor_key_down(&key, w, cx);
                    })
                    .unwrap();
            });
            headless.request_frame();
            platform.run_until_parked();
        }
        app.update(|cx| {
            window
                .update(cx, |v, w, cx| v.history(false, w, cx).unwrap())
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();

        // 3. Locally collapse P (no CRDT write, Redo stack preserved).
        app.update(|cx| {
            window
                .update(cx, |v, _, cx| {
                    let snap = v.page_snapshot().unwrap();
                    assert_eq!(snap.block("parent").unwrap().children[0].id, n_id);
                    v.flow.local_collapsed.insert("parent".into());
                    v.env_rev = v.env_rev.wrapping_add(1);
                    cx.notify();
                })
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |v, _, _| {
                    assert!(v.layout.as_ref().unwrap().1.block(&n_id).is_none());
                    assert!(v.layout.as_ref().unwrap().1.block("child").is_none());
                })
                .unwrap()
        });

        // 4. Redo (dedents N back to sibling of P): N already existed in prev_snap,
        // so {P} must NOT migrate to {N} and C must become visible under N!
        app.update(|cx| {
            window
                .update(cx, |v, w, cx| v.history(true, w, cx).unwrap())
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |v, _, _| {
                    assert_eq!(
                        v.flow.local_collapsed.iter().cloned().collect::<Vec<_>>(),
                        vec!["parent".to_string()],
                        "non-split Redo must not steal local_collapsed from parent"
                    );
                    assert!(
                        v.layout.as_ref().unwrap().1.block("child").is_some(),
                        "child under N must stay visible after dedent Redo"
                    );
                })
                .unwrap()
        });

        // 5. Undo again -> back to P(N(C)) with local_collapsed still {P}.
        app.update(|cx| {
            window
                .update(cx, |v, w, cx| v.history(false, w, cx).unwrap())
                .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            window
                .update(cx, |v, _, _| {
                    assert_eq!(
                        v.flow.local_collapsed.iter().cloned().collect::<Vec<_>>(),
                        vec!["parent".to_string()],
                        "subsequent Undo must still preserve local_collapsed on parent"
                    );
                    assert!(v.layout.as_ref().unwrap().1.block("child").is_none());
                })
                .unwrap()
        });
    }
}
