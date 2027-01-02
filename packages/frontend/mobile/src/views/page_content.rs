//! Content of the embedded editor: the first load of a page and its projection into the shell.

use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    schema::{BlockSpec, ParagraphType},
    session::WorkspaceSession as DocWorkspaceSession,
};
use playground::{PlaygroundMode, PlaygroundView};

use crate::{
    doc_summary::doc_summary_from_snapshot,
    state::{MobileAppState, MobileDocBlock, MobileDocRecord, TocEntry, WorkspaceData},
    workspace_bridge::snapshot_blocks,
};

/// Build the page `doc` in an editor session with a clean undo stack. With `update` the page
/// has exactly that content, and an update without a page root gives `None`. Without it the page
/// starts from the record, which only a page outside a store and a new page may do.
pub(super) fn page_session(
    client_id: u64,
    ws_id: &str,
    doc: &MobileDocRecord,
    update: Option<&[u8]>,
) -> Option<DocWorkspaceSession> {
    let mut ws = DocWorkspaceSession::new(ws_id, client_id).ok()?;
    let now_i64 = doc.updated_at_ms.max(1);
    let now_ms = now_i64 as u64;
    ws.create_page(&doc.id, &doc.title, now_i64).ok()?;
    let page = ws.ensure_page(&doc.id).ok()?;
    if let Some(update) = update {
        page.apply_remote_update_v1(update).ok()?;
        page.read_page_snapshot().ok()?.root?;
        page.rotate_client_id_if_required().ok()?;
    } else {
        page.add_block(
            "page-root",
            BlockSpec::Page {
                title: doc.title.clone(),
            },
            None,
            None,
            now_ms,
        )
        .ok()?;
        page.add_block(
            "note-root",
            BlockSpec::Note { xywh: None },
            Some("page-root"),
            None,
            now_ms,
        )
        .ok()?;
        let mut add = |id: &str, spec| -> Option<()> {
            page.add_block(id, spec, Some("note-root"), None, now_ms)
                .ok()?;
            Some(())
        };
        if doc.blocks.is_empty() {
            add(
                "body-p-0",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: doc.body_preview.clone(),
                },
            )?;
        } else {
            for block in &doc.blocks {
                match block {
                    MobileDocBlock::Paragraph { id, text } => add(
                        id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: text.clone(),
                        },
                    )?,
                    MobileDocBlock::Image {
                        id,
                        blob_key,
                        caption,
                        width,
                        height,
                        byte_size,
                        ..
                    } => add(
                        id,
                        BlockSpec::SizedImage {
                            source_id: blob_key.clone(),
                            caption: caption.clone(),
                            width: f64::from(*width),
                            height: f64::from(*height),
                            xywh: None,
                            size: i64::try_from(*byte_size).unwrap_or(i64::MAX),
                        },
                    )?,
                    MobileDocBlock::Attachment {
                        id,
                        blob_key,
                        name,
                        mime_type,
                        byte_size,
                        ..
                    } => add(
                        id,
                        BlockSpec::Attachment {
                            name: name.clone(),
                            size: *byte_size as i64,
                            mime_type: mime_type.clone(),
                            source_id: blob_key.clone(),
                            caption: String::new(),
                            embed: false,
                        },
                    )?,
                    MobileDocBlock::SurfaceRef { .. } => {
                        // Non-CRDT fallback sessions have no `affine:surface` or `affine:frame`
                        // blocks; skip `SurfaceRef` instead of seeding a dead placeholder card.
                    }
                }
            }
        }
    }
    let _ = page.clear_undo_history();
    Some(ws)
}

/// The first content of a page that the editor created without any.
pub(super) fn first_page_update(ws_id: &str, doc: &MobileDocRecord) -> Option<Vec<u8>> {
    let client_id = blocksuite_playground_doc::try_random_client_id().ok()?;
    page_session(client_id, ws_id, doc, None)?
        .page(&doc.id)?
        .encode_update_v1()
        .ok()
}

/// Reflect edits made inside `PlaygroundView` back into `MobileAppState`:
/// persists the authoritative Yjs V1 CRDT update bytes in `WorkspaceData::doc_crdt_updates`,
/// and updates `MobileDocRecord` title/preview/blocks purely as derived read-only projections.
/// Returns the CRDT cache revision that now matches the editor. A workspace that a cloud switch
/// fences keeps its bytes.
pub(super) fn sync_playground_edits_back(
    state: &mut MobileAppState,
    doc_id: &str,
    pv: &PlaygroundView,
) -> Option<u64> {
    if state.page_readonly(doc_id) {
        return state.active_workspace().doc_crdt_revision(doc_id);
    }
    let crdt_rev = pv
        .document()
        .workspace
        .page(doc_id)
        .and_then(|page| page.encode_update_v1().ok())
        .filter(|update_v1| !update_v1.is_empty())
        .map(|update_v1| {
            state
                .active_workspace_mut()
                .set_doc_crdt_update(doc_id, update_v1)
        });
    let snap = pv.page_snapshot()?;
    let ws = state.active_workspace_mut();
    sync_document_projection(ws, doc_id, snap);
    crdt_rev.or_else(|| ws.doc_crdt_revision(doc_id))
}

pub(super) fn sync_document_projection(ws: &mut WorkspaceData, doc_id: &str, snap: &PageSnapshot) {
    if ws.doc(doc_id).is_none() {
        return;
    }
    // The editor shows the page, so its summary wins over a stored one.
    ws.previews.mark_live(doc_id);
    let Some(doc) = ws.doc(doc_id) else {
        return;
    };
    let title = snap.title();
    let preview = doc_summary_from_snapshot(snap);
    let mut blocks = snapshot_blocks(snap, &|_| None).peekable();
    let unchanged = doc
        .blocks
        .iter()
        .take_while(|old| blocks.next_if(|block| block.matches(old)).is_some())
        .count();
    if unchanged == doc.blocks.len()
        && blocks.peek().is_none()
        && doc.title == title
        && doc.body_preview == preview
    {
        return;
    }

    if let Some(doc) = ws.doc_mut(doc_id) {
        let mut len = unchanged;
        for block in blocks {
            if let Some(old) = doc.blocks.get_mut(len) {
                if !block.matches(old) {
                    *old = block.into_block();
                }
            } else {
                doc.blocks.push(block.into_block());
            }
            len += 1;
        }
        if len < doc.blocks.len() {
            doc.blocks.truncate(len);
            if len <= doc.blocks.capacity() / 4 {
                doc.blocks.shrink_to_fit();
            }
        }
        if doc.title != title {
            doc.title = title.to_owned();
        }
        if doc.body_preview != preview {
            doc.body_preview.clone_from(&preview);
        }
    }
}

/// Outline of the editor's page as `0.27.5` `MobileOutlineMenu` lists it: nothing in Edgeless
/// mode or without headings, else the title (when not empty) and every H1–H6 heading.
pub(super) fn toc_entries(pv: &PlaygroundView) -> Vec<TocEntry> {
    if pv.mode() != PlaygroundMode::Page {
        return Vec::new();
    }
    let Some(snapshot) = pv.page_snapshot() else {
        return Vec::new();
    };
    let headings = playground::extract_toc_headings(snapshot);
    if headings.is_empty() {
        return Vec::new();
    }
    let active = pv.active_outline_heading();
    let title = snapshot
        .root
        .as_ref()
        .and_then(|root| match &root.content {
            BlockContent::Page { title } => Some(title.plain.clone()),
            _ => None,
        })
        .filter(|title| !title.is_empty());
    let title_entry = title.map(|text| TocEntry {
        heading: None,
        level: 0,
        text,
        active: active.is_none(),
    });
    title_entry
        .into_iter()
        .chain(headings.into_iter().map(|h| TocEntry {
            active: active == Some(h.block_id.as_str()),
            heading: Some(h.block_id),
            level: h.level,
            text: h.text,
        }))
        .collect()
}

pub(super) fn state_vector(pv: &PlaygroundView, doc_id: &str) -> Vec<u8> {
    pv.document()
        .workspace
        .page(doc_id)
        .and_then(|p| p.encode_state_vector_v1().ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use affine_client::{BlobUploadState, IngestedBlobRecord, PickedMediaKind};
    use blocksuite_playground_doc::{
        read::{BlockNode, NoteDisplayMode, RichText},
        schema::ListType,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{Locale, seed_showcase_state, workspace_bridge::blocks_from_snapshot};

    const ID: &str = "doc-arch";

    fn node(id: &str, content: BlockContent) -> BlockNode {
        BlockNode {
            id: id.to_owned(),
            flavour: String::new(),
            version: None,
            content,
            props: Default::default(),
            children: Vec::new(),
        }
    }

    fn paragraph(id: &str, text: &str) -> BlockNode {
        node(
            id,
            BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: rich(text),
                collapsed: false,
                text_align: None,
            },
        )
    }

    fn rich(text: &str) -> RichText {
        RichText {
            plain: text.to_owned(),
            ..Default::default()
        }
    }

    fn fixture() -> PageSnapshot {
        let mut root = node(
            "page",
            BlockContent::Page {
                title: rich("Title"),
            },
        );
        let mut note = node(
            "note",
            BlockContent::Note {
                hidden: false,
                xywh: String::new(),
                background: serde_json::Value::Null,
                display_mode: NoteDisplayMode::Both,
            },
        );
        let mut list = node(
            "list",
            BlockContent::List {
                kind: ListType::Bulleted,
                checked: false,
                collapsed: false,
                text: rich("  List text  "),
                order: None,
                numbered_index: None,
                text_align: None,
            },
        );
        list.children.push(paragraph("nested", "Nested text"));
        note.children = vec![
            paragraph("first", "  First text  "),
            list,
            node(
                "image",
                BlockContent::Image {
                    source_id: "image-blob".into(),
                    width: Some(80.0),
                    height: None,
                    caption: "Caption".into(),
                    text_align: None,
                },
            ),
            node(
                "attachment",
                BlockContent::Attachment {
                    name: "File".into(),
                    size: 42,
                    mime_type: "text/plain".into(),
                    source_id: "file-blob".into(),
                    caption: String::new(),
                    embed: false,
                },
            ),
            paragraph("last", "Last text"),
        ];
        root.children.push(note);
        PageSnapshot {
            doc_id: ID.to_owned(),
            root: Some(root),
            detached: vec![paragraph("detached", "Detached text")],
            surface_ref_registration: Arc::default(),
            lookup: Default::default(),
        }
    }

    #[test]
    fn image_projection_uses_blob_metadata_or_local_defaults() {
        let snapshot = fixture();
        let lookup = |key: &str| {
            (key == "image-blob").then(|| IngestedBlobRecord {
                key: key.into(),
                filename: "example.webp".into(),
                mime_type: "image/webp".into(),
                byte_size: 321,
                dimensions: Some((120, 100)),
                kind: PickedMediaKind::Image,
                upload_state: BlobUploadState::Uploaded,
                created_at_ms: 0,
            })
        };
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let ws = state.active_workspace_mut();
        sync_document_projection(ws, ID, &snapshot);
        let with_metadata = blocks_from_snapshot(&snapshot, &lookup);

        for (blocks, mime_type, byte_size, upload_state) in [
            (
                with_metadata.as_slice(),
                "image/webp",
                321,
                BlobUploadState::Uploaded,
            ),
            (
                &ws.doc(ID).unwrap().blocks[..],
                "image/png",
                0,
                BlobUploadState::Queued,
            ),
        ] {
            assert_eq!(
                blocks
                    .iter()
                    .find(|block| matches!(block, MobileDocBlock::Image { .. })),
                Some(&MobileDocBlock::Image {
                    id: "image".into(),
                    blob_key: "image-blob".into(),
                    caption: "Caption".into(),
                    width: 80,
                    height: 400,
                    byte_size,
                    mime_type: mime_type.into(),
                    upload_state,
                })
            );
        }
    }

    #[test]
    fn document_projection_matches_rebuild_and_marks_each_change_once() {
        use BlockContent::{Attachment, Image, Page, Paragraph};

        let before = fixture();
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let ws = state.active_workspace_mut();
        sync_document_projection(ws, ID, &before);
        assert_eq!(
            ws.doc(ID).unwrap().body_preview,
            doc_summary_from_snapshot(&before)
        );
        let original = ws.clone();

        for case in [
            "unchanged",
            "format only",
            "first edit",
            "middle edit",
            "last edit",
            "first empty",
            "insert",
            "delete",
            "reorder",
            "append",
            "image replacement",
            "attachment replacement",
            "title only",
            "stale preview",
            "no root",
        ] {
            let mut ws = original.clone();
            let mut after = before.clone();
            let root = after.root.as_mut().unwrap();
            let blocks = &mut root.children[0].children;
            match case {
                "format only" => {
                    let Paragraph { kind, .. } = &mut blocks[0].content else {
                        unreachable!()
                    };
                    *kind = ParagraphType::H2;
                }
                "first edit" => blocks[0] = paragraph("first", "Changed"),
                "middle edit" => blocks[1].children[0] = paragraph("nested", "Changed"),
                "last edit" => blocks[4] = paragraph("last", "Changed"),
                "first empty" => blocks[0] = paragraph("first", " \n "),
                "insert" => blocks.insert(2, paragraph("new", "New text")),
                "delete" => {
                    blocks.remove(2);
                }
                "reorder" => blocks.swap(0, 4),
                "append" => blocks.push(paragraph("new", "New text")),
                "image replacement" => {
                    let Image { height, .. } = &mut blocks[2].content else {
                        unreachable!()
                    };
                    *height = Some(100.0);
                }
                "attachment replacement" => {
                    let Attachment { size, .. } = &mut blocks[3].content else {
                        unreachable!()
                    };
                    *size += 1;
                }
                "title only" => {
                    root.content = Page {
                        title: rich("New title"),
                    }
                }
                "stale preview" => ws.doc_mut(ID).unwrap().body_preview = "Stale".into(),
                "no root" => after.root = None,
                "unchanged" => {}
                _ => unreachable!(),
            }

            let expected = blocks_from_snapshot(&after, &|_| None);
            let preview = doc_summary_from_snapshot(&after);
            let revision = ws.docs_revision();
            let bulk = ws.doc_bulk_revision();
            sync_document_projection(&mut ws, ID, &after);
            let doc = ws.doc(ID).unwrap();
            assert_eq!(doc.blocks, expected, "{case}");
            assert_eq!(doc.body_preview, preview, "{case}");
            let title = match case {
                "title only" => "New title",
                "no root" => "",
                _ => "Title",
            };
            assert_eq!(doc.title, title, "{case}");
            assert_eq!(
                doc.updated_at_ms,
                original.doc(ID).unwrap().updated_at_ms,
                "{case}"
            );
            let count = ws.doc_changes_since(revision, bulk).unwrap().count();
            assert_eq!(
                count,
                usize::from(!matches!(case, "unchanged" | "format only")),
                "{case}"
            );
        }
    }

    #[test]
    fn document_projection_reuses_matching_text_and_releases_a_large_removed_tail() {
        let mut snapshot = fixture();
        let blocks = &mut snapshot.root.as_mut().unwrap().children[0].children;
        blocks.extend((0..128).map(|i| paragraph(&format!("p-{i}"), &"Text ".repeat(128))));
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let ws = state.active_workspace_mut();
        sync_document_projection(ws, ID, &snapshot);
        let doc = ws.doc(ID).unwrap();
        let keep = &doc.blocks[1];
        let MobileDocBlock::Paragraph { id, text } = keep else {
            unreachable!()
        };
        let storage = (id.as_ptr(), text.as_ptr());
        let capacity = doc.blocks.capacity();

        let blocks = &mut snapshot.root.as_mut().unwrap().children[0].children;
        blocks.truncate(3);
        blocks[1].children[0] = paragraph("nested", "Edited text");
        sync_document_projection(ws, ID, &snapshot);
        let doc = ws.doc(ID).unwrap();
        let MobileDocBlock::Paragraph { id, text } = &doc.blocks[1] else {
            unreachable!()
        };
        assert_eq!(storage, (id.as_ptr(), text.as_ptr()));
        assert_eq!(doc.body_preview, doc_summary_from_snapshot(&snapshot));
        assert_eq!(doc.blocks.len(), 4);
        assert!(doc.blocks.capacity() < capacity);
    }

    #[test]
    fn page_session_rotates_colliding_client_id_and_clears_undo_history() {
        let mut seed_ws = DocWorkspaceSession::new("ws-mobile", 42).unwrap();
        let _ = seed_ws.create_page(ID, "Mobile Fast Path", 10);
        let seed_page = seed_ws.ensure_page(ID).unwrap();
        seed_page
            .add_block(
                "page-root",
                BlockSpec::Page {
                    title: "Mobile Fast Path".into(),
                },
                None,
                None,
                10,
            )
            .unwrap();
        seed_page
            .add_block(
                "note-root",
                BlockSpec::Note { xywh: None },
                Some("page-root"),
                None,
                10,
            )
            .unwrap();
        seed_page
            .add_block(
                "body-p-0",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "hello".into(),
                },
                Some("note-root"),
                None,
                10,
            )
            .unwrap();
        let update = seed_page.encode_update_v1().unwrap();
        let doc = MobileDocRecord {
            id: ID.into(),
            title: "Mobile Fast Path".into(),
            body_preview: "hello".into(),
            tags: Vec::new(),
            updated_date_ms: Some(10),
            updated_at_ms: 10,
            is_favorite: false,
            trashed: false,
            journal_date: None,
            primary_mode: affine_store::directory::DocMode::Page,
            clock: 0,
            outgoing_edges: Vec::new(),
            blocks: vec![MobileDocBlock::Paragraph {
                id: "body-p-0".into(),
                text: "hello".into(),
            }],
        };

        for (label, maybe_update, expect_rotated) in [
            ("colliding_update", Some(update.as_slice()), true),
            ("seeded_without_update", None, false),
        ] {
            let mut ws = page_session(42, "ws-mobile", &doc, maybe_update).unwrap();
            let page = ws.ensure_page(ID).unwrap();
            assert_eq!(page.client_id() != 42, expect_rotated, "{label}");
            assert!(!page.inner().client_required(), "{label}");
            assert!(!page.can_undo() && !page.can_redo(), "{label}");

            let rev_before_edit = page.revision();
            page.insert_text("body-p-0", "prop:text", 5, " world", 20)
                .unwrap();
            assert!(page.revision() > rev_before_edit, "{label}");
            assert!(page.can_undo(), "{label}");
            let edited = page.read_page_snapshot().unwrap();
            assert!(
                matches!(
                    &edited.block("body-p-0").unwrap().content,
                    BlockContent::Paragraph { text, .. } if text.plain == "hello world"
                ),
                "{label}"
            );

            assert!(page.undo().unwrap().is_some(), "{label}");
            assert!(!page.can_undo(), "{label}");
            assert!(page.can_redo(), "{label}");
            let undone = page.read_page_snapshot().unwrap();
            assert!(
                matches!(
                    &undone.block("body-p-0").unwrap().content,
                    BlockContent::Paragraph { text, .. } if text.plain == "hello"
                ),
                "{label}"
            );

            assert!(page.redo().unwrap().is_some(), "{label}");
            let redone = page.read_page_snapshot().unwrap();
            assert!(
                matches!(
                    &redone.block("body-p-0").unwrap().content,
                    BlockContent::Paragraph { text, .. } if text.plain == "hello world"
                ),
                "{label}"
            );
        }
    }

    #[test]
    fn page_session_without_crdt_skips_surface_ref_blocks_to_avoid_dead_placeholders() {
        let doc = MobileDocRecord {
            id: "doc:no-crdt-sref".into(),
            title: "Offline".into(),
            body_preview: String::new(),
            tags: Vec::new(),
            updated_date_ms: Some(10),
            updated_at_ms: 10,
            is_favorite: false,
            trashed: false,
            journal_date: None,
            primary_mode: crate::state::DocMode::Page,
            clock: 1,
            outgoing_edges: Vec::new(),
            blocks: vec![
                MobileDocBlock::Paragraph {
                    id: "p-1".into(),
                    text: "Keep me".into(),
                },
                MobileDocBlock::SurfaceRef {
                    id: "sr-orphan".into(),
                    reference: "frame-missing".into(),
                    ref_flavour: "affine:frame".into(),
                    title: "Missing Frame".into(),
                    caption: String::new(),
                },
            ],
        };

        let ws = page_session(42, "ws-mobile", &doc, None).expect("seeded session");
        let snap = ws
            .page("doc:no-crdt-sref")
            .expect("page")
            .read_page_snapshot()
            .expect("snapshot");
        assert!(snap.block("p-1").is_some(), "paragraph must be seeded");
        assert!(
            snap.block("sr-orphan").is_none(),
            "non-CRDT fallback must skip SurfaceRef blocks instead of creating dead placeholders"
        );
    }

    impl crate::views::MobileShellView {
        pub(crate) fn editor_dir_adapter(
            &self,
        ) -> crate::views::page_directory::MobileShellDocDirectory {
            crate::views::page_directory::MobileShellDocDirectory::new(self.page_editor.dir.clone())
        }

        pub(crate) fn drain_editor_events_for_test(
            &mut self,
            now_ms: f64,
        ) -> Vec<crate::views::page_directory::ScopedCreatedDoc> {
            self.page_editor.drain_events(&mut self.state, now_ms)
        }
    }
}
