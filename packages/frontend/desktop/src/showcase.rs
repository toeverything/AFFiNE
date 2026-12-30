//! Deterministic desktop showcase seeding for `DesktopDocStore`.

use affine_store::directory::DocMode;
use blocksuite_playground_doc::{
    DocResult, client_id_from_seed,
    schema::{BlockSpec, ConnectorEndpointSpec, ListType, ParagraphType, SurfaceElementSpec},
    session::PageDocSession,
};
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use crate::doc_store::{
    DesktopCollection, DesktopDocMeta, DesktopDocStore, DesktopWorkspace, DocMap, WorkspaceKind,
    build_basic_doc_session,
};
use affine_client::{LinkGraph, WeightedSearchEngine, domain::CollectionRule};
use affine_store::{
    directory::WorkspaceDirectory,
    workspace_db::{
        CollectionFilter, FavoriteKind, FavoritePosition, FavoriteRef, FolderRow, NavigationEdit,
        WorkspaceCollection, WorkspaceDb, WorkspaceTag,
    },
};
use std::collections::BTreeMap;

/// ID of the first showcase workspace.
pub const SHOWCASE_WORKSPACE_ID: &str = "ws-affine-desktop";

/// IDs of the showcase workspaces, in workspace switcher order.
pub const SHOWCASE_WORKSPACE_IDS: [&str; 2] = [SHOWCASE_WORKSPACE_ID, "ws-local-scratch"];

const TAG_COLORS: [(&str, u32); 5] = [
    ("rust", 0x1E96EB),
    ("architecture", 0x7C5CFA),
    ("release", 0x16A34A),
    ("design", 0xE11D48),
    ("journal", 0xD97706),
];

const RUST_COLLECTION: (&str, &str) = ("col-rust-core", "Rust Native Core");
const WHITEBOARD_COLLECTION: (&str, &str) = ("col-whiteboards", "Design Whiteboards");

const DAY_MS: i64 = 86_400_000;
const SYNC_PARAGRAPH: &str = "Collaborative workspace docs remain strictly inside <spaceId>.db while unpublished composer drafts live in an isolated local store.";

// Keep the client and operation order so old and new replicas share the same clocks.
fn seed_sync_protocol_prefix() -> DocResult<PageDocSession> {
    let mut s = PageDocSession::new("doc-sync", client_id_from_seed(22))?;
    s.add_block(
        "root",
        BlockSpec::Page {
            title: "Offline Sync Protocol v1".into(),
        },
        None,
        None,
        10,
    )?;
    s.add_block("surface-sync", BlockSpec::Surface, Some("root"), None, 11)?;
    s.add_block(
        "note-sync",
        BlockSpec::Note {
            xywh: Some("[40,60,500,320]".into()),
        },
        Some("root"),
        None,
        12,
    )?;
    s.add_block(
        "h1-sync",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H1,
            text: "SQLite Storage Contract".into(),
        },
        Some("note-sync"),
        None,
        13,
    )?;
    s.add_block(
        "p-sync",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: SYNC_PARAGRAPH.into(),
        },
        Some("note-sync"),
        None,
        14,
    )?;
    s.add_block(
        "code-sync",
        BlockSpec::Code {
            language: Some("rust".into()),
            text:
                "let store = ComposerDraftStore::in_memory(\n    \"local://composer-drafts\",\n)?;"
                    .into(),
            caption: String::new(),
        },
        Some("note-sync"),
        None,
        15,
    )?;
    Ok(s)
}

fn text(text: &str) -> TextDeltaOp {
    TextDeltaOp::Insert {
        insert: TextInsert::Text(text.into()),
        format: None,
    }
}

fn reference(page_id: &str) -> TextDeltaOp {
    TextDeltaOp::Insert {
        insert: TextInsert::Text(" ".into()),
        format: Some(TextAttributes::from([(
            "reference".into(),
            Any::Object(Box::new(
                [
                    ("type".into(), Any::String("LinkedPage".into())),
                    ("pageId".into(), Any::String(page_id.into())),
                ]
                .into_iter()
                .collect(),
            )),
        )])),
    }
}

impl DesktopDocStore {
    /// Seed a realistic multi-document AFFiNE desktop workspace with rich Page + Edgeless content.
    pub fn seed_showcase(today_date: &str) -> Self {
        let today_noon_ms = crate::state::day_noon_utc_ms(today_date);
        let client_id = client_id_from_seed(0x4146_4649_4E45);
        let mut db = WorkspaceDb::new(
            SHOWCASE_WORKSPACE_ID,
            affine_store::LOCAL_USER_ID,
            client_id,
        );
        let _ = db.initialize_meta();
        let tag_edits = TAG_COLORS.map(|(id, rgb)| {
            NavigationEdit::CreateTag(WorkspaceTag {
                id: id.into(),
                name: id.into(),
                color: format!("#{rgb:06x}"),
            })
        });
        let collection_edits = [
            (RUST_COLLECTION, "tags", "include-all", "rust"),
            (WHITEBOARD_COLLECTION, "docPrimaryMode", "is", "edgeless"),
        ]
        .map(|((id, name), key, method, value)| {
            NavigationEdit::CreateCollection(WorkspaceCollection {
                id: id.into(),
                name: name.into(),
                allow_list: Vec::new(),
                filters: vec![CollectionFilter {
                    kind: "system".into(),
                    key: key.into(),
                    method: method.into(),
                    value: Some(value.into()),
                }],
            })
        });
        for edit in tag_edits.into_iter().chain(collection_edits) {
            if let Err(err) = db.edit_navigation(&edit, today_noon_ms - 800_000) {
                eprintln!("desktop showcase navigation seed failed: {err}");
            }
        }
        let _ = db.drain_pending_updates();
        let mut store = Self::showcase_shell(WorkspaceDirectory::new(db));
        for seeded in [
            store.seed_doc_architecture(today_noon_ms + 100_000),
            store.seed_doc_sync_protocol(today_noon_ms - DAY_MS),
            store.seed_doc_whiteboard_map(today_noon_ms - 2 * DAY_MS),
            store.seed_doc_journal(today_date, today_noon_ms),
        ] {
            if let Err(err) = seeded {
                eprintln!("desktop showcase seed failed: {err}");
            }
        }
        store.seed_doc_trashed(today_noon_ms - 3 * DAY_MS);
        let favorites: Vec<String> = store
            .docs
            .values()
            .filter(|entry| entry.meta.is_favorite)
            .map(|entry| entry.meta.id.clone())
            .collect();
        let db = store.directory.db_mut();
        for id in favorites {
            let target = FavoriteRef::new(FavoriteKind::Doc, id);
            if let Err(err) = db.place_favorite(&target, FavoritePosition::Last) {
                eprintln!("desktop showcase favorite seed failed: {err}");
            }
        }
        let _ = db.drain_pending_updates();

        store.folder_rows = vec![
            FolderRow {
                id: "f-eng".into(),
                parent_id: None,
                data: "Engineering".into(),
                folder_type: "folder".into(),
                index: "a0".into(),
            },
            FolderRow {
                id: "f-desktop".into(),
                parent_id: Some("f-eng".into()),
                data: "Desktop Shell".into(),
                folder_type: "folder".into(),
                index: "a0".into(),
            },
            FolderRow {
                id: "f-specs".into(),
                parent_id: None,
                data: "Architecture Specs".into(),
                folder_type: "folder".into(),
                index: "a1".into(),
            },
            FolderRow {
                id: "link-arch-1".into(),
                parent_id: Some("f-desktop".into()),
                data: "doc-arch".into(),
                folder_type: "doc".into(),
                index: "a0".into(),
            },
            FolderRow {
                id: "link-sync-1".into(),
                parent_id: Some("f-desktop".into()),
                data: "doc-sync".into(),
                folder_type: "doc".into(),
                index: "a1".into(),
            },
            FolderRow {
                id: "link-board-1".into(),
                parent_id: Some("f-specs".into()),
                data: "doc-board".into(),
                folder_type: "doc".into(),
                index: "a0".into(),
            },
        ];
        store.reindex_all();
        store
    }

    /// The showcase workspaces, collections, and tag colors around `directory`, with no
    /// documents.
    pub(crate) fn showcase_shell(directory: WorkspaceDirectory) -> Self {
        let workspaces = vec![
            DesktopWorkspace {
                id: SHOWCASE_WORKSPACE_IDS[0].into(),
                name: "AFFiNE Engineering".into(),
                kind: WorkspaceKind::Local,
            },
            DesktopWorkspace {
                id: SHOWCASE_WORKSPACE_IDS[1].into(),
                name: "Local Research Vault".into(),
                kind: WorkspaceKind::Local,
            },
        ];

        Self {
            workspaces,
            active_workspace_idx: 0,
            default_full_width: false,
            directory,
            docs: DocMap::new(),
            folder_rows: Vec::new(),
            folder_cache: Default::default(),
            collections: vec![
                DesktopCollection {
                    id: RUST_COLLECTION.0.into(),
                    name: RUST_COLLECTION.1.into(),
                    rules: vec![CollectionRule::HasTag("rust".into())],
                },
                DesktopCollection {
                    id: WHITEBOARD_COLLECTION.0.into(),
                    name: WHITEBOARD_COLLECTION.1.into(),
                    rules: vec![CollectionRule::ModeIs("edgeless".into())],
                },
            ],
            tag_colors: affine_client::collect_btree_map(
                TAG_COLORS.into_iter().map(|(id, rgb)| (id.into(), rgb)),
            ),
            link_graph: LinkGraph::default(),
            search_engine: WeightedSearchEngine::default(),
            next_seq: 100,
            workspace_buckets: BTreeMap::new(),
            derived: crate::doc_store::DerivedCache::default(),
            wall_clock: None,
            writer: None,
            replica_wake: None,
            frozen_workspace_id: None,
            archive_port: None,
            #[cfg(not(target_family = "wasm"))]
            sqlite_backing: None,
        }
    }

    pub(crate) fn seed_doc_architecture(&mut self, updated_at_ms: i64) -> DocResult<()> {
        let mut s = PageDocSession::new("doc-arch", client_id_from_seed(11))?;
        s.add_block(
            "root",
            BlockSpec::Page {
                title: "AFFiNE Desktop Shell Architecture".into(),
            },
            None,
            None,
            10,
        )?;
        s.add_block("surface-arch", BlockSpec::Surface, Some("root"), None, 11)?;
        s.add_block(
            "note-arch",
            BlockSpec::Note {
                xywh: Some("[40,60,520,420]".into()),
            },
            Some("root"),
            None,
            12,
        )?;
        s.add_block(
            "h1-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H1,
                text: "Multi-Pane Workbench".into(),
            },
            Some("note-arch"),
            None,
            13,
        )?;
        s.add_block("p-1", BlockSpec::Paragraph { paragraph_type: ParagraphType::Text, text: "Side-by-side Page and Edgeless panes share the same live CRDT PageDocSession and WorkspaceDirectory without duplicating state.".into() }, Some("note-arch"), None, 14)?;
        s.add_block(
            "h2-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H2,
                text: "Core Milestones".into(),
            },
            Some("note-arch"),
            None,
            15,
        )?;
        s.add_block(
            "l-1",
            BlockSpec::List {
                list_type: ListType::Todo,
                text: "Collapsible and resizable AppSidebar with Folders, Collections, and Tags"
                    .into(),
                checked: true,
                order: None,
            },
            Some("note-arch"),
            None,
            16,
        )?;
        s.add_block(
            "l-2",
            BlockSpec::List {
                list_type: ListType::Todo,
                text: "Split View with independent per-pane Back/Forward NavHistory".into(),
                checked: true,
                order: None,
            },
            Some("note-arch"),
            None,
            17,
        )?;
        s.add_block(
            "l-3",
            BlockSpec::List {
                list_type: ListType::Todo,
                text: "Physically isolated ComposerDraftStore with SHA-256 attachment dedup".into(),
                checked: true,
                order: None,
            },
            Some("note-arch"),
            None,
            18,
        )?;
        s.add_block(
            "q-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Quote,
                text: String::new(),
            },
            Some("note-arch"),
            None,
            19,
        )?;

        s.apply_text_delta(
            "q-1",
            "prop:text",
            &[
                text("Reference: "),
                reference("doc-sync"),
                text(" and "),
                reference("doc-board"),
            ],
            20,
        )?;

        seed_surface_diagram(&mut s, "surface-arch", 21);

        self.register_seeded(
            DesktopDocMeta {
                id: "doc-arch".into(),
                title: "AFFiNE Desktop Shell Architecture".into(),
                summary:
                    "Side-by-side Page and Edgeless panes share the same live CRDT PageDocSession."
                        .into(),
                default_mode: DocMode::Page,
                page_width: None,
                tags: vec!["rust".into(), "architecture".into()],
                is_favorite: true,
                trashed: false,
                journal_date: None,
                updated_date_ms: None,
                updated_at_ms,
                outgoing_refs: vec!["doc-sync".into(), "doc-board".into()],
            },
            s,
            "note-arch".into(),
            "surface-arch".into(),
        );
        Ok(())
    }

    pub(crate) fn seed_doc_sync_protocol(&mut self, updated_at_ms: i64) -> DocResult<()> {
        let mut s = seed_sync_protocol_prefix()?;
        s.apply_text_delta(
            "p-sync",
            "prop:text",
            &[
                TextDeltaOp::Retain {
                    retain: SYNC_PARAGRAPH.encode_utf16().count() as u64,
                    format: None,
                },
                text(" See "),
                reference("doc-arch"),
                text("."),
            ],
            16,
        )?;

        self.register_seeded(
            DesktopDocMeta {
                id: "doc-sync".into(),
                title: "Offline Sync Protocol v1".into(),
                summary: "SQLite storage contract and physical isolation between <spaceId>.db and local drafts.".into(),
                default_mode: DocMode::Page,
                page_width: None,
                tags: vec!["rust".into(), "release".into()],
                is_favorite: true,
                trashed: false,
                journal_date: None,
                updated_date_ms: None,
                updated_at_ms,
                outgoing_refs: Vec::new(),
            },
            s,
            "note-sync".into(),
            "surface-sync".into(),
        );
        Ok(())
    }

    pub(crate) fn seed_doc_whiteboard_map(&mut self, updated_at_ms: i64) -> DocResult<()> {
        let mut s = PageDocSession::new("doc-board", client_id_from_seed(33))?;
        s.add_block(
            "root",
            BlockSpec::Page {
                title: "Release Spatial Board".into(),
            },
            None,
            None,
            10,
        )?;
        s.add_block("surface-board", BlockSpec::Surface, Some("root"), None, 11)?;
        s.add_block(
            "note-board",
            BlockSpec::Note {
                xywh: Some("[40,80,440,260]".into()),
            },
            Some("root"),
            None,
            12,
        )?;
        s.add_block(
            "h2-board",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H2,
                text: "Spatial Architecture Notes".into(),
            },
            Some("note-board"),
            None,
            13,
        )?;
        s.add_block("p-board", BlockSpec::Paragraph { paragraph_type: ParagraphType::Text, text: "Edgeless whiteboard elements render alongside live Page notes on a shared GPU canvas.".into() }, Some("note-board"), None, 14)?;
        seed_surface_diagram(&mut s, "surface-board", 20);
        for (id, title, xywh, index) in [
            (
                "frame-workbench",
                "Workbench flow",
                "[580,55,300,335]",
                "a1",
            ),
            ("frame-notes", "Spatial notes", "[0,40,520,340]", "a0"),
        ] {
            s.add_block(
                id,
                BlockSpec::Frame {
                    title: title.into(),
                    xywh: Some(xywh.into()),
                    presentation_index: Some(index.into()),
                },
                Some("surface-board"),
                None,
                36,
            )?;
        }

        self.register_seeded(
            DesktopDocMeta {
                id: "doc-board".into(),
                title: "Release Spatial Board".into(),
                summary: "Edgeless whiteboard diagram of desktop shell modules and CRDT pipelines."
                    .into(),
                default_mode: DocMode::Edgeless,
                page_width: None,
                tags: vec!["design".into(), "architecture".into()],
                is_favorite: false,
                trashed: false,
                journal_date: None,
                updated_date_ms: None,
                updated_at_ms,
                outgoing_refs: Vec::new(),
            },
            s,
            "note-board".into(),
            "surface-board".into(),
        );
        Ok(())
    }

    pub(crate) fn seed_doc_journal(
        &mut self,
        today_date: &str,
        updated_at_ms: i64,
    ) -> DocResult<()> {
        let mut s = PageDocSession::new("doc-journal-today", client_id_from_seed(44))?;
        let title = format!("Journal {today_date}");
        s.add_block(
            "root",
            BlockSpec::Page {
                title: title.clone(),
            },
            None,
            None,
            10,
        )?;
        s.add_block("surface-j", BlockSpec::Surface, Some("root"), None, 11)?;
        s.add_block(
            "note-j",
            BlockSpec::Note {
                xywh: Some("[40,60,480,240]".into()),
            },
            Some("root"),
            None,
            12,
        )?;
        s.add_block(
            "h2-j",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H2,
                text: "Daily Focus".into(),
            },
            Some("note-j"),
            None,
            13,
        )?;
        s.add_block(
            "l-j1",
            BlockSpec::List {
                list_type: ListType::Todo,
                text: "Verify Split View live Page + Edgeless sync".into(),
                checked: true,
                order: None,
            },
            Some("note-j"),
            None,
            14,
        )?;
        s.add_block(
            "l-j2",
            BlockSpec::List {
                list_type: ListType::Todo,
                text: "Audit Light and Dark 1440x900 desktop gallery renders".into(),
                checked: false,
                order: None,
            },
            Some("note-j"),
            None,
            15,
        )?;

        s.add_block(
            "p-j",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("note-j"),
            None,
            16,
        )?;
        s.apply_text_delta(
            "p-j",
            "prop:text",
            &[text("See "), reference("doc-arch"), text(".")],
            17,
        )?;

        self.register_seeded(
            DesktopDocMeta {
                id: "doc-journal-today".into(),
                title,
                summary:
                    "Daily journal tracking Split View verification and desktop gallery audit."
                        .into(),
                default_mode: DocMode::Page,
                page_width: None,
                tags: vec!["journal".into()],
                is_favorite: false,
                trashed: false,
                journal_date: Some(today_date.to_string()),
                updated_date_ms: None,
                updated_at_ms,
                outgoing_refs: Vec::new(),
            },
            s,
            "note-j".into(),
            "surface-j".into(),
        );
        Ok(())
    }

    pub(crate) fn seed_doc_trashed(&mut self, updated_at_ms: i64) {
        let Some((session, note_id, surface_id)) = build_basic_doc_session(
            "doc-legacy-draft",
            "Deprecated WebView Notes",
            50,
            client_id_from_seed(50),
        ) else {
            return;
        };
        self.register_seeded(
            DesktopDocMeta {
                id: "doc-legacy-draft".into(),
                title: "Deprecated WebView Notes".into(),
                summary:
                    "Archived migration notes queued in Trash for restore or permanent deletion."
                        .into(),
                default_mode: DocMode::Page,
                page_width: None,
                tags: vec!["release".into()],
                is_favorite: false,
                trashed: true,
                journal_date: None,
                updated_date_ms: None,
                updated_at_ms,
                outgoing_refs: Vec::new(),
            },
            session,
            note_id,
            surface_id,
        );
    }
}

fn seed_surface_diagram(session: &mut PageDocSession, surface_id: &str, base_ms: u64) {
    let elements = [
        (
            "shape-sidebar",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[640,100,180,84]".into(),
                filled: true,
                seed: 101,
                text: Some("AppSidebar".into()),
            },
        ),
        (
            "shape-workbench",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[640,260,180,84]".into(),
                filled: true,
                seed: 102,
                text: Some("Workbench".into()),
            },
        ),
        (
            "conn-flow",
            SurfaceElementSpec::Connector {
                mode: 1,
                seed: 103,
                source: ConnectorEndpointSpec::element("shape-sidebar", Some([0.5, 1.0])),
                target: ConnectorEndpointSpec::element("shape-workbench", Some([0.5, 0.0])),
                text: Some("Route".into()),
                label_xywh: None,
            },
        ),
    ];
    for (idx, (id, spec)) in elements.into_iter().enumerate() {
        let _ = session.add_surface_element(
            surface_id,
            id,
            &format!("a{}", idx + 1),
            spec,
            base_ms + idx as u64,
        );
    }
    let color = |light: &str, dark: &str| {
        Any::Object(Box::new(
            [
                ("light".into(), Any::String(light.into())),
                ("dark".into(), Any::String(dark.into())),
            ]
            .into_iter()
            .collect(),
        ))
    };
    let _ = session.set_surface_element_field(
        surface_id,
        "shape-sidebar",
        "fillColor",
        y_octo::SessionValue::Any(color("#e0f2fe", "#1e3a5f")),
        base_ms + 10,
    );
    let _ = session.set_surface_element_field(
        surface_id,
        "shape-sidebar",
        "strokeColor",
        y_octo::SessionValue::Any(color("#0284c7", "#38bdf8")),
        base_ms + 11,
    );
    let _ = session.set_surface_element_field(
        surface_id,
        "shape-workbench",
        "fillColor",
        y_octo::SessionValue::Any(color("#ede9fe", "#3b2c68")),
        base_ms + 12,
    );
    let _ = session.set_surface_element_field(
        surface_id,
        "shape-workbench",
        "strokeColor",
        y_octo::SessionValue::Any(color("#7c3aed", "#a78bfa")),
        base_ms + 13,
    );
    for (offset, id) in [(14, "shape-sidebar"), (15, "shape-workbench")] {
        let _ = session.set_surface_element_field(
            surface_id,
            id,
            "color",
            y_octo::SessionValue::Any(color("#0f172a", "#f8fafc")),
            base_ms + offset,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use ui::{AppContext, Application, HeadlessPlatform};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, DesktopShellView, doc_store::LocalUpdates};

    const DATE: &str = "2026-12-02";
    const NOW_MS: i64 = 1_764_301_000;

    fn open_and_save(storage: &Rc<LocalUpdates>, edit: impl FnOnce(&mut DesktopDocStore)) {
        let (state, sessions) =
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, DATE, NOW_MS)
                .expect("open showcase");
        let app = Application::with_platform(HeadlessPlatform::new(1, 1, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            let view = cx.new(|cx| DesktopShellView::new(state, cx));
            view.update(cx, |view, cx| {
                view.bind_local_workspaces(sessions, storage.clone(), NOW_MS, cx);
                edit(&mut view.state_mut().store);
                view.save_local_workspaces();
            });
        });
    }

    #[test]
    fn showcase_surface_shapes_store_text_colors_for_both_themes() {
        use blocksuite_playground_doc::read::BlockContent;

        let store = DesktopDocStore::seed_showcase(DATE);
        for (doc_id, surface_id) in [("doc-arch", "surface-arch"), ("doc-board", "surface-board")] {
            let surface = store.docs[doc_id].snapshot().block(surface_id).unwrap();
            let BlockContent::Surface { elements, .. } = &surface.content else {
                panic!("expected a surface block");
            };
            for shape_id in ["shape-sidebar", "shape-workbench"] {
                let shape = elements
                    .iter()
                    .find(|element| element.id == shape_id)
                    .unwrap();
                assert_eq!(
                    shape.props["color"],
                    serde_json::json!({"light": "#0f172a", "dark": "#f8fafc"})
                );
            }
        }
    }

    #[test]
    fn showcase_backlinks_match_before_and_after_hydration() {
        let storage = Rc::new(LocalUpdates::default());
        let expected = ["doc-journal-today", "doc-sync"];
        let backlinks = |store: &DesktopDocStore| {
            let mut ids: Vec<_> = store
                .backlinks_for("doc-arch")
                .into_iter()
                .map(|doc| doc.id.clone())
                .collect();
            ids.sort();
            ids
        };
        assert_eq!(backlinks(&DesktopDocStore::seed_showcase(DATE)), expected);

        open_and_save(&storage, |_| {});
        let (reopened, _) =
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, DATE, NOW_MS)
                .expect("cold reopen showcase");
        for id in expected {
            assert!(reopened.store.get_doc(id).unwrap().is_hydrated());
        }
        assert_eq!(backlinks(&reopened.store), expected);
    }

    #[test]
    fn sync_seed_preserves_code_edits_and_backlinks_in_both_merge_orders() {
        let storage = Rc::new(LocalUpdates::default());
        open_and_save(&storage, |_| {});
        let mut stored = storage.0.borrow().clone();
        let old_seed = seed_sync_protocol_prefix()
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let new_seed = DesktopDocStore::seed_showcase(DATE).docs["doc-sync"]
            .try_session()
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let markers = ["// Old replica\n", "// New replica\n"];
        let updates = [(23, old_seed), (24, new_seed)]
            .into_iter()
            .zip(markers)
            .map(|((client, seed), marker)| {
                let mut peer =
                    PageDocSession::new("doc-sync", client_id_from_seed(client)).unwrap();
                peer.apply_remote_update_v1(&seed).unwrap();
                peer.insert_text("code-sync", "prop:text", 0, marker, 20)
                    .unwrap()
                    .unwrap();
                peer.encode_update_v1().unwrap()
            })
            .collect::<Vec<_>>();

        for order in [[0, 1], [1, 0]] {
            stored.get_mut(SHOWCASE_WORKSPACE_ID).unwrap().insert(
                "doc-sync".into(),
                order.map(|index| updates[index].clone()).into(),
            );
            let (state, _) =
                DesktopAppState::open_local(&stored, ThemeMode::Light, DATE, NOW_MS).unwrap();
            let entry = &state.store.docs["doc-sync"];
            let (code, _) = entry
                .try_session()
                .unwrap()
                .read_editable_text("code-sync")
                .unwrap();
            let (paragraph, _) = entry
                .try_session()
                .unwrap()
                .read_editable_text("p-sync")
                .unwrap();
            let prefix = code.plain.split_once("let store").unwrap().0;
            for marker in markers {
                assert_eq!(prefix.matches(marker).count(), 1, "{order:?}");
            }
            assert_eq!(
                paragraph.plain,
                format!("{SYNC_PARAGRAPH} See  ."),
                "{order:?}"
            );
            assert_eq!(entry.meta.outgoing_refs, ["doc-arch"], "{order:?}");
            assert!(
                state
                    .store
                    .backlinks_for("doc-arch")
                    .iter()
                    .any(|doc| doc.id == "doc-sync"),
                "{order:?}"
            );
        }
    }

    #[test]
    fn showcase_collection_rules_members_and_tag_colors_survive_first_open_and_cold_reopen() {
        let storage = Rc::new(LocalUpdates::default());
        open_and_save(&storage, |_| {});
        let (reopened, _) =
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, DATE, NOW_MS)
                .expect("cold reopen showcase");

        for state in [
            DesktopAppState::seed_showcase(ThemeMode::Light, DATE),
            reopened,
        ] {
            let store = &state.store;
            let root = store.directory.db().root();
            let collections = root.navigation_collections().unwrap().unwrap();
            assert_eq!(collections.len(), 2);
            assert_eq!(store.collections.len(), 2);
            for (id, name, key, method, value, rule, members) in [
                (
                    "col-rust-core",
                    "Rust Native Core",
                    "tags",
                    "include-all",
                    "rust",
                    CollectionRule::HasTag("rust".into()),
                    &["doc-arch", "doc-sync"][..],
                ),
                (
                    "col-whiteboards",
                    "Design Whiteboards",
                    "docPrimaryMode",
                    "is",
                    "edgeless",
                    CollectionRule::ModeIs("edgeless".into()),
                    &["doc-board"][..],
                ),
            ] {
                let collection = collections
                    .iter()
                    .find(|collection| collection.id == id)
                    .unwrap();
                assert_eq!(collection.name, name);
                assert!(collection.allow_list.is_empty());
                assert_eq!(
                    collection.filters,
                    [CollectionFilter {
                        kind: "system".into(),
                        key: key.into(),
                        method: method.into(),
                        value: Some(value.into()),
                    }]
                );
                let projected = store
                    .collections
                    .iter()
                    .find(|collection| collection.id == id)
                    .unwrap();
                assert_eq!(projected.name, name);
                assert_eq!(projected.rules, [rule]);
                let ids: Vec<_> = store
                    .docs_for_collection(id)
                    .iter()
                    .map(|doc| doc.id.as_str())
                    .collect();
                assert_eq!(ids, members);
            }

            let tags = root.navigation_tags().unwrap().unwrap();
            assert_eq!(tags.len(), 5);
            assert_eq!(store.tag_colors.len(), 5);
            for (id, color, rgb) in [
                ("rust", "#1e96eb", 0x1E96EB),
                ("architecture", "#7c5cfa", 0x7C5CFA),
                ("release", "#16a34a", 0x16A34A),
                ("design", "#e11d48", 0xE11D48),
                ("journal", "#d97706", 0xD97706),
            ] {
                let tag = tags.iter().find(|tag| tag.id == id).unwrap();
                assert_eq!(tag.name, id);
                assert_eq!(tag.color, color);
                assert_eq!(store.tag_colors[id], rgb);
            }
        }
    }

    #[test]
    fn clearing_all_showcase_collections_and_tag_definitions_survives_cold_reopen() {
        let storage = Rc::new(LocalUpdates::default());
        open_and_save(&storage, |_| {});
        open_and_save(&storage, |store| {
            for id in ["col-rust-core", "col-whiteboards"] {
                assert!(store.delete_collection(id));
            }
            for id in ["rust", "architecture", "release", "design", "journal"] {
                assert!(store.delete_tag(id));
            }
        });

        let (mut reopened, _) =
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, DATE, NOW_MS)
                .expect("cold reopen cleared showcase");
        let store = &reopened.store;
        let root = store.directory.db().root();
        assert_eq!(root.navigation_collections().unwrap(), Some(Vec::new()));
        assert_eq!(root.navigation_tags().unwrap(), Some(Vec::new()));
        assert!(store.collections.is_empty());
        assert!(store.tag_colors.is_empty());
        assert!(store.all_tags_with_counts().is_empty());

        reopened.switch_workspace(1);
        assert_eq!(
            reopened.store.active_workspace().name,
            "Local Research Vault"
        );
        assert!(reopened.store.visible_docs().is_empty());
        assert!(reopened.store.collections.is_empty());
        assert!(reopened.store.all_tags_with_counts().is_empty());
    }
}
