//! Database backlink rows in the inspector: the row cache and its rebuild triggers, the
//! template read that never waits for a held session directory, the 100-row limit, the
//! cold read allocations, the `localeCompare` order, and the Web `0.27.5` name column and reference tab stop.

use std::{
    collections::BTreeMap,
    hint::black_box,
    sync::{Arc, Mutex},
    time::Instant,
};

use affine_client::{HostKind, WorkspaceSession};
use affine_desktop::{
    DesktopAppState, DesktopDocStore, DesktopRoute, DesktopShellView, DocInspectorTab,
    doc_store::SessionWriter, register_desktop_fonts,
};
use affine_store::{directory::DocMode, workspace_db::WorkspaceDbTableName};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::{
    schema::{
        BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
        ParagraphType,
    },
    session::PageDocSession,
};
use serde_json::json;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, DebugElementSnapshot, HeadlessPlatform,
    HeadlessWindow, KeyDownEvent, Keystroke, PlatformInput, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;
use y_octo::{AHashMap, Any, TextDeltaOp, TextInsert, TypePath, TypeTarget};

const TARGET: &str = "doc-sync";
const NOW: i64 = 1_900_000_000_000;
/// Web `propertyNameContainer` width.
const NAME_WIDTH: f32 = 160.0;

fn column(id: &str, kind: &str, name: &str) -> DatabaseColumnSpec {
    DatabaseColumnSpec {
        id: id.into(),
        column_type: kind.into(),
        name: name.into(),
        data: json!({}),
    }
}

fn shown_columns() -> Vec<DatabaseColumnSpec> {
    vec![
        column("col-title", "title", "Title"),
        column("col-estimate", "number", "Estimate"),
        column("col-done", "checkbox", "Done"),
        column("col-notes", "rich-text", "Notes"),
    ]
}

/// Apply `edit` to a replica of `doc` and merge the result as an editor pane does.
fn remote_edit(
    store: &mut DesktopDocStore,
    doc: &str,
    client_id: u64,
    edit: impl FnOnce(&mut PageDocSession, &str),
) -> Result<()> {
    let entry = store.docs.get_mut(doc).context("document")?;
    let mut replica = PageDocSession::new(doc, client_id)?;
    replica.apply_remote_update_v1(&entry.try_session_mut().unwrap().encode_update_v1()?)?;
    edit(&mut replica, &entry.note_id.clone());
    let diff =
        replica.encode_diff_v1(&entry.try_session_mut().unwrap().encode_state_vector_v1()?)?;
    anyhow::ensure!(store.apply_remote_doc_update(doc, &diff), "merge {doc}");
    Ok(())
}

/// Add a database to `doc` whose rows reference `target`.
fn add_database(
    store: &mut DesktopDocStore,
    doc: &str,
    (db, title): (&str, &str),
    columns: Vec<DatabaseColumnSpec>,
    (target, rows): (&str, &[String]),
) -> Result<()> {
    let rows: Vec<_> = rows.iter().map(|row| (row.as_str(), target)).collect();
    add_database_with_row_targets(store, doc, (db, title), columns, &rows)
}

fn add_database_with_row_targets(
    store: &mut DesktopDocStore,
    doc: &str,
    (db, title): (&str, &str),
    columns: Vec<DatabaseColumnSpec>,
    rows: &[(&str, &str)],
) -> Result<()> {
    let cells = rows
        .iter()
        .map(|&(row, _)| {
            let values =
                BTreeMap::from([("col-estimate".to_owned(), DatabaseCellSpec::Number(3.0))]);
            (row.to_owned(), values)
        })
        .collect();
    remote_edit(store, doc, 0x7e57, |replica, note| {
        let spec = DatabaseSpec {
            title: title.into(),
            columns,
            views: vec![DatabaseViewSpec {
                id: "view-table".into(),
                name: "Table".into(),
                mode: "table".into(),
                raw: json!({"columns": []}),
            }],
            cells,
        };
        let result = replica.structural_edit(100, |page| {
            page.add_block(db, BlockSpec::Database(spec), Some(note), None, 101)?;
            for &(row, target) in rows {
                let mut reference = AHashMap::default();
                reference.insert("type".to_owned(), Any::String("LinkedPage".into()));
                reference.insert("pageId".to_owned(), Any::String(target.into()));
                let format =
                    BTreeMap::from([("reference".to_owned(), Any::Object(Box::new(reference)))]);
                let text = BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                };
                page.add_block(row, text, Some(db), None, 102)?;
                page.inner_mut().text_apply_delta(
                    &TypeTarget::Path(TypePath::root("blocks").key(row).key("prop:text")),
                    &[TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(format),
                    }],
                )?;
            }
            Ok(())
        });
        assert!(result.is_ok(), "{result:?}");
    })
}

/// A workspace whose `parents` documents each hold one database with `rows_each` rows that
/// link to `TARGET`, named `Database 000`, `Database 001`, ...
fn workspace(parents: usize, rows_each: usize) -> Result<(DesktopAppState, Vec<String>)> {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let mut docs = Vec::new();
    for i in 0..parents {
        let doc = (state.store).create_doc(format!("Parent {i:03}"), DocMode::Page, None, NOW);
        let rows: Vec<String> = (0..rows_each).map(|r| format!("row-{i:03}-{r}")).collect();
        let db = format!("db-{i:03}");
        let title = format!("Database {i:03}");
        add_database(
            &mut state.store,
            &doc,
            (&db, &title),
            shown_columns(),
            (TARGET, &rows),
        )?;
        docs.push(doc);
    }
    Ok((state, docs))
}

fn set_template(store: &mut DesktopDocStore, doc: &str, on: bool) -> Result<()> {
    let db = store.directory.db_mut();
    let flag = [("isTemplate", Some(json!(on)))];
    if db
        .patch_db_row_fields(WorkspaceDbTableName::DocProperties, doc, &flag)?
        .is_none()
    {
        let row = json!({"id": doc, "isTemplate": on});
        db.upsert_db_row(WorkspaceDbTableName::DocProperties, &row)?;
    }
    Ok(())
}

fn builds() -> (u64, u64) {
    let work = DesktopDocStore::database_backlink_work();
    (work.row_builds, work.cell_reads)
}

#[test]
fn database_backlink_rows_limit_candidates_before_filtering_templates() -> Result<()> {
    // One database per parent. Mark the first candidate in document ID order as a template.
    for candidates in [100, 101, 102] {
        let (mut state, docs) = workspace(candidates, 1)?;
        let mut ordered: Vec<_> = docs.iter().enumerate().collect();
        ordered.sort_by_key(|&(_, doc)| doc);
        set_template(&mut state.store, ordered[0].1, true)?;
        let mut expected: Vec<_> = ordered[1..100]
            .iter()
            .map(|(i, _)| format!("Database {i:03}"))
            .collect();
        expected.sort();
        let rows = state.store.database_backlinks(TARGET);
        let names: Vec<_> = rows.iter().map(|row| row.database_name.as_str()).collect();
        assert_eq!(names, expected, "{candidates}");
        let cells: Vec<_> = rows[0].cells.iter().map(|(c, _)| c.name.as_str()).collect();
        assert_eq!(cells, ["Done", "Estimate", "Notes"], "{candidates}");
    }
    Ok(())
}

#[test]
fn database_backlink_rows_count_self_references_and_refresh_after_edits() -> Result<()> {
    let target = "doc-arch";
    for (count, remaining) in [(99, 1), (100, 0)] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let store = &mut state.store;
        let external = ["row-first", "row-second"];
        add_database(
            store,
            "doc-board",
            ("db-external", "External"),
            shown_columns(),
            (target, &external.map(str::to_owned)),
        )?;

        let mut cache = Default::default();
        let mut assert_rows = |store: &DesktopDocStore, expected: &[&str]| {
            let (rows, settled) = store.database_backlink_rows(target, &mut cache);
            assert!(settled);
            let ids: Vec<_> = rows.iter().map(|row| row.row_id.as_str()).collect();
            assert_eq!(ids, expected);
        };

        assert_rows(store, &external);
        let self_rows: Vec<_> = (0..count)
            .map(|index| format!("self-row-{index}"))
            .collect();
        add_database(
            store,
            target,
            ("db-self", "Self"),
            shown_columns(),
            (target, &self_rows),
        )?;
        assert_rows(store, &external[..remaining]);
        let link_updates = store.derived_work().link_index_updates;
        remote_edit(store, target, 0x7e58, |replica, note| {
            replica.delete_block_subtree(note, "db-self", 200).unwrap();
        })?;
        assert_eq!(store.derived_work().link_index_updates, link_updates);
        assert_rows(store, &external);
    }
    Ok(())
}

#[test]
fn database_backlink_rows_limit_candidates_before_filtering_hidden_columns() -> Result<()> {
    for hidden_count in [99, 100] {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let hidden: Vec<_> = (0..hidden_count).map(|i| format!("hidden-{i}")).collect();
        add_database(
            &mut store,
            "doc-arch",
            ("db-hidden", "Hidden"),
            vec![column("col-title", "title", "Title")],
            (TARGET, &hidden),
        )?;
        let shown = ["row-first", "row-second"];
        add_database(
            &mut store,
            "doc-board",
            ("db-shown", "Shown"),
            shown_columns(),
            (TARGET, &shown.map(str::to_owned)),
        )?;
        let (rows, settled) = store.database_backlink_rows(TARGET, &mut Default::default());
        assert!(settled);
        let ids: Vec<_> = rows.iter().map(|row| row.row_id.as_str()).collect();
        assert_eq!(ids, shown[..100 - hidden_count]);
    }
    Ok(())
}

fn allocated_bytes<T>(run: impl FnOnce() -> T) -> (T, u64) {
    let (output, stats) = crate::alloc::measure(run);
    (output, stats.bytes)
}

#[test]
fn database_backlink_rows_match_literal_targets_and_follow_source_lifecycle() -> Result<()> {
    let mut store = DesktopDocStore::seed_showcase("2026-12-02");
    for (doc, rows) in [
        ("doc-board", &[("row-board", "doc-sync#block")][..]),
        (
            "doc-arch",
            &[
                ("row-z-exact", TARGET),
                ("row-a-query", "doc-sync?mode=page"),
                ("row-suffix", "doc-sync-suffix"),
                ("row-percent-question", "doc-sync%3Ffoo"),
                ("row-percent-hash", "doc-sync%23bar"),
            ][..],
        ),
    ] {
        add_database_with_row_targets(
            &mut store,
            doc,
            ("db-links", "Links"),
            shown_columns(),
            rows,
        )?;
    }

    for (target, expected) in [
        ("doc-sync-suffix", &[("doc-arch", "row-suffix")][..]),
        (
            "doc-sync%3Ffoo",
            &[("doc-arch", "row-percent-question")][..],
        ),
        ("doc-sync%23bar", &[("doc-arch", "row-percent-hash")][..]),
        ("doc-sync?mode=page", &[][..]),
        ("doc-sync#block", &[][..]),
    ] {
        let (rows, settled) = store.database_backlink_rows(target, &mut Default::default());
        assert!(settled, "{target}");
        let actual: Vec<_> = rows
            .iter()
            .map(|row| (row.doc_id.as_str(), row.row_id.as_str()))
            .collect();
        assert_eq!(actual, expected, "{target}");
    }

    let all = [
        ("doc-arch", "row-z-exact"),
        ("doc-arch", "row-a-query"),
        ("doc-board", "row-board"),
    ];
    let mut cache = Default::default();
    let mut assert_rows = |store: &DesktopDocStore, expected: &[(&str, &str)]| {
        let (rows, settled) = store.database_backlink_rows(TARGET, &mut cache);
        assert!(settled);
        let actual: Vec<_> = rows
            .iter()
            .map(|row| (row.doc_id.as_str(), row.row_id.as_str()))
            .collect();
        assert_eq!(actual, expected);
    };
    assert_rows(&store, &all);
    assert!(store.trash_doc(TARGET, NOW));
    assert_rows(&store, &all);
    assert!(store.permanently_delete_doc(TARGET));
    assert!(!store.docs.contains_key(TARGET));
    assert_rows(&store, &all);
    assert!(store.trash_doc("doc-arch", NOW));
    assert_rows(&store, &all[2..]);
    assert!(store.restore_doc("doc-arch", NOW));
    assert_rows(&store, &all);
    assert!(store.trash_doc("doc-arch", NOW));
    assert!(store.permanently_delete_doc("doc-arch"));
    assert!(!store.docs.contains_key("doc-arch"));
    assert_rows(&store, &all[2..]);
    Ok(())
}

#[test]
fn database_backlink_cold_row_allocations_stay_flat_as_the_workspace_grows() -> Result<()> {
    let (mut state, docs) = workspace(2, 1)?;
    let store = &mut state.store;
    let mut measurements = Vec::new();
    for unrelated in [50, 5_000] {
        for _ in store.docs.len()..unrelated + docs.len() {
            let id = store.create_doc("Unrelated", DocMode::Page, None, NOW);
            assert!(!id.is_empty());
        }
        assert_eq!(store.docs.len(), unrelated + docs.len());
        let ((rows, settled), bytes) =
            allocated_bytes(|| store.database_backlink_rows(TARGET, &mut Default::default()));
        assert!(settled);
        let source_ids: Vec<_> = rows.iter().map(|row| &row.doc_id).collect();
        assert_eq!(source_ids, docs.iter().collect::<Vec<_>>());
        println!("Cold rows with {unrelated} unrelated documents: {bytes} B");
        if !cfg!(debug_assertions) {
            const QUERIES: u32 = 1_000;
            let mut samples = [0.0; 5];
            for sample in &mut samples {
                let start = Instant::now();
                for _ in 0..QUERIES {
                    black_box(store.database_backlink_rows(TARGET, &mut Default::default()));
                }
                *sample = start.elapsed().as_secs_f64() * 1_000.0;
            }
            samples.sort_by(f64::total_cmp);
            println!(
                "Cold rows with {unrelated} unrelated documents: {:.3} ms per {QUERIES} queries, median of {} samples ({samples:?})",
                samples[2],
                samples.len()
            );
        }
        measurements.push(bytes);
    }
    assert!(measurements[0].abs_diff(measurements[1]) < 4_096);
    Ok(())
}

#[test]
fn database_backlink_cold_reads_do_not_copy_unrelated_properties() -> Result<()> {
    let (mut state, docs) = workspace(1, 1)?;
    let store = &mut state.store;
    let parent = &docs[0];
    let property = store
        .create_custom_property(parent, "Notes", "text")
        .context("create unrelated property")?;
    assert!(store.set_custom_property_value(parent, &property, "short"));
    let (small, small_bytes) = allocated_bytes(|| store.database_backlinks(TARGET));
    assert!(store.set_custom_property_value(parent, &property, &"x".repeat(1024 * 1024)));
    let (large, large_bytes) = allocated_bytes(|| store.database_backlinks(TARGET));
    println!("Cold read: short property {small_bytes} B, 1 MiB property {large_bytes} B");
    assert_eq!(small.len(), 1);
    assert_eq!(small, large);
    assert!(large_bytes.abs_diff(small_bytes) < 4096);
    Ok(())
}

#[test]
fn database_backlink_rows_and_cells_rebuild_only_when_their_sources_change() -> Result<()> {
    let (mut state, docs) = workspace(4, 2)?;
    let unrelated = state
        .store
        .create_doc("Unrelated", DocMode::Page, None, NOW);
    let mut cache = Default::default();
    let (rows, settled) = state.store.database_backlink_rows(TARGET, &mut cache);
    assert!(settled);
    assert_eq!(rows.len(), 8);
    let first = rows[0].clone();
    state.store.database_backlink_cells(&mut cache, &first);
    let built = builds();
    for _ in 0..3 {
        let (again, settled) = state.store.database_backlink_rows(TARGET, &mut cache);
        assert!(settled && std::rc::Rc::ptr_eq(&rows, &again));
        state.store.database_backlink_cells(&mut cache, &first);
    }
    assert_eq!(builds(), built, "idle reads build nothing");

    remote_edit(&mut state.store, &unrelated, 0x7e57, |replica, note| {
        let text = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Typing elsewhere".into(),
        };
        let result = replica.structural_edit(200, |page| {
            page.add_block("p-elsewhere", text, Some(note), None, 201)
                .map(|_| ())
        });
        assert!(result.is_ok());
    })?;
    state.store.database_backlink_rows(TARGET, &mut cache);
    state.store.database_backlink_cells(&mut cache, &first);
    assert_eq!(builds(), built, "an edit of an unrelated document");

    type Edit = Box<dyn Fn(&mut DesktopDocStore, &[String]) -> Result<()>>;
    let edits: [(&str, Edit, usize); 4] = [
        (
            "a source edit",
            Box::new(|store, docs| {
                store
                    .append_paragraph(&docs[0], "More", NOW)
                    .map(|_| ())
                    .context("append")
            }),
            8,
        ),
        (
            "a renamed parent",
            Box::new(|store, docs| {
                anyhow::ensure!(store.rename_doc(&docs[1], "Renamed", NOW));
                Ok(())
            }),
            8,
        ),
        (
            "a template flag",
            Box::new(|store, docs| set_template(store, &docs[2], true)),
            6,
        ),
        (
            "a trashed parent",
            Box::new(|store, docs| {
                anyhow::ensure!(store.trash_doc(&docs[3], NOW));
                Ok(())
            }),
            4,
        ),
    ];
    for (label, edit, expected) in edits {
        let before = builds();
        edit(&mut state.store, &docs)?;
        let (rows, settled) = state.store.database_backlink_rows(TARGET, &mut cache);
        assert!(settled, "{label}");
        assert_eq!(rows.len(), expected, "{label}");
        assert_eq!(builds().0, before.0 + 1, "{label}");
    }
    let renamed = state.store.database_backlink_rows(TARGET, &mut cache).0;
    assert!(renamed.iter().any(|row| row.doc_title == "Renamed"));

    let before = builds();
    let first = renamed[0].clone();
    state.store.database_backlink_cells(&mut cache, &first);
    state.store.database_backlink_cells(&mut cache, &first);
    assert_eq!(builds().1, before.1 + 1, "one read per document revision");
    Ok(())
}

#[test]
fn database_backlink_rows_never_wait_for_a_held_session_directory() -> Result<()> {
    let (mut state, docs) = workspace(2, 1)?;
    set_template(&mut state.store, &docs[1], true)?;
    let workspace = state.store.active_workspace().id.clone();
    let session = WorkspaceSession::new(&workspace, "user", 1, HostKind::Native, "", "", 123)?;
    let session = Arc::new(Mutex::new(session));
    let store = &mut state.store;
    store.bind_writer(SessionWriter::new(
        workspace,
        Arc::clone(&session),
        Default::default(),
        123,
    ));
    let directory = session
        .lock()
        .map_err(|_| anyhow::anyhow!("session"))?
        .directory()
        .shared_directory();

    // The session directory has no template flags yet, so both parents show.
    let mut cache = Default::default();
    let (rows, settled) = store.database_backlink_rows(TARGET, &mut cache);
    assert!(settled);
    assert_eq!(rows.len(), 2);
    {
        let _session = session.lock().map_err(|_| anyhow::anyhow!("session"))?;
        let (rows, settled) = store.database_backlink_rows(TARGET, &mut cache);
        assert!(settled, "the rows never take the session lock");
        assert_eq!(rows.len(), 2);
    }
    {
        let _directory = directory.lock().map_err(|_| anyhow::anyhow!("directory"))?;
        let before = builds();
        let (rows, settled) = store.database_backlink_rows(TARGET, &mut cache);
        assert!(!settled);
        assert_eq!(
            (rows.len(), builds()),
            (2, before),
            "the previous rows of the same target"
        );

        // Without previous rows, the store's copy of the flags filters the first build.
        let mut fresh = Default::default();
        let (rows, settled) = store.database_backlink_rows(TARGET, &mut fresh);
        assert!(!settled);
        assert_eq!(rows.len(), 1);
        let other = store.database_backlink_rows("doc-arch", &mut cache);
        assert!(
            !other.1 && other.0.is_empty(),
            "rows never carry over to another target"
        );
    }
    let (rows, settled) = store.database_backlink_rows(TARGET, &mut cache);
    assert!(settled);
    assert_eq!(rows.len(), 2, "the session directory has no template flag");
    Ok(())
}

#[test]
fn database_backlink_rows_and_columns_follow_locale_compare_order() -> Result<()> {
    const NAMES: [&str; 6] = ["Zebra", "École", "alpha", "Ångström", "Apple", "Éclair"];
    const ORDER: [&str; 6] = ["alpha", "Ångström", "Apple", "Éclair", "École", "Zebra"];
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let columns = NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| column(&format!("col-{i}"), "number", name))
        .collect::<Vec<_>>();
    for (i, name) in NAMES.iter().enumerate() {
        let doc = state
            .store
            .create_doc(format!("Parent {i}"), DocMode::Page, None, NOW);
        let row = [format!("row-{i}")];
        add_database(
            &mut state.store,
            &doc,
            (&format!("db-{i}"), name),
            columns.clone(),
            (TARGET, &row),
        )?;
    }
    let rows = state.store.database_backlinks(TARGET);
    let databases: Vec<_> = rows.iter().map(|row| row.database_name.as_str()).collect();
    assert_eq!(databases, ORDER);
    let cells: Vec<_> = rows[0].cells.iter().map(|(c, _)| c.name.as_str()).collect();
    assert_eq!(cells, ORDER);
    Ok(())
}

struct Shell {
    platform: std::rc::Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn new(mut state: DesktopAppState) -> Result<Self> {
        state.open_doc_in_active_pane(TARGET);
        state.inspector_tab = Some(DocInspectorTab::Info);
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx)?;
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
        })?;
        let window = platform.windows().into_iter().next().context("window")?;
        let shell = Self {
            platform,
            app,
            handle,
            window,
        };
        shell.frame()?;
        Ok(shell)
    }

    /// Render the shell again without any change.
    fn frame(&self) -> Result<()> {
        self.app
            .update(|cx| self.handle.update(cx, |_, _, cx| cx.notify()))?;
        self.window.request_frame();
        self.platform.run_until_parked();
        Ok(())
    }

    fn element(&self, id: &str) -> Result<DebugElementSnapshot> {
        self.app
            .update(|cx| {
                self.handle.update(cx, |_, window, _| {
                    window.frame_snapshot().elements.get(id).cloned()
                })
            })?
            .with_context(|| format!("find {id}"))
    }

    fn click(&self, id: &str) -> Result<()> {
        let rect = self.element(id)?.bounds;
        let center = point(
            px(rect.x + rect.width / 2.0),
            px(rect.y + rect.height / 2.0),
        );
        self.window.simulate_click(center);
        self.frame()
    }

    fn key(&self, key: &'static str) -> Result<()> {
        self.window
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse(key)?,
                is_held: false,
                prefer_character_input: false,
            }));
        self.frame()
    }

    fn route(&self) -> Result<DesktopRoute> {
        self.app.update(|cx| {
            self.handle.update(cx, |shell, _, _| {
                shell.state.split.active().active_route().clone()
            })
        })
    }
}

#[test]
fn database_backlink_panel_idle_frames_rebuild_nothing_and_tab_reaches_the_reference() -> Result<()>
{
    let (state, _) = workspace(32, 4)?;
    let (rows, _) = state
        .store
        .database_backlink_rows(TARGET, &mut Default::default());
    let row = rows.first().context("first backlink row")?;
    let parent = row.doc_id.clone();
    let header = format!("desktop.inspector.database.{}", row.key);
    let shell = Shell::new(state)?;
    shell.element(&header)?;
    let idle = builds();
    for _ in 0..3 {
        shell.frame()?;
    }
    assert_eq!(builds(), idle, "collapsed idle frames");

    shell.click(&header)?;
    assert_eq!(
        builds().1,
        idle.1 + 1,
        "expanding reads the cells of one row"
    );
    let expanded = builds();
    for _ in 0..3 {
        shell.frame()?;
    }
    assert_eq!(builds(), expanded, "expanded idle frames");

    let cell = shell
        .element(&format!("{header}.cell.col-estimate"))?
        .bounds;
    let name = shell
        .element(&format!("{header}.cell.col-estimate.name"))?
        .bounds;
    let value = shell
        .element(&format!("{header}.cell.col-estimate.value"))?
        .bounds;
    assert_eq!(
        (name.x, name.width, name.height),
        (cell.x, NAME_WIDTH, 30.0)
    );
    assert_eq!(
        value.x,
        cell.x + NAME_WIDTH,
        "the value starts right after the name"
    );

    assert!(shell.element(&header)?.focused);
    shell.key("tab")?;
    let reference = format!("{header}.ref");
    assert!(
        shell.element(&reference)?.focused,
        "Tab stops on the reference"
    );
    shell.key("shift-tab")?;
    assert!(shell.element(&header)?.focused);
    shell.key("tab")?;
    shell.key("enter")?;
    assert_eq!(shell.route()?, DesktopRoute::Doc(parent));
    Ok(())
}
