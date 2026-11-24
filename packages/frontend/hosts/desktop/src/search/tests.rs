use std::{path::Path, rc::Rc, time::Duration};

use affine_client::block_search::{BlockIndexOptions, WorkspaceBlockIndex};
use affine_desktop::{DesktopShellView, quick_search::QuickSearchItem, register_desktop_fonts};
use affine_store::{
    directory::DocMode,
    sqlite::SqliteDocStorage,
    workspace_db::{
        PendingDocUpdate,
        root_doc::{PageIdSource, WorkspaceRootDoc},
    },
};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use futures::executor::block_on;
use tokio::runtime::Runtime;
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, PlatformInputHandler,
    PlatformWindow as _, WindowBounds, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use super::*;
use crate::{
    launch::{Running, boot},
    local_host::HostClock,
};

const NOW_MS: i64 = 1_764_400_000_000;

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "affine-desktop-host-search-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Write page `doc` with one paragraph of `text` to the database `db` of `workspace`, and list
/// it in the root document.
pub(crate) fn add_page(runtime: &Runtime, db: &Path, workspace: &str, doc: &str, text: &str) {
    runtime.block_on(async {
        let storage = SqliteDocStorage::new(db.to_string_lossy());
        storage.connect().await.unwrap();
        let stored = storage.get_doc_readonly(workspace).await.unwrap();
        let stored = stored.map(|record| record.bin).unwrap_or_default();
        let mut root = WorkspaceRootDoc::from_update_v1(workspace, 77, &stored).unwrap();
        root.initialize_meta().unwrap();
        root.create_page(PageIdSource::Explicit(doc), doc, NOW_MS)
            .unwrap();
        let mut page = PageDocSession::new(doc, 78).unwrap();
        page.add_block("page", BlockSpec::Page { title: doc.into() }, None, None, 1)
            .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        let paragraph = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        };
        page.add_block("p", paragraph, Some("note"), None, 3)
            .unwrap();
        let updates = [
            (workspace, root.encode_update_v1().unwrap()),
            (doc, page.encode_update_v1().unwrap()),
        ]
        .map(|(doc_id, update)| PendingDocUpdate {
            doc_id: doc_id.to_owned(),
            update,
        });
        storage
            .push_updates_batch(&updates, None, NOW_MS)
            .await
            .unwrap();
        storage.close().await;
    });
}

#[test]
fn a_worker_starts_at_the_first_search_follows_the_database_and_leaves_or_deletes_its_file() {
    let dir = fresh_dir("worker");
    let runtime = Runtime::new().unwrap();
    let db = dir.join("ws.db");
    let index = dir.join("ws.memidx");
    add_page(&runtime, &db, "ws", "a", "violet quasar");
    let service = BlockSearchService::new(runtime.handle().clone());
    let found = |window: u64| -> Vec<String> {
        let hits = service.search(&db, "ws", window, "quasar".into());
        let mut docs: Vec<_> = block_on(hits)
            .unwrap()
            .unwrap()
            .into_iter()
            .map(|hit| hit.doc_id)
            .collect();
        docs.sort();
        docs
    };

    assert!(service.workers.borrow().is_empty() && !index.exists());
    assert_eq!(found(1), ["a"]);

    // Each search reads the pages that changed in the database.
    add_page(&runtime, &db, "ws", "b", "quasar survey");
    assert_eq!(found(2), ["a", "b"]);

    // The worker stays while one window searches the workspace, then writes the file and ends.
    service.release_window(1);
    assert!(service.workers.borrow().contains_key(&db));
    add_page(&runtime, &db, "ws", "c", "quasar catalog");
    assert_eq!(found(2), ["a", "b", "c"]);
    assert!(!index.exists());
    service.release_window(2);
    assert!(service.workers.borrow().is_empty());
    service.join_stopped();
    assert!(index.is_file(), "a released worker writes its index");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&index).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // A new worker takes over from one that still stops, without a wait in this thread.
    assert_eq!(found(1), ["a", "b", "c"]);
    service.release_window(1);
    assert_eq!(service.stopping.borrow().len(), 1);
    assert_eq!(found(1), ["a", "b", "c"]);
    assert!(service.stopping.borrow().is_empty());
    service.release_window(1);
    service.join_stopped();

    // A discard ends the worker and deletes the file. A later search starts again.
    assert_eq!(found(1), ["a", "b", "c"]);
    service.discard(&db);
    assert!(service.workers.borrow().is_empty() && !index.exists());
    assert_eq!(found(1), ["a", "b", "c"]);
    service.discard_dir(&dir);
    assert!(service.workers.borrow().is_empty() && !index.exists());

    // A quit keeps the index files: of the worker that runs and of the one that stops.
    let other = dir.join("other.db");
    add_page(&runtime, &other, "other", "o", "quasar notes");
    let hits = service.search(&other, "other", 2, "quasar".into());
    assert_eq!(block_on(hits).unwrap().unwrap().len(), 1);
    service.release_window(2);
    assert_eq!(found(1), ["a", "b", "c"]);
    service.shut_down();
    assert!(service.workers.borrow().is_empty() && service.stopping.borrow().is_empty());
    for (db, workspace) in [(&db, "ws"), (&other, "other")] {
        let sidecar = sidecar_path(db);
        assert!(sidecar.is_file(), "{workspace}: a quit deleted the index");
        // The index of the file is equal to the database: no page is read again.
        let mut reopened =
            WorkspaceBlockIndex::open(Some(sidecar), BlockIndexOptions::default()).unwrap();
        let report = runtime.block_on(async {
            let storage = SqliteDocStorage::open_read_only(db.to_string_lossy());
            let report = reopened.reconcile(&storage, workspace).await.unwrap();
            storage.close().await;
            report
        });
        assert_eq!(report.indexed + report.removed, 0, "{workspace}");
        assert!(
            !reopened.search("quasar").unwrap().is_empty(),
            "{workspace}"
        );
    }
    drop(runtime);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn quick_search_finds_a_saved_block_and_a_click_opens_the_page_at_the_block() {
    let dir = fresh_dir("shell");
    let clock: HostClock = Rc::new(|| NOW_MS);
    let booted = boot(&dir, None, ThemeMode::Light, clock).unwrap();
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let mut running: Option<Running> = None;
    let handle = app.update(|cx| {
        register_desktop_fonts(cx).expect("desktop fonts");
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1280.0), px(800.0)),
                ))),
                ..WindowOptions::default()
            },
            |_, cx| {
                cx.new(|cx| {
                    let (shell, mounted) = booted.mount(cx);
                    running = Some(mounted);
                    shell
                })
            },
        )
        .expect("desktop window")
    });
    let running = running.expect("mounted");
    let window = platform.windows().into_iter().next().expect("window");
    let frame = || {
        window.request_frame();
        platform.run_until_parked();
    };
    let shell = |act: &mut dyn FnMut(
        &mut DesktopShellView,
        &mut ui::Window,
        &mut ui::Context<DesktopShellView>,
    )| {
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| act(shell, window, cx))
                .expect("shell")
        })
    };
    frame();

    // Two pages: the target is far down the second one. Open the first.
    let (mut workspace, mut doc, mut block, mut other) = Default::default();
    shell(&mut |shell, _, _| {
        let state = shell.state_mut();
        other = state.create_new_doc(DocMode::Page);
        doc = state.create_new_doc(DocMode::Page);
        let now = state.logical_clock_ms;
        for line in 0..28 {
            let text = format!("Observation {line}: record the sky.");
            state.store.append_paragraph(&doc, &text, now).unwrap();
        }
        block = state
            .store
            .append_paragraph(&doc, "Observe the violet quasar tonight.", now)
            .unwrap();
        state.open_doc_in_active_pane(&other);
        workspace = state.store.active_workspace().id.clone();
    });
    frame();
    running.save().unwrap();
    let pool = running.pool.clone();
    assert!(
        pool.search.workers.borrow().is_empty(),
        "a worker runs before a search"
    );
    let index = dir.join(format!("workspaces/workspace/local/{workspace}.memidx"));
    assert!(!index.exists());

    let click = |id: &str| {
        let mut at = None;
        shell(&mut |_, window, _| {
            let bounds = window.frame_snapshot().elements[id].bounds;
            at = Some(point(
                px(bounds.x + bounds.width * 0.5),
                px(bounds.y + bounds.height * 0.5),
            ));
        });
        window.simulate_click(at.expect("element"));
        frame();
    };
    click("desktop.sidebar.quick_search");
    let mut input = window.clone();
    let mut handler: PlatformInputHandler = input.take_input_handler().expect("search input");
    handler.replace_text_in_range(Some(0..0), "quasar");
    input.set_input_handler(handler);
    frame();
    // The search starts after the 100 ms of the shell, and the worker answers it.
    platform.advance_clock(Duration::from_millis(100));
    platform.run_until_parked();
    pool.search.wait_idle();
    platform.run_until_parked();
    frame();
    shell(&mut |shell, _, _| {
        let items = shell.state().quick_search.items(&shell.state().store);
        assert!(
            items.iter().any(|item| matches!(
                item,
                QuickSearchItem::Block { hit, .. }
                    if hit.doc_id == doc
                        && hit.block_id == block
                        && hit.snippet.iter().any(|part| part.matched && part.text == "quasar")
            )),
            "{items:?}"
        );
    });

    let row = format!("desktop.qs.block.{doc}.{block}");
    click(&row);
    frame();
    shell(&mut |shell, _, cx| {
        let pane = shell.state().split.active();
        assert_eq!(pane.active_route().doc_id(), Some(doc.as_str()));
        assert!(!shell.state().quick_search.open);
        let editor = shell.editor_host().pane_entity(pane.id).unwrap();
        let editor = editor.read(cx);
        assert_eq!(editor.block_selection(), [block.as_str()]);
        assert!(editor.scroll_offset() > 0.0);
    });

    // A window that closes releases the worker, which writes its index.
    pool.remove_window(running.window);
    assert!(pool.search.workers.borrow().is_empty());
    pool.search.join_stopped();
    assert!(index.is_file());
    running.close().unwrap();
    drop((running, pool));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn burst_of_72_searches_answers_the_last_query_and_handles_canceled_receivers() {
    let dir = fresh_dir("burst-72");
    let runtime = Runtime::new().unwrap();
    let db = dir.join("ws.db");
    add_page(&runtime, &db, "ws", "a", "alpha quasar");
    add_page(&runtime, &db, "ws", "b", "final supernova");
    let service = BlockSearchService::new(runtime.handle().clone());

    let mut pending = Vec::with_capacity(72);
    for _ in 0..71 {
        pending.push(service.search(&db, "ws", 1, "quasar".into()));
    }
    let last = service.search(&db, "ws", 1, "supernova".into());
    let hits = block_on(last)
        .expect("the 72nd query must not be dropped")
        .expect("search");
    let docs: Vec<_> = hits.into_iter().map(|hit| hit.doc_id).collect();
    assert_eq!(docs, ["b"]);
    drop(pending);

    // Dropping a receiver before the worker runs leaves the worker healthy for the next search.
    let dropped = service.search(&db, "ws", 1, "quasar".into());
    drop(dropped);
    let follow_up = service.search(&db, "ws", 1, "quasar".into());
    let hits = block_on(follow_up).expect("follow-up").expect("search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].doc_id, "a");

    service.shut_down();
    drop(runtime);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn switching_workspace_then_discarding_cancels_the_previous_worker_without_writing_an_index() {
    let dir = fresh_dir("switch-discard");
    let runtime = Runtime::new().unwrap();
    let db = dir.join("ws.db");
    let index = sidecar_path(&db);
    add_page(&runtime, &db, "ws", "a", "violet quasar");
    let service = BlockSearchService::new(runtime.handle().clone());

    let hits = service.search(&db, "ws", 1, "quasar".into());
    assert_eq!(block_on(hits).unwrap().unwrap().len(), 1);
    assert!(!index.exists());

    // Leave the workspace (moves W1 to stopping), return (W2 takes W1), then discard immediately.
    service.release_window(1);
    let _ = service.search(&db, "ws", 1, "quasar".into());
    service.discard(&db);

    assert!(service.workers.borrow().is_empty());
    assert!(service.stopping.borrow().is_empty());
    assert!(!index.exists(), "discard left a sidecar on disk");
    assert!(!db.with_extension("memidx.tmp").exists());

    drop(runtime);
    let _ = std::fs::remove_dir_all(dir);
}
