//! Editing-surface addressability and dangling-selection pruning for [`PlaygroundView`].

use ui::Window;

use super::ContentScope;
use crate::{PlaygroundMode, PlaygroundView};

impl PlaygroundView {
    /// Authoritative single-entry invariant: returns `true` iff `block_id` exists in `snap`
    /// AND belongs to an editing surface addressable in the current `PlaygroundMode`:
    /// - `PlaygroundMode::Page`: the editable title or a descendant of a root-level
    ///   `is_page_visible_note()`.
    /// - `PlaygroundMode::Edgeless`: a block inside the currently active spatial inline-edited
    ///   `Note` or `EdgelessText` (or read-only touch selection target). The primary Note also
    ///   addresses the document title while editing.
    pub(crate) fn is_block_addressable_in_current_mode(
        &self,
        snap: &blocksuite_playground_doc::read::PageSnapshot,
        block_id: &str,
    ) -> bool {
        let Some(root) = snap.root.as_ref() else {
            return false;
        };
        match self.mode {
            PlaygroundMode::Page => {
                if root.id == block_id {
                    !self.page_slots.replaces_title()
                } else {
                    ContentScope::Page.holds(snap, block_id)
                }
            }
            PlaygroundMode::Edgeless => self
                .edgeless
                .authoring
                .editing_spatial_block()
                .map(|(id, _)| id)
                .or_else(|| {
                    self.edgeless_readonly_selection_target
                        .as_ref()
                        .map(|(id, _)| id.as_str())
                })
                .is_some_and(|active_id| {
                    if block_id == root.id {
                        self.edgeless.authoring.editing_spatial_block() == Some((active_id, true))
                            && ContentScope::SpatialBlock(active_id).holds(snap, block_id)
                    } else {
                        ContentScope::SpatialBlock(active_id).holds(snap, block_id)
                    }
                }),
        }
    }

    /// Drop any body caret/range or block selection whose target block was removed or is
    /// unaddressable in the current mode, and clamp surviving endpoints to each block's
    /// current UTF-16 length so subsequent edits never hit out-of-bounds CRDT indices.
    pub(crate) fn prune_dangling_selection(
        &mut self,
        w: Option<&mut Window>,
        cx: &mut ui::Context<Self>,
    ) {
        let mut pruned = false;
        if self.editor.selection.is_some() {
            let valid_rep = self.editor.preedit.as_ref().map(|pre| {
                let snap = self.snapshot.as_ref()?;
                let rep = self.composition_selection()?;
                if !self.is_block_addressable_in_current_mode(snap, &rep.anchor.block_id)
                    || !self.is_block_addressable_in_current_mode(snap, &rep.focus.block_id)
                {
                    return None;
                }
                let (_, _, _, backward) = rep.in_document(snap, &self.active_content_scope())?;
                if rep.anchor.block_id != rep.focus.block_id && backward != pre.backward {
                    return None;
                }
                let a_max = self
                    .block_text(&rep.anchor.block_id)?
                    .encode_utf16()
                    .count() as u64;
                let f_max = self.block_text(&rep.focus.block_id)?.encode_utf16().count() as u64;
                Some((rep, a_max, f_max))
            });
            if matches!(valid_rep, Some(None)) {
                self.editor.selection = self.collapse_composition();
                if self.editor.selection.is_none() {
                    self.editor.preedit = None;
                }
                self.editor.last_typing = None;
                self.editor.pending_marks.clear();
                self.editor.slash_trigger = None;
                self.overlays.set_keyboard_toolbar_visible(false);
                pruned = true;
            } else {
                let endpoint_bounds = self.editor.selection.as_ref().and_then(|sel| {
                    let snap = self.snapshot.as_ref()?;
                    if !self.is_block_addressable_in_current_mode(snap, &sel.anchor.block_id)
                        || !self.is_block_addressable_in_current_mode(snap, &sel.focus.block_id)
                    {
                        return None;
                    }
                    let a_max = self
                        .block_text(&sel.anchor.block_id)?
                        .encode_utf16()
                        .count() as u64;
                    let f_max = self.block_text(&sel.focus.block_id)?.encode_utf16().count() as u64;
                    Some((a_max, f_max))
                });
                match endpoint_bounds {
                    None => {
                        self.editor.selection =
                            valid_rep.flatten().map(|(mut rep, a_max, f_max)| {
                                rep.anchor.caret.utf16_offset =
                                    rep.anchor.caret.utf16_offset.min(a_max);
                                rep.focus.caret.utf16_offset =
                                    rep.focus.caret.utf16_offset.min(f_max);
                                rep
                            });
                        self.editor.last_typing = None;
                        self.editor.pending_marks.clear();
                        self.editor.slash_trigger = None;
                        if self.editor.selection.is_none() {
                            self.overlays.set_keyboard_toolbar_visible(false);
                        }
                        pruned = true;
                    }
                    Some((a_max, f_max)) => {
                        if let Some(sel) = self.editor.selection.as_mut()
                            && (sel.anchor.caret.utf16_offset > a_max
                                || sel.focus.caret.utf16_offset > f_max)
                        {
                            sel.anchor.caret.utf16_offset =
                                sel.anchor.caret.utf16_offset.min(a_max);
                            sel.focus.caret.utf16_offset = sel.focus.caret.utf16_offset.min(f_max);
                            self.editor.last_typing = None;
                            pruned = true;
                        }
                    }
                }
            }
        }
        if !self.editor.block_selection.is_empty() {
            let valid_ids: std::collections::HashSet<String> = self
                .snapshot
                .as_ref()
                .map(|snap| {
                    self.editor
                        .block_selection
                        .iter()
                        .filter(|id| self.is_block_addressable_in_current_mode(snap, id))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let before_len = self.editor.block_selection.len();
            self.editor
                .block_selection
                .retain(|id| valid_ids.contains(id));
            if self.editor.block_selection.len() != before_len {
                pruned = true;
            }
        }
        if pruned {
            self.announce_selection(cx);
            if let Some(w) = w {
                w.notify_text_input_changed(&self.editor_focus);
                w.notify_text_selection_changed(&self.editor_focus);
            }
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::{BlockContent, BlockNode, RichText},
        schema::ParagraphType,
    };

    use super::ContentScope;
    use crate::{
        HOME_PAGE_ID, PlaygroundOptions, PlaygroundView, directory::EditorDocId, tests::open,
    };

    #[test]
    fn visible_nodes_keeps_note_heading_folds_separate_and_respects_local_expanded() {
        let session = open(1000, 800, PlaygroundOptions::default());
        let _ = session.frame();
        session.view(|v, _| {
            let mut snap = v.page_snapshot().unwrap().clone();
            let root = snap.root.as_mut().unwrap();
            let note1 = root
                .children
                .iter_mut()
                .find(|n| matches!(n.content, BlockContent::Note { hidden: false, .. }))
                .unwrap();
            let note1_id = note1.id.clone();
            note1.children.push(BlockNode {
                id: "h_fold".into(),
                flavour: "affine:paragraph".into(),
                version: None,
                content: BlockContent::Paragraph {
                    kind: ParagraphType::H1,
                    text: RichText {
                        plain: "Folded".into(),
                        delta: Vec::new(),
                    },
                    collapsed: true,
                    text_align: None,
                },
                props: Default::default(),
                children: vec![BlockNode {
                    id: "h_kid".into(),
                    flavour: "affine:paragraph".into(),
                    version: None,
                    content: BlockContent::Paragraph {
                        kind: ParagraphType::Text,
                        text: RichText {
                            plain: "Hidden".into(),
                            delta: Vec::new(),
                        },
                        collapsed: false,
                        text_align: None,
                    },
                    props: Default::default(),
                    children: Vec::new(),
                }],
            });
            note1.children.push(BlockNode {
                id: "h_sibling".into(),
                flavour: "affine:paragraph".into(),
                version: None,
                content: BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: RichText {
                        plain: "Sibling".into(),
                        delta: Vec::new(),
                    },
                    collapsed: false,
                    text_align: None,
                },
                props: Default::default(),
                children: Vec::new(),
            });
            let mut note2 = note1.clone();
            note2.id = "note2".into();
            note2.children = vec![BlockNode {
                id: "n2_p".into(),
                flavour: "affine:paragraph".into(),
                version: None,
                content: BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: RichText {
                        plain: "Second note".into(),
                        delta: Vec::new(),
                    },
                    collapsed: false,
                    text_align: None,
                },
                props: Default::default(),
                children: Vec::new(),
            }];
            root.children.push(note2);

            let scope = ContentScope::Page;
            let ids: Vec<_> = v
                .flow
                .visible_nodes(&snap, &scope, true)
                .into_iter()
                .map(|n| n.id.as_str())
                .collect();
            assert!(
                ids.contains(&"n2_p"),
                "Note 1 folded H1 hid Note 2: {ids:?}"
            );
            assert!(!ids.contains(&"h_kid"), "folded child leaked: {ids:?}");
            assert!(
                !ids.contains(&"h_sibling"),
                "folded heading sibling leaked in Page scope: {ids:?}"
            );

            let spatial = ContentScope::SpatialBlock(&note1_id);
            let spatial_ids: Vec<_> = v
                .flow
                .visible_nodes(&snap, &spatial, true)
                .into_iter()
                .map(|n| n.id.as_str())
                .collect();
            assert!(
                !spatial_ids.contains(&"h_sibling"),
                "folded heading sibling leaked in SpatialBlock scope: {spatial_ids:?}"
            );

            v.flow.local_expanded.insert("h_fold".into());
            let ids_expanded: Vec<_> = v
                .flow
                .visible_nodes(&snap, &scope, true)
                .into_iter()
                .map(|n| n.id.as_str())
                .collect();
            assert!(
                ids_expanded.contains(&"h_kid"),
                "local_expanded child missing: {ids_expanded:?}"
            );
            let spatial_expanded: Vec<_> = v
                .flow
                .visible_nodes(&snap, &spatial, true)
                .into_iter()
                .map(|n| n.id.as_str())
                .collect();
            assert!(
                spatial_expanded.contains(&"h_sibling"),
                "local_expanded sibling missing in SpatialBlock scope: {spatial_expanded:?}"
            );
        });
    }

    #[test]
    fn title_rename_restores_directory_when_write_is_uncommitted() {
        let session = open(1000, 800, PlaygroundOptions::default());
        let _ = session.frame();
        session.view(|v, _| {
            let old = v
                .doc_directory()
                .doc_preview(&EditorDocId::from(HOME_PAGE_ID))
                .unwrap()
                .title;
            assert!(v.preflight_title_change("Renamed"));
            assert_eq!(
                v.doc_directory()
                    .doc_preview(&EditorDocId::from(HOME_PAGE_ID))
                    .unwrap()
                    .title,
                "Renamed"
            );
            v.restore_listed_title();
            assert!(v.preflight_renamed_title.is_none());
            assert_eq!(
                v.doc_directory()
                    .doc_preview(&EditorDocId::from(HOME_PAGE_ID))
                    .unwrap()
                    .title,
                old
            );
        });
    }

    #[test]
    fn visible_nodes_matches_flow_layout_ids() {
        use blocksuite_playground_doc::read::TranscriptionData;

        let session = open(1000, 800, PlaygroundOptions::default());
        let _ = session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, w, _| {
                    let mut snap = v.page_snapshot().unwrap().clone();
                    let root = snap.root.as_mut().unwrap();
                    let para =
                        |id: &str, kind: ParagraphType, text: &str, collapsed: bool| BlockNode {
                            id: id.into(),
                            flavour: "affine:paragraph".into(),
                            version: None,
                            content: BlockContent::Paragraph {
                                kind,
                                text: RichText {
                                    plain: text.into(),
                                    delta: Vec::new(),
                                },
                                collapsed,
                                text_align: None,
                            },
                            props: Default::default(),
                            children: Vec::new(),
                        };
                    let tr = |id: &str, child_id: &str| BlockNode {
                        id: id.into(),
                        flavour: "affine:transcription".into(),
                        version: Some(1),
                        content: BlockContent::Transcription(TranscriptionData::default()),
                        props: Default::default(),
                        children: vec![BlockNode {
                            id: child_id.into(),
                            flavour: "affine:callout".into(),
                            version: Some(1),
                            content: BlockContent::Callout {
                                icon: "💬".into(),
                                text: Default::default(),
                                background_color: None,
                            },
                            props: Default::default(),
                            children: Vec::new(),
                        }],
                    };
                    let audio = BlockNode {
                        id: "audio".into(),
                        flavour: "affine:attachment".into(),
                        version: Some(1),
                        content: BlockContent::Attachment {
                            name: "rec.opus".into(),
                            size: 1,
                            mime_type: "audio/ogg".into(),
                            source_id: "blob".into(),
                            caption: String::new(),
                            embed: true,
                        },
                        props: Default::default(),
                        children: vec![tr("tr_old", "callout_old"), tr("tr_new", "callout_new")],
                    };
                    let note1 = root
                        .children
                        .iter_mut()
                        .find(|n| matches!(n.content, BlockContent::Note { hidden: false, .. }))
                        .unwrap();
                    let note1_id = note1.id.clone();
                    note1.children.push(audio);
                    note1.children.push(BlockNode {
                        id: "db_cov".into(),
                        flavour: "affine:database".into(),
                        version: Some(3),
                        content: BlockContent::Database(
                            blocksuite_playground_doc::read::DatabaseData::default(),
                        ),
                        props: Default::default(),
                        children: Vec::new(),
                    });
                    note1.children.push(BlockNode {
                        id: "unk_cov".into(),
                        flavour: "affine:custom".into(),
                        version: Some(1),
                        content: BlockContent::Unknown(
                            blocksuite_playground_doc::schema::UnknownBlock {
                                id: "unk_cov".into(),
                                flavour: "affine:custom".into(),
                                version: Some(1),
                                children: Vec::new(),
                                prop_keys: Vec::new(),
                            },
                        ),
                        props: Default::default(),
                        children: Vec::new(),
                    });
                    note1.children.push(BlockNode {
                        id: "list_fold".into(),
                        flavour: "affine:list".into(),
                        version: None,
                        content: BlockContent::List {
                            kind: blocksuite_playground_doc::schema::ListType::Bulleted,
                            checked: false,
                            collapsed: true,
                            text: RichText {
                                plain: "Folded item".into(),
                                delta: Vec::new(),
                            },
                            order: None,
                            numbered_index: None,
                            text_align: None,
                        },
                        props: Default::default(),
                        children: vec![para(
                            "list_fold_child",
                            ParagraphType::Text,
                            "Hidden child",
                            false,
                        )],
                    });
                    note1
                        .children
                        .push(para("h_fold", ParagraphType::H1, "Folded", true));
                    note1
                        .children
                        .push(para("h_sib", ParagraphType::Text, "Hidden", false));

                    let mut note2 = note1.clone();
                    note2.id = "note2".into();
                    note2.children = vec![para("n2_p", ParagraphType::Text, "Second", false)];
                    root.children.push(note2);
                    root.children.push(BlockNode {
                        id: "note_edgeless".into(),
                        flavour: "affine:note".into(),
                        version: None,
                        content: BlockContent::Note {
                            display_mode:
                                blocksuite_playground_doc::read::NoteDisplayMode::EdgelessOnly,
                            xywh: "[0,0,400,200]".into(),
                            background: serde_json::json!({}),
                            hidden: false,
                        },
                        props: Default::default(),
                        children: vec![para(
                            "edgeless_only_p",
                            ParagraphType::Text,
                            "Edgeless only",
                            false,
                        )],
                    });

                    let visible_ids: Vec<_> = v
                        .flow
                        .visible_nodes(&snap, &ContentScope::Page, true)
                        .into_iter()
                        .map(|n| n.id.as_str())
                        .collect();
                    let doc_dir = v
                        .custom_doc_directory
                        .as_deref()
                        .unwrap_or(&v.default_doc_directory);
                    let mut flow = crate::block_flow::BlockFlow::default();
                    let input = crate::block_flow::FlowInput {
                        typography: Some(v.editor_typography.clone()),
                        snapshot: &snap,
                        width: 720.0,
                        theme: v.theme,
                        page_titles: &v.page_titles,
                        images: &v.images,
                        pdf_previews: Some(&v.pdf_previews),
                        doc_directory: Some(doc_dir),
                        equation_draft: None,
                        env_rev: v.env_rev,
                        direction: w.layout_direction(),
                        locale: v.locale,
                        form_factor: v.form_factor,
                        default_code_line_numbers: v.default_code_line_numbers,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                    };
                    let layout = flow.layout(&input, w);
                    let layout_ids: Vec<_> =
                        layout.blocks.iter().map(|b| b.block_id.as_str()).collect();
                    assert_eq!(visible_ids, layout_ids);
                    assert!(!visible_ids.contains(&"callout_old"));
                    assert!(visible_ids.contains(&"callout_new"));
                    assert!(!visible_ids.contains(&"h_sib"));
                    assert!(visible_ids.contains(&"db_cov"));
                    assert!(visible_ids.contains(&"unk_cov"));
                    assert!(visible_ids.contains(&"list_fold"));
                    assert!(!visible_ids.contains(&"list_fold_child"));
                    assert!(visible_ids.contains(&"n2_p"));
                    assert!(!visible_ids.contains(&"edgeless_only_p"));

                    let spatial_ids: Vec<_> = v
                        .flow
                        .visible_nodes(&snap, &ContentScope::SpatialBlock(&note1_id), false)
                        .into_iter()
                        .map(|n| n.id.as_str())
                        .collect();
                    assert!(!spatial_ids.contains(&"callout_old"));
                    assert!(spatial_ids.contains(&"callout_new"));
                    assert!(!spatial_ids.contains(&"h_sib"));
                    assert!(spatial_ids.contains(&"db_cov"));
                    assert!(spatial_ids.contains(&"unk_cov"));
                    assert!(spatial_ids.contains(&"list_fold"));
                    assert!(!spatial_ids.contains(&"list_fold_child"));
                    assert!(!spatial_ids.contains(&"edgeless_only_p"));
                })
                .unwrap();
        });
    }

    #[test]
    fn with_title_preflight_restores_title_on_error_and_non_commit() {
        let session = open(1000, 800, PlaygroundOptions::default());
        let _ = session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    let page_id = v.page_id.clone().unwrap();
                    let original = v
                        .snapshot
                        .as_ref()
                        .and_then(|s| s.root.as_ref())
                        .and_then(blocksuite_editor::editor_session::text_content)
                        .unwrap()
                        .to_owned();
                    let listed = |v: &PlaygroundView| {
                        v.doc_directory()
                            .doc_preview(&EditorDocId::new(&page_id))
                            .unwrap()
                            .title
                    };

                    // Non-commit restores the directory title.
                    let out = v
                        .with_title_preflight(Some("Temp NonCommit"), |_| Ok(("noop", false)))
                        .unwrap();
                    assert_eq!(out, Some("noop"));
                    assert_eq!(listed(v), original);

                    // Error restores the directory title.
                    let err = v.with_title_preflight(Some("Temp Err"), |_| {
                        Err::<((), bool), _>(blocksuite_playground_doc::DocError::InvalidState(
                            "boom".into(),
                        ))
                    });
                    assert!(err.is_err());
                    assert_eq!(listed(v), original);

                    // Commit keeps the renamed directory title.
                    let committed = v
                        .with_title_preflight(Some("Renamed OK"), |_| Ok(("ok", true)))
                        .unwrap();
                    assert_eq!(committed, Some("ok"));
                    assert_eq!(listed(v), "Renamed OK");
                })
                .unwrap();
        });
    }
}
