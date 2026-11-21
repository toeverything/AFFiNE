//! In-place history fast-path eligibility and directory preview sync for [`PlaygroundView`].

use blocksuite_playground_doc::read::DirectTopologyPatch;

use super::*;

pub(super) struct HistorySplicePre {
    old_epoch: u64,
    old_doc_rev: u64,
}

impl PlaygroundView {
    pub(super) fn prepare_history_flow_splice(&self) -> Option<HistorySplicePre> {
        if self.mode != crate::PlaygroundMode::Page
            || self.pending_flow_splice.is_some()
            || !self
                .dirty_text
                .as_ref()
                .is_some_and(std::collections::BTreeSet::is_empty)
            || !self
                .layout
                .as_ref()
                .is_some_and(|(k, _)| k.doc_rev == self.doc_rev)
        {
            return None;
        }
        Some(HistorySplicePre {
            old_epoch: self.doc_epoch,
            old_doc_rev: self.doc_rev,
        })
    }

    pub(super) fn finish_history_flow_splice(&mut self, pre: Option<HistorySplicePre>) {
        let patch = self
            .page_mut()
            .ok()
            .and_then(PageDocSession::take_last_history_topology_patch);
        let (Some(pre), Some(patch)) = (pre, patch) else {
            return;
        };
        if self.layout.as_ref().is_some_and(|(_, layout)| {
            layout.blocks.iter().any(|block| {
                matches!(
                    block.body.kind,
                    crate::block_flow::FlowKind::EmbedLinkedDoc
                        | crate::block_flow::FlowKind::EmbedSyncedDoc
                )
            })
        }) {
            return;
        }
        let candidate = match patch {
            DirectTopologyPatch::Split {
                parent_id,
                slot,
                edited_id,
                new_id,
            } => Some((
                parent_id,
                slot,
                crate::layout_splice::FlowSpliceOp::Split { edited_id, new_id },
            )),
            DirectTopologyPatch::Merge {
                target_id,
                source_parent_id,
                source_slot,
                source_id,
            } => source_slot.checked_sub(1).map(|slot| {
                (
                    source_parent_id,
                    slot,
                    crate::layout_splice::FlowSpliceOp::Merge {
                        target_id,
                        removed_id: source_id,
                    },
                )
            }),
        };
        self.arm_flow_splice_hint(pre.old_epoch, pre.old_doc_rev, false, candidate);
    }

    /// Return the block ID when a history commit changed only `prop:text` of one
    /// visible Page body block (`Paragraph`, `List`, or `Code`) and no inline overlay
    /// or pending splice requires a full refresh.
    pub(super) fn single_body_text_history_block<'a>(
        &self,
        commit: Option<&'a Commit>,
    ) -> Option<&'a str> {
        if self.mode != crate::PlaygroundMode::Page
            || self.pending_flow_splice.is_some()
            || self.dirty_text.is_none()
            || self.edgeless.authoring.label_editor().is_some()
            || self.table_cell.is_some()
            || self.caption_editor.is_some()
            || self.database_input.is_some()
            || self.database_record_sheet.is_some()
            || self
                .flow
                .database_state
                .states()
                .any(|(_, st)| st.authoring.active_cell.is_some())
        {
            return None;
        }
        let commit = commit?;
        if commit.changed.len() != 1
            || !commit.subdocs_added.is_empty()
            || !commit.subdocs_removed.is_empty()
        {
            return None;
        }
        let change = &commit.changed[0];
        if !change.keys.is_empty() {
            return None;
        }
        let path = change.path.as_ref()?;
        if path.root != "blocks" {
            return None;
        }
        let [
            y_octo::PathSegment::Key(block_id),
            y_octo::PathSegment::Key(prop),
        ] = path.segments.as_slice()
        else {
            return None;
        };
        if prop != "prop:text" {
            return None;
        }
        let (_, layout) = self.layout.as_ref()?;
        if layout.block(block_id).is_none() {
            return None;
        }
        let node = self.snapshot.as_ref()?.block(block_id)?;
        if !matches!(
            node.content,
            BlockContent::Paragraph { .. } | BlockContent::List { .. } | BlockContent::Code { .. }
        ) {
            return None;
        }
        if self.custom_doc_directory.is_none() {
            if self.page_dir_sync.dirty || self.page_dir_sync.last_mode != Some(self.mode) {
                return None;
            }
            let page_id = self.page_id.as_deref()?;
            let entry = self.page_dir_sync.entries.get(page_id)?;
            let pages = self.state.workspace.list_pages_shared().ok()?;
            let page_meta = pages.iter().find(|p| p.id == page_id)?;
            let updated_ms = page_meta
                .updated_date
                .filter(|&d| d > 0)
                .unwrap_or(page_meta.create_date);
            if entry.title != page_meta.title || entry.updated_at_ms != updated_ms {
                return None;
            }
        }
        Some(block_id.as_str())
    }

    pub(super) fn sync_active_page_directory_preview(&mut self) {
        if self.custom_doc_directory.is_some() {
            return;
        }
        let (Some(page_id), Some(snap)) = (self.page_id.as_deref(), self.snapshot.as_deref())
        else {
            return;
        };
        let Ok(pages) = self.state.workspace.list_pages_shared() else {
            return;
        };
        let Some(page_meta) = pages.iter().find(|p| p.id == page_id) else {
            return;
        };
        let updated_at_ms = page_meta
            .updated_date
            .filter(|&d| d > 0)
            .unwrap_or(page_meta.create_date);
        let title = page_meta.title.clone();

        use blocksuite_editor::WorkspaceDocDirectory as _;
        self.default_doc_directory.clear_doc_snapshot(page_id);
        let doc_id = crate::directory::EditorDocId::new(page_id);
        let cached_preview = self.default_doc_directory.doc_preview(&doc_id);
        let prev_snippet = cached_preview.as_ref().map(|prev| prev.snippet.clone());
        let revision = cached_preview.map_or(1, |prev| prev.revision.wrapping_add(1));
        let snippet = crate::layout_cache::extract_page_snippet(snap);
        let snippet_changed = prev_snippet.as_deref() != Some(snippet.as_str());
        self.default_doc_directory.upsert_preview(
            doc_id,
            crate::directory::EditorDocPreview {
                title,
                snippet,
                updated_at_ms,
                revision,
            },
        );
        if snippet_changed
            && self.layout.as_ref().is_some_and(|(_, layout)| {
                layout.blocks.iter().any(|block| {
                    matches!(
                        block.body.kind,
                        crate::block_flow::FlowKind::EmbedLinkedDoc
                            | crate::block_flow::FlowKind::EmbedSyncedDoc
                    )
                })
            })
        {
            self.dirty_text = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, sync::Arc};

    use blocksuite_playground_doc::{
        schema::{BlockSpec, ListType, ParagraphType},
        session::PageDocSession,
    };
    use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions};
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use crate::{
        DocState, HOME_PAGE_ID, PlaygroundView,
        directory::{
            DirectoryError, DocQueryPage, DocQueryRequest, EditorDocId, EditorDocMode,
            EditorDocSummary, WorkspaceDocDirectory,
        },
        editor_session::{DocPoint, DocumentSelection, text_content},
    };

    fn cold_layout_for_view(
        view: &PlaygroundView,
        width: f32,
        w: &ui::Window,
    ) -> crate::block_flow::FlowLayout {
        let snapshot = view.snapshot.clone().unwrap();
        let mut fresh_flow = crate::block_flow::BlockFlow::new();
        let offset_at = view.utc_offset_resolver();
        let doc_dir = view
            .custom_doc_directory
            .as_deref()
            .unwrap_or(&view.default_doc_directory);
        let (_, utc_offset_minutes) = view.local_calendar_clock();
        let fresh_input = crate::block_flow::FlowInput {
            typography: Some(view.editor_typography.clone()),
            snapshot: &snapshot,
            width,
            theme: view.theme,
            page_titles: &view.page_titles,
            images: &view.images,
            pdf_previews: Some(&view.pdf_previews),
            doc_directory: Some(doc_dir),
            equation_draft: None,
            env_rev: view.env_rev,
            direction: w.layout_direction(),
            locale: view.locale,
            form_factor: view.form_factor,
            default_code_line_numbers: view.default_code_line_numbers,
            utc_offset_minutes,
            utc_offset_at: Some(&offset_at),
        };
        fresh_flow.layout_with_title_slot(&fresh_input, w, None, None, false, None)
    }

    fn assert_full_cold_parity(
        view: &PlaygroundView,
        got: &crate::block_flow::FlowLayout,
        width: f32,
        w: &ui::Window,
        label: &str,
    ) {
        let want = cold_layout_for_view(view, width, w);
        assert_eq!(got.height, want.height, "total_height mismatch at {label}");
        assert_eq!(
            got.blocks.len(),
            want.blocks.len(),
            "block count mismatch at {label}"
        );
        for (a, b) in got.blocks.iter().zip(want.blocks.iter()) {
            assert_eq!(a.block_id, b.block_id, "block_id mismatch at {label}");
            assert_eq!(a.y, b.y, "y mismatch for {} at {label}", a.block_id);
            assert_eq!(
                a.body.height, b.body.height,
                "height mismatch for {} at {label}",
                a.block_id
            );
            assert_eq!(
                a.body.plain, b.body.plain,
                "plain mismatch for {} at {label}",
                a.block_id
            );
        }
        if let Some(sel) = &view.editor.selection
            && let Some(got_block) = got.block(&sel.focus.block_id)
        {
            let got_rect = got_block.caret_rect(sel.focus.caret);
            let want_rect = want
                .block(&sel.focus.block_id)
                .and_then(|b| b.caret_rect(sel.focus.caret));
            assert_eq!(got_rect, want_rect, "caret_rect mismatch at {label}");
            if let Some(rect) = got_rect {
                let hx = rect.x + 0.5;
                let hy = rect.y + rect.h * 0.5;
                assert_eq!(
                    got.hit_document(hx, hy),
                    want.hit_document(hx, hy),
                    "hit_document mismatch at {label}"
                );
            }
        }
        let page = view.page().unwrap();
        let mut cold = PageDocSession::new(page.guid(), 999).unwrap();
        cold.apply_remote_update_v1(&page.encode_update_v1().unwrap())
            .unwrap();
        let live_snap = view.snapshot.as_ref().unwrap();
        let cold_snap = cold.read_page_snapshot().unwrap();
        assert_eq!(**live_snap, cold_snap, "PageSnapshot mismatch at {label}");
        assert_eq!(
            page.export_doc_json().unwrap(),
            cold.export_doc_json().unwrap(),
            "export_doc_json mismatch at {label}"
        );
        assert_eq!(
            blocksuite_playground_doc::refs::extract_outbound_doc_refs(live_snap),
            blocksuite_playground_doc::refs::extract_outbound_doc_refs(&cold_snap),
            "outbound refs mismatch at {label}"
        );
        assert_eq!(
            page.read_page_title().unwrap(),
            cold.read_page_title().unwrap(),
            "read_page_title mismatch at {label}"
        );
        if view.custom_doc_directory.is_none() {
            let doc_id = EditorDocId::new(HOME_PAGE_ID);
            let preview = view.default_doc_directory.doc_preview(&doc_id).unwrap();
            assert_eq!(
                preview.snippet,
                crate::layout_cache::extract_page_snippet(&cold_snap),
                "directory preview mismatch at {label}"
            );
            assert!(view.default_doc_directory.get(&doc_id).is_some());
            assert!(
                !view
                    .default_doc_directory
                    .query_linked_docs(&DocQueryRequest::new("", 10))
                    .unwrap()
                    .items
                    .is_empty()
            );
        }
    }

    fn seed_history_page(count: usize) -> DocState {
        let mut state = DocState::new("hist-splice-e2e", 77).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "History Splice", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "History Splice".into(),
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
            None,
            2,
        )
        .unwrap();
        for i in 0..count {
            page.add_block(
                &format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("paragraph {i} hello world"),
                },
                Some("note"),
                None,
                (i + 3) as u64,
            )
            .unwrap();
        }
        // Rich UTF-16 emoji + bold + link + @reference paragraph.
        page.add_block(
            "rich",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("note"),
            Some((count / 2) as u64),
            (count + 5) as u64,
        )
        .unwrap();
        let delta = vec![
            TextDeltaOp::Insert {
                insert: TextInsert::Text("🎉 ".into()),
                format: Some(TextAttributes::from([("bold".into(), Any::True)])),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text("docs".into()),
                format: Some(TextAttributes::from([(
                    "link".into(),
                    Any::String("https://affine.pro".into()),
                )])),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(TextAttributes::from([(
                    "reference".into(),
                    Any::Object(Box::new(
                        [
                            ("type".into(), Any::String("LinkedPage".into())),
                            ("pageId".into(), Any::String("ref-page".into())),
                        ]
                        .into_iter()
                        .collect(),
                    )),
                )])),
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Text("🌍 end".into()),
                format: None,
            },
        ];
        page.apply_text_delta("rich", "prop:text", &delta, (count + 6) as u64)
            .unwrap();
        page.add_block(
            "tail",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "tail paragraph".into(),
            },
            Some("note"),
            None,
            (count + 7) as u64,
        )
        .unwrap();
        state
    }

    #[test]
    fn history_split_and_merge_four_way_matches_cold_layout_and_hits_fast_path() {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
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
            win.update(cx, |view, w, cx| {
                view.set_document(seed_history_page(60), cx);
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                let _ = view.ensure_layout(width, w).unwrap();

                // 1. Start, middle (rich UTF-16), end: mid-split and tail-split (2-entry).
                for (block_id, offset, is_tail, tag) in [
                    ("p0", 9u64, false, "start-mid"),
                    ("rich", 8u64, false, "rich-utf16"),
                    ("tail", 5u64, false, "end-mid"),
                    ("tail", 14u64, true, "end-tail"),
                ] {
                    let before_ptr = Arc::as_ptr(view.snapshot.as_ref().unwrap());
                    view.editor.selection =
                        Some(DocumentSelection::caret(DocPoint::new(block_id, offset)));
                    view.edit_key("enter", false, w, cx).unwrap();
                    assert_eq!(Arc::as_ptr(view.snapshot.as_ref().unwrap()), before_ptr);
                    let split_layout = view.ensure_layout(width, w).unwrap();
                    assert!(split_layout.stats.laid_out <= 2, "{tag} split laid_out");
                    assert_full_cold_parity(view, &split_layout, width, w, &format!("{tag} split"));
                    drop(split_layout);

                    // Undo(split)
                    view.history(false, w, cx).unwrap();
                    assert_eq!(
                        Arc::as_ptr(view.snapshot.as_ref().unwrap()),
                        before_ptr,
                        "B2 Arc reuse failed on {tag} undo(split)"
                    );
                    assert!(
                        view.pending_flow_splice.is_some(),
                        "FlowSpliceHint must arm on {tag} undo(split)"
                    );
                    let undo_layout = view.ensure_layout(width, w).unwrap();
                    if is_tail {
                        assert_eq!(
                            undo_layout.stats.laid_out, 0,
                            "tail split undo must lay out 0 blocks"
                        );
                    } else {
                        assert!(
                            undo_layout.stats.laid_out <= 2,
                            "{tag} undo(split) laid_out={}",
                            undo_layout.stats.laid_out
                        );
                    }
                    assert_full_cold_parity(view, &undo_layout, width, w, &format!("{tag} undo"));
                    drop(undo_layout);

                    // Redo(split)
                    view.history(true, w, cx).unwrap();
                    assert_eq!(
                        Arc::as_ptr(view.snapshot.as_ref().unwrap()),
                        before_ptr,
                        "B2 Arc reuse failed on {tag} redo(split)"
                    );
                    assert!(
                        view.pending_flow_splice.is_some(),
                        "FlowSpliceHint must arm on {tag} redo(split)"
                    );
                    let redo_layout = view.ensure_layout(width, w).unwrap();
                    if is_tail {
                        assert_eq!(
                            redo_layout.stats.laid_out, 1,
                            "tail split redo must lay out 1 block"
                        );
                    } else {
                        assert!(
                            redo_layout.stats.laid_out <= 2,
                            "{tag} redo(split) laid_out={}",
                            redo_layout.stats.laid_out
                        );
                    }
                    assert_full_cold_parity(view, &redo_layout, width, w, &format!("{tag} redo"));
                    drop(redo_layout);

                    // Undo back to clean state
                    view.history(false, w, cx).unwrap();
                    let back_layout = view.ensure_layout(width, w).unwrap();
                    assert!(back_layout.stats.laid_out <= 2);
                    drop(back_layout);
                }

                // 2. Merge -> Undo(merge) -> Redo(merge) on middle paragraph.
                let before_ptr = Arc::as_ptr(view.snapshot.as_ref().unwrap());
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p30", 0)));
                view.edit_key("backspace", false, w, cx).unwrap();
                let m = view.ensure_layout(width, w).unwrap();
                assert!(m.stats.laid_out <= 2);
                assert_full_cold_parity(view, &m, width, w, "merge p30");
                drop(m);

                view.history(false, w, cx).unwrap();
                assert_eq!(Arc::as_ptr(view.snapshot.as_ref().unwrap()), before_ptr);
                assert!(view.pending_flow_splice.is_some());
                let um = view.ensure_layout(width, w).unwrap();
                assert!(
                    um.stats.laid_out <= 2,
                    "undo(merge) laid_out={}",
                    um.stats.laid_out
                );
                assert_full_cold_parity(view, &um, width, w, "undo merge p30");
                drop(um);

                view.history(true, w, cx).unwrap();
                assert_eq!(Arc::as_ptr(view.snapshot.as_ref().unwrap()), before_ptr);
                assert!(view.pending_flow_splice.is_some());
                let rm = view.ensure_layout(width, w).unwrap();
                assert!(
                    rm.stats.laid_out <= 2,
                    "redo(merge) laid_out={}",
                    rm.stats.laid_out
                );
                assert_full_cold_parity(view, &rm, width, w, "redo merge p30");
                drop(rm);

                // 3. Consecutive stack: Enter x 3 -> Undo x 3 -> Redo x 3 -> Enter.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p10", 5)));
                for i in 0..3 {
                    view.edit_key("enter", false, w, cx).unwrap();
                    let l = view.ensure_layout(width, w).unwrap();
                    assert!(l.stats.laid_out <= 2, "chain enter {i}");
                    drop(l);
                }
                for i in 0..3 {
                    view.history(false, w, cx).unwrap();
                    assert!(view.pending_flow_splice.is_some(), "chain undo {i}");
                    let l = view.ensure_layout(width, w).unwrap();
                    assert!(l.stats.laid_out <= 2, "chain undo {i} laid_out");
                    drop(l);
                }
                for i in 0..3 {
                    view.history(true, w, cx).unwrap();
                    assert!(view.pending_flow_splice.is_some(), "chain redo {i}");
                    let l = view.ensure_layout(width, w).unwrap();
                    assert!(l.stats.laid_out <= 2, "chain redo {i} laid_out");
                    drop(l);
                }
                view.edit_key("enter", false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_some(), "post-chain enter");
                let last = view.ensure_layout(width, w).unwrap();
                assert!(last.stats.laid_out <= 2);
                assert_full_cold_parity(view, &last, width, w, "post-chain enter");
            })
            .unwrap();
        });
    }

    struct RejectTitleRenameDir(crate::directory::InMemoryDocDirectory);

    impl WorkspaceDocDirectory for RejectTitleRenameDir {
        fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
            self.0.query_linked_docs(req)
        }

        fn rename_doc_title(
            &mut self,
            _id: &EditorDocId,
            _title: &str,
        ) -> Result<EditorDocSummary, DirectoryError> {
            Err(DirectoryError::Other("rejected".into()))
        }

        fn create_linked_doc(
            &mut self,
            title: &str,
            mode: EditorDocMode,
            intent_id: Option<&str>,
        ) -> Result<EditorDocSummary, DirectoryError> {
            self.0.create_linked_doc(title, mode, intent_id)
        }

        fn has_create_intent(&self, intent_id: &str) -> bool {
            self.0.has_create_intent(intent_id)
        }

        fn is_create_intent_linked(&self, intent_id: &str) -> bool {
            self.0.is_create_intent_linked(intent_id)
        }

        fn mark_create_intent_linked(&mut self, intent_id: &str) {
            self.0.mark_create_intent_linked(intent_id);
        }

        fn mark_doc_root_registered(&mut self, id: &EditorDocId) {
            self.0.mark_doc_root_registered(id);
        }
    }

    #[test]
    fn history_splice_playground_fail_closed_guards() {
        let mut state = seed_history_page(15);
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "num0",
            BlockSpec::List {
                list_type: ListType::Numbered,
                checked: false,
                text: "numbered item".into(),
                order: Some(1),
            },
            Some("note"),
            None,
            100,
        )
        .unwrap();
        page.add_block(
            "h1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H1,
                text: "Heading One".into(),
            },
            Some("note"),
            None,
            101,
        )
        .unwrap();
        page.add_block(
            "code0",
            BlockSpec::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into(),
                caption: String::new(),
            },
            Some("note"),
            None,
            102,
        )
        .unwrap();
        page.add_block(
            "callout0",
            BlockSpec::Callout {
                icon: "💡".into(),
                background_color: None,
            },
            Some("note"),
            None,
            103,
        )
        .unwrap();
        page.add_block(
            "urlp",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "https://example.com".into(),
            },
            Some("note"),
            None,
            104,
        )
        .unwrap();

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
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
            win.update(cx, |view, w, cx| {
                view.set_document(state, cx);
                let width = view
                    .current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width;
                let _ = view.ensure_layout(width, w).unwrap();

                // 1. Shared Arc<PageSnapshot> + shared Rc<FlowLayout> held across Undo/Redo.
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p5", 6)));
                view.edit_key("enter", false, w, cx).unwrap();
                let held_layout: Rc<_> = view.ensure_layout(width, w).unwrap();
                let held_snap = Arc::clone(view.snapshot.as_ref().unwrap());
                let held_snap_clone = (*held_snap).clone();
                view.history(false, w, cx).unwrap();
                let after_undo = view.ensure_layout(width, w).unwrap();
                assert_eq!(*held_snap, held_snap_clone);
                assert_ne!(
                    Arc::as_ptr(&held_snap),
                    Arc::as_ptr(view.snapshot.as_ref().unwrap())
                );
                assert_full_cold_parity(view, &after_undo, width, w, "shared arc+rc undo");
                drop(held_layout);
                drop(held_snap);
                drop(after_undo);

                // 2. Numbered list, Heading, and bare URL auto-link Enter -> Undo -> Redo.
                for (id, off, label) in [
                    ("num0", 4u64, "numbered"),
                    ("h1", 4u64, "heading"),
                    ("urlp", 19u64, "bare-url"),
                ] {
                    view.editor.selection = Some(DocumentSelection::caret(DocPoint::new(id, off)));
                    view.edit_key("enter", false, w, cx).unwrap();
                    let l1 = view.ensure_layout(width, w).unwrap();
                    assert_full_cold_parity(view, &l1, width, w, &format!("{label} enter"));
                    drop(l1);
                    view.history(false, w, cx).unwrap();
                    let l2 = view.ensure_layout(width, w).unwrap();
                    assert_full_cold_parity(view, &l2, width, w, &format!("{label} undo"));
                    drop(l2);
                    view.history(true, w, cx).unwrap();
                    let l3 = view.ensure_layout(width, w).unwrap();
                    assert_full_cold_parity(view, &l3, width, w, &format!("{label} redo"));
                    drop(l3);
                }

                // 3. Astra P1-2 counterexample: non-empty first two paragraphs + horizontal
                //    self-referential EmbedLinkedDoc -> split 3rd paragraph (snippet unchanged)
                //    -> title "A" -> "AB" -> Undo title -> layout -> Undo split:
                //    must suppress FlowSpliceHint and display resolved title "A" matching cold layout.
                let mut p12_state = DocState::new("p12-embed-title", 79).unwrap();
                p12_state
                    .workspace
                    .create_page(HOME_PAGE_ID, "A", 1)
                    .unwrap();
                let p12_page = p12_state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
                p12_page
                    .add_block("root", BlockSpec::Page { title: "A".into() }, None, None, 1)
                    .unwrap();
                p12_page
                    .add_block(
                        "note",
                        BlockSpec::Note { xywh: None },
                        Some("root"),
                        None,
                        2,
                    )
                    .unwrap();
                p12_page
                    .add_block(
                        "p0",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "first non-empty paragraph".into(),
                        },
                        Some("note"),
                        None,
                        3,
                    )
                    .unwrap();
                p12_page
                    .add_block(
                        "p1",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "second non-empty paragraph".into(),
                        },
                        Some("note"),
                        None,
                        4,
                    )
                    .unwrap();
                p12_page
                    .add_block(
                        "p2",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "third paragraph to split".into(),
                        },
                        Some("note"),
                        None,
                        5,
                    )
                    .unwrap();
                p12_page
                    .add_block(
                        "self-horiz-card",
                        BlockSpec::EmbedLinkedDoc {
                            page_id: HOME_PAGE_ID.into(),
                            style: "horizontal".into(),
                            caption: String::new(),
                        },
                        Some("note"),
                        None,
                        6,
                    )
                    .unwrap();
                view.set_document(p12_state, cx);
                let _ = view.ensure_layout(width, w).unwrap();

                // Split 3rd paragraph (first two paragraphs / snippet unchanged).
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p2", 5)));
                view.edit_key("enter", false, w, cx).unwrap();
                let _ = view.ensure_layout(width, w).unwrap();

                // Change title "A" -> "AB" via did_edit so workspace & directory sync title "AB".
                let title_commit = view
                    .page_mut()
                    .unwrap()
                    .insert_text("root", "prop:title", 1, "B", 500)
                    .unwrap();
                view.did_edit(title_commit, None, w, cx);
                let ab_layout = view.ensure_layout(width, w).unwrap();
                assert_eq!(ab_layout.block("self-horiz-card").unwrap().body.plain, "AB");
                drop(ab_layout);

                // Undo title ("AB" -> "A") and lay out.
                view.history(false, w, cx).unwrap();
                let _ = view.ensure_layout(width, w).unwrap();

                // Undo split of p2: layout contains EmbedLinkedDoc -> must suppress FlowSpliceHint
                // and card must show resolved title "A" matching cold layout.
                view.history(false, w, cx).unwrap();
                assert!(
                    view.pending_flow_splice.is_none(),
                    "embed card in layout must suppress FlowSpliceHint on history splice"
                );
                let card_undo = view.ensure_layout(width, w).unwrap();
                assert_eq!(
                    card_undo.block("self-horiz-card").unwrap().body.plain,
                    "A",
                    "self-referential horizontal card must display restored title A"
                );
                assert_full_cold_parity(view, &card_undo, width, w, "p12 embed card title restore");
                drop(card_undo);

                // 4. Title Undo rejected by WorkspaceDocDirectory rolls back cleanly with no FlowSpliceHint.
                view.page_mut()
                    .unwrap()
                    .insert_text("root", "prop:title", 0, "New ", 600)
                    .unwrap();
                view.refresh_document();
                let _ = view.ensure_layout(width, w).unwrap();
                let title_before =
                    text_content(view.snapshot.as_ref().unwrap().root.as_ref().unwrap())
                        .unwrap()
                        .to_owned();
                view.set_doc_directory(Box::new(RejectTitleRenameDir(
                    crate::directory::InMemoryDocDirectory::default(),
                )));
                view.history(false, w, cx).unwrap();
                assert!(view.pending_flow_splice.is_none());
                assert_eq!(
                    text_content(view.snapshot.as_ref().unwrap().root.as_ref().unwrap()),
                    Some(title_before.as_str())
                );
            })
            .unwrap();
        });
    }
}
