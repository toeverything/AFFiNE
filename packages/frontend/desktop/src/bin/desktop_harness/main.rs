//! Deterministic offscreen verification, SQLite stress test, and screenshot gallery CLI
//! for `affine-desktop`:
//! - `audit`: renders all core states in Light & Dark at `1440×900` and `1280×720` and runs
//!   `audit_frame_snapshot`, which also flags elements past the window that no scroll
//!   container accounts for.
//! - `gallery --out <dir>`: renders `1440×900` Light & Dark PNGs for all desktop shell states.
//! - `stress-sqlite --db <path>`: opens a real `.affine` SQLite workspace in place, asserts
//!   zero writeback (byte-identical SHA-256), renders AppSidebar + SplitView + QuickSearch,
//!   and prints strictly sanitized aggregate metrics.
//! - `scale`: renders `10 / 100 / 1,000` document workspaces at `1280×720` and asserts
//!   deterministic work counts: mounted sidebar rows stay within the viewport and overscan,
//!   warm frames rebuild no derived view, row index, or search index, and cold reads of
//!   every document from one SQLite file open one read connection.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

#[path = "../../../tests/desktop_integration/cloud_shell.rs"]
mod cloud_fixture;
mod collab_gallery;
mod collab_gallery_ports;
mod settings_gallery;
mod sidebar_notif_gallery;

use affine_client::remote::RemoteError;
use affine_desktop::{
    ContentHash, DesktopAppState, DesktopDocStore, DesktopRoute, DesktopShellView, DocInspectorTab,
    register_desktop_fonts,
};
use affine_store::directory::DocMode;
use anyhow::{Context as _, Result, bail};
use serde_json::json;
use ui::{
    Application, ApplicationHandle, Bounds, FrameSnapshot, HeadlessPlatform, HeadlessWindow,
    WindowBounds, WindowHandle, WindowOptions, audit_frame_snapshot, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

struct DesktopSession {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    window_handle: WindowHandle<DesktopShellView>,
    headless_win: HeadlessWindow,
}

fn start_session(
    width: u32,
    height: u32,
    scale_factor: f32,
    state: DesktopAppState,
) -> Result<DesktopSession> {
    let platform = HeadlessPlatform::new(width, height, scale_factor);
    let init_cell: Rc<RefCell<Option<Result<WindowHandle<DesktopShellView>>>>> =
        Rc::new(RefCell::new(None));
    let init_out = init_cell.clone();
    let state_cell = RefCell::new(Some(state));

    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let res = (|| -> Result<WindowHandle<DesktopShellView>> {
            register_desktop_fonts(cx).context("registering desktop fonts")?;
            let initial_state = state_cell
                .borrow_mut()
                .take()
                .context("state already moved")?;
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(height as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(initial_state, cx)),
            )
            .context("opening headless DesktopShellView window")
        })();
        *init_out.borrow_mut() = Some(res);
    });

    let window_handle = init_cell
        .borrow_mut()
        .take()
        .context("headless app did not execute")??;
    let headless_win = platform
        .windows()
        .into_iter()
        .next()
        .context("headless window not registered")?;

    Ok(DesktopSession {
        platform,
        app,
        window_handle,
        headless_win,
    })
}

impl DesktopSession {
    fn update_state<R>(&self, f: impl FnOnce(&mut DesktopAppState) -> R) -> Result<R> {
        let res = self.app.update(|cx| {
            self.window_handle.update(cx, |view, _, cx| {
                let out = f(view.state_mut());
                cx.notify();
                out
            })
        })?;
        self.platform.run_until_parked();
        Ok(res)
    }

    fn frame(&self) -> Result<FrameSnapshot> {
        self.headless_win.request_frame();
        self.app.update(|cx| {
            self.window_handle
                .update(cx, |_, window, _| window.frame_snapshot().clone())
        })
    }

    fn render_png(&self, out_path: &PathBuf) -> Result<usize> {
        self.headless_win.request_frame();
        let (image, glyph_count) = self.app.update(|cx| {
            self.window_handle.update(cx, |_, window, _| {
                let glyphs = window.rendered_scene().monochrome_sprites.len();
                let img = window.render_to_image()?;
                Ok::<_, anyhow::Error>((img, glyphs))
            })
        })??;
        anyhow::ensure!(
            glyph_count > 0,
            "rendered 0 glyphs for {}",
            out_path.display()
        );
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        image
            .save(out_path)
            .with_context(|| format!("writing PNG {}", out_path.display()))?;
        Ok(glyph_count)
    }
}

fn setup_states() -> Vec<(&'static str, Box<dyn Fn(&mut DesktopAppState)>)> {
    vec![
        (
            "sidebar-page",
            Box::new(|s| {
                s.inspector_tab = Some(DocInspectorTab::Outline);
            }),
        ),
        (
            "split-view",
            Box::new(|s| {
                s.open_split_edgeless_for_active_doc();
            }),
        ),
        (
            "split-journals",
            Box::new(|s| {
                s.open_doc_in_split("doc-sync");
                s.navigate_active_pane(DesktopRoute::Journals);
            }),
        ),
        (
            "quick-search",
            Box::new(|s| {
                s.open_quick_search();
            }),
        ),
        (
            "peek-view",
            Box::new(|s| {
                s.open_peek_view("doc-sync");
            }),
        ),
        (
            "trash",
            Box::new(|s| {
                s.navigate_active_pane(DesktopRoute::Trash);
            }),
        ),
        (
            "settings",
            Box::new(|s| {
                s.navigate_active_pane(DesktopRoute::Trash);
                s.open_settings();
            }),
        ),
        (
            "readonly-sqlite",
            Box::new(|s| {
                s.store.sqlite_backing =
                    Some(affine_desktop::sqlite_loader::SqliteLazyBacking::new(
                        PathBuf::from("readonly-preview.affine"),
                        "ws-readonly-preview".to_string(),
                        0,
                    ));
                s.inspector_tab = Some(DocInspectorTab::Info);
            }),
        ),
    ]
}

fn run_audit() -> Result<()> {
    let mut violations = Vec::new();
    let mut frames = 0usize;
    let states = setup_states();

    for (vp_w, vp_h) in [(1440_u32, 900_u32), (1280, 720)] {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let initial = DesktopAppState::seed_showcase(theme, "2026-11-28");
            let session = start_session(vp_w, vp_h, 1.0, initial)?;
            for (name, setup) in &states {
                let mut next = DesktopAppState::seed_showcase(theme, "2026-11-28");
                setup(&mut next);
                session.update_state(|s| *s = next)?;
                let snap = session.frame()?;
                frames += 1;
                let ctx = format!("{vp_w}x{vp_h}/{theme:?}/{name}");
                violations.extend(
                    audit_frame_snapshot(&snap)
                        .into_iter()
                        .map(|v| format!("{ctx}: frame-audit {v:?}")),
                );
            }
        }
    }

    let report = json!({
        "frames_audited": frames,
        "violations": violations.len(),
        "details": violations,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !violations.is_empty() {
        bail!(
            "desktop-harness audit failed with {} violations",
            violations.len()
        );
    }
    Ok(())
}

fn run_gallery(out_dir: PathBuf) -> Result<()> {
    std::fs::create_dir_all(&out_dir)?;
    let states = setup_states();
    let initial = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
    let session = start_session(1440, 900, 1.0, initial)?;

    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let theme_tag = match theme {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        };
        for (name, setup) in &states {
            let mut next = DesktopAppState::seed_showcase(theme, "2026-11-28");
            setup(&mut next);
            session.update_state(|s| *s = next)?;
            let out_path = out_dir.join(format!("desktop-{name}-{theme_tag}.png"));
            let glyphs = session.render_png(&out_path)?;
            println!(
                "gallery: rendered {} (1440x900, {glyphs} glyphs)",
                out_path.display()
            );
        }
    }
    Ok(())
}

// The gallery feeds real awareness frames to the shell without a network connection.
pub(crate) struct PresencePeer;

impl affine_client::remote::DocumentPeer for PresencePeer {
    fn state(&self) -> affine_store::PeerSyncState {
        affine_store::PeerSyncState::Ready
    }

    fn pending_pushes(&self) -> usize {
        0
    }

    fn load(&mut self, _: affine_store::DocAddress, _: i64) -> Result<(), RemoteError> {
        Ok(())
    }

    fn diff(&mut self, _: affine_store::DocAddress, _: Vec<u8>, _: i64) -> Result<(), RemoteError> {
        Ok(())
    }

    fn push(&mut self, _: affine_client::remote::PushUpdate, _: i64) -> Result<(), RemoteError> {
        Ok(())
    }

    fn subscribe(&mut self, _: &[affine_store::DocAddress], _: i64) -> Result<(), RemoteError> {
        Ok(())
    }

    fn unsubscribe(&mut self, _: &[affine_store::DocAddress], _: i64) -> Result<(), RemoteError> {
        Ok(())
    }

    fn delete(&mut self, _: affine_store::DocAddress, _: i64) -> Result<(), RemoteError> {
        Ok(())
    }

    fn discard(&mut self, _: &affine_store::DocAddress) {}

    fn request_inventory(&mut self, _: i64) -> Result<(), RemoteError> {
        Ok(())
    }

    fn request_awareness(
        &mut self,
        _: affine_store::DocAddress,
        _: i64,
    ) -> Result<(), RemoteError> {
        Ok(())
    }

    fn publish_awareness(
        &mut self,
        _: affine_store::DocAddress,
        _: Vec<u8>,
        _: i64,
    ) -> Result<(), RemoteError> {
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<affine_store::PeerSyncEvent> {
        Vec::new()
    }

    fn on_input(
        &mut self,
        _: affine_client::remote::PeerInput<'_>,
        _: i64,
    ) -> Result<(), RemoteError> {
        Ok(())
    }

    fn next_transport_action(&mut self) -> Option<affine_client::remote::PeerTransportAction> {
        None
    }
}

fn run_cloud_gallery(out: PathBuf) -> Result<()> {
    use affine_client::space_sync::AwarenessBridge;
    use affine_desktop::cloud::DesktopSignInAction;
    use affine_store::{DocAddress, DocRoute, PeerSyncEvent, WorkspaceResource};
    use blocksuite_playground_doc::awareness::{AwarenessPayload, RoomAwareness};

    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let state = DesktopAppState::seed_showcase(theme, "2026-11-28");
        let session = start_session(1280, 800, 1.0, state)?;
        let host = cloud_fixture::PendingOnceCloudHost::new();
        let act = |action: DesktopSignInAction| -> Result<()> {
            session.app.update(|app| {
                session
                    .window_handle
                    .update(app, |shell, _, cx| shell.submit_cloud_sign_in(action, cx))
            })?;
            session.platform.run_until_parked();
            Ok(())
        };
        let save = |name| {
            session
                .render_png(&out.join(format!("after-{name}-{tag}.png")))
                .map(|_| ())
        };
        let click = |id: &str| -> Result<()> {
            let frame = session.frame()?;
            let bounds = &frame
                .elements
                .get(id)
                .with_context(|| format!("missing cloud control {id}"))?
                .bounds;
            session.headless_win.simulate_click(point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            ));
            session.platform.run_until_parked();
            Ok(())
        };

        session.app.update(|app| {
            session.window_handle.update(app, |shell, _, cx| {
                shell.attach_cloud(host.controller(), cx)
            })
        })?;
        session.platform.run_until_parked();
        session.update_state(|state| state.sidebar.workspace_menu_open = true)?;
        save("workspace-switcher")?;
        click("desktop.sidebar.enable_cloud")?;
        save("sign-in-email")?;
        act(DesktopSignInAction::Email("alice@example.com".to_owned()))?;
        save("sign-in-code")?;
        act(DesktopSignInAction::Code("123456".to_owned()))?;
        save("enable-cloud")?;
        click("desktop.shell.cloud_close")?;

        session.update_state(DesktopAppState::open_settings)?;
        click("desktop.settings.account")?;
        save("settings-account")?;
        click("desktop.settings.account.action")?;
        save("confirm-sign-out")?;
        click("desktop.shell.cloud_close")?;
        click("desktop.settings.close")?;

        session.update_state(|state| state.sidebar.workspace_menu_open = true)?;
        let cloud_id = ui::hash(&(&host.account, &"cloud-project".to_owned()));
        click(&format!("desktop.sidebar.cloud_workspace.{cloud_id}"))?;
        let doc = session
            .update_state(|state| {
                state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .map(str::to_owned)
            })?
            .context("cloud fixture opened no page")?;
        let address = DocAddress {
            scope: host.account.clone(),
            route: DocRoute::Workspace {
                id: "cloud-project".into(),
                resource: WorkspaceResource::Page(doc),
            },
        };
        let mut peer = PresencePeer;
        let mut bridge = AwarenessBridge::new(15);
        bridge.open(&mut peer, address.clone(), 0)?;
        for (id, name) in [(32, "Alice"), (33, "Bob"), (34, "Carol"), (35, "Dan")] {
            let mut room = RoomAwareness::new(id)?;
            let update = room.set_local_payload(&AwarenessPayload::new(name, "#176b98"), 1)?;
            bridge.on_event(
                &mut peer,
                &PeerSyncEvent::Awareness {
                    address: address.clone(),
                    update_v1: update,
                },
                1,
            )?;
        }
        session.app.update(|app| {
            session.window_handle.update(app, |shell, _, cx| {
                shell.update_cloud_presence(&bridge, cx);
                shell.cloud_remote_error(
                    host.account.clone(),
                    Some("cloud-project".into()),
                    RemoteError::SessionExpired,
                    cx,
                );
            })
        })?;
        session.platform.run_until_parked();
        save("reauth-collaborators")?;

        let frame = session.frame()?;
        for id in [
            "desktop.shell.session_expired",
            "desktop.shell.collaborators",
        ] {
            anyhow::ensure!(
                frame.elements.contains_key(id),
                "missing cloud evidence element {id}"
            );
        }
    }
    Ok(())
}

fn run_stress_sqlite(db_path: PathBuf) -> Result<()> {
    let bytes_before = std::fs::read(&db_path)
        .with_context(|| format!("reading sqlite file {}", db_path.display()))?;
    let hash_before = ContentHash::of_bytes(&bytes_before);

    let (store, stats) = DesktopDocStore::open_sqlite_file(&db_path)?;
    anyhow::ensure!(
        stats.pending_writebacks == 0,
        "expected 0 pending writebacks on read-only open, got {}",
        stats.pending_writebacks
    );

    let state = DesktopAppState::from_doc_store_in_memory(store, ThemeMode::Light, "2026-11-28");
    let session = start_session(1440, 900, 1.0, state)?;

    // 1. Render initial AppSidebar + first hydrated document.
    let snap_initial = session.frame()?;
    let initial_elements = snap_initial.elements.len();

    // 2. Open Split View (Left Page + Right Edgeless of the same real document).
    session.update_state(|s| {
        s.open_split_edgeless_for_active_doc();
    })?;
    let snap_split = session.frame()?;
    let split_elements = snap_split.elements.len();

    // 3. Exercise QuickSearch over all loaded documents + scrolling.
    let qs_total = session.update_state(|s| {
        s.open_quick_search();
        s.quick_search.scroll_y = 120.0;
        s.quick_search.items(&s.store).len()
    })?;
    let _ = session.frame()?;

    // 4. Exercise AllDocs list scrolling and Sidebar scrolling.
    session.update_state(|s| {
        s.quick_search.close();
        s.sidebar.scroll_y = 240.0;
        s.navigate_active_pane(DesktopRoute::AllDocs);
        s.split.active_mut().scroll_y = 320.0;
    })?;
    let _ = session.frame()?;

    // Verify 0 writeback on disk (byte-identical SHA-256).
    let bytes_after = std::fs::read(&db_path)?;
    let hash_after = ContentHash::of_bytes(&bytes_after);
    anyhow::ensure!(
        hash_before == hash_after,
        "SQLite file mutated during read-only stress test (expected 0 writeback)"
    );

    let report = json!({
        "sqlite_bytes": bytes_before.len(),
        "zero_writeback_verified": true,
        "total_docs": stats.total_docs,
        "visible_docs": stats.visible_docs,
        "trashed_docs": stats.trashed_docs,
        "journal_docs": stats.journal_docs,
        "favorite_docs": stats.favorite_docs,
        "folder_rows": stats.folder_rows,
        "blob_count": stats.blob_count,
        "quick_search_items": qs_total,
        "initial_frame_elements": initial_elements,
        "split_frame_elements": split_elements,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

/// Workspace sizes of the `scale` scenario.
const SCALE_DOC_COUNTS: [usize; 3] = [10, 100, 1_000];
/// Tallest sidebar viewport plus overscan above and below, over the shortest row extent.
const SCALE_MAX_MOUNTED_ROWS: usize = ((720 - 229 + 2 * 240) / 28) + 2;

fn scale_state(docs: usize) -> DesktopAppState {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28");
    let folder = state.create_folder("Scale", None);
    for i in 0..docs {
        let id = state.store.create_doc(
            format!("Scale Doc {i:04}"),
            DocMode::Page,
            None,
            1_764_400_000 + i as i64,
        );
        state.store.move_doc_to_folder(&id, Some(&folder));
        if i % 10 == 0 {
            state.store.toggle_favorite(&id);
        }
    }
    state
}

/// Write a SQLite workspace whose root lists `docs` pages that each have one stored update.
fn write_scale_sqlite(path: &std::path::Path, docs: usize) -> Result<Vec<String>> {
    use affine_store::{directory::CreateDocId, sqlite::SqliteDocStorage};
    use blocksuite_playground_doc::{client_id_from_seed, schema::BlockSpec};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let storage = SqliteDocStorage::new(path.to_string_lossy().into_owned());
        storage.connect().await?;
        let mut db = affine_store::workspace_db::WorkspaceDb::new(
            "ws-scale",
            affine_store::LOCAL_USER_ID,
            client_id_from_seed(7),
        );
        db.initialize_meta()?;
        let mut dir = affine_store::directory::WorkspaceDirectory::new(db);
        let mut ids = Vec::new();
        for i in 0..docs {
            let id = format!("scale-{i:04}");
            dir.create_doc(affine_store::directory::CreateDocRequest {
                id: CreateDocId::explicit(affine_store::directory::DocId::new(id.clone())?),
                title: format!("Scale Doc {i:04}"),
                mode: DocMode::Page,
                now_ms: 1_764_400_000,
            })?;
            let mut page = blocksuite_playground_doc::session::PageDocSession::new(
                &id,
                client_id_from_seed(100 + i as u64),
            )?;
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: format!("Scale Doc {i:04}"),
                },
                None,
                None,
                1,
            )?;
            storage
                .push_update(&id, &page.encode_update_v1()?, 1_764_400_001)
                .await?;
            ids.push(id);
        }
        storage.set_space_id("ws-scale").await?;
        storage
            .push_update(
                "ws-scale",
                &dir.db().root().encode_update_v1()?,
                1_764_400_000,
            )
            .await?;
        storage.checkpoint().await?;
        storage.close().await;
        Ok::<_, anyhow::Error>(ids)
    })
}

fn run_scale() -> Result<()> {
    let mut report = Vec::new();
    for docs in SCALE_DOC_COUNTS {
        let session = start_session(1280, 720, 1.0, scale_state(docs))?;
        let read = |s: &DesktopSession| {
            s.app.update(|cx| {
                s.window_handle.update(cx, |view, _, _| {
                    let rows = view.sidebar_rows();
                    (
                        view.state().store.derived_work(),
                        rows.builds(),
                        rows.mounted_rows(),
                        rows.row_count(),
                        rows.max_scroll(),
                    )
                })
            })
        };
        session.frame()?;
        let (cold, cold_rows, first_mounted, row_count, max_scroll) = read(&session)?;
        session.frame()?;
        let (warm, warm_rows, ..) = read(&session)?;
        anyhow::ensure!(
            warm == cold && warm_rows == cold_rows,
            "{docs} docs: warm frame rebuilt derived state ({cold:?} -> {warm:?})"
        );
        let mut max_mounted = first_mounted;
        for step in 0..8 {
            session.update_state(|s| s.sidebar.scroll_y = max_scroll * step as f32 / 7.0)?;
            session.frame()?;
            let (work, rows, mounted, ..) = read(&session)?;
            anyhow::ensure!(
                work == cold && rows == cold_rows,
                "{docs} docs: sidebar scroll rebuilt derived state"
            );
            max_mounted = max_mounted.max(mounted);
        }
        anyhow::ensure!(
            max_mounted <= SCALE_MAX_MOUNTED_ROWS,
            "{docs} docs: mounted {max_mounted} sidebar rows (limit {SCALE_MAX_MOUNTED_ROWS})"
        );
        session.update_state(|s| {
            s.open_quick_search();
            s.quick_search.set_query("Scale Doc 00");
        })?;
        session.frame()?;
        let (searched, ..) = read(&session)?;
        session.frame()?;
        let (search_warm, ..) = read(&session)?;
        anyhow::ensure!(
            search_warm == searched,
            "{docs} docs: warm Quick Search frame rebuilt its index or results"
        );
        let link_updates_before = search_warm.link_index_updates;
        session.update_state(|s| {
            s.quick_search.close();
            let target = s.create_folder("Moved", None);
            let first = s.store.visible_docs()[0].id.clone();
            s.store.move_doc_to_folder(&first, Some(&target));
        })?;
        let (moved, ..) = read(&session)?;
        anyhow::ensure!(
            moved.link_index_updates == link_updates_before,
            "{docs} docs: a folder move reindexed links"
        );

        let db = std::env::temp_dir().join(format!(
            "desktop-harness-scale-{}-{docs}.affine",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&db);
        let ids = write_scale_sqlite(&db, docs)?;
        let (mut store, _) = DesktopDocStore::open_sqlite_file(&db)?;
        for id in &ids {
            store
                .ensure_doc_hydrated(id)
                .map_err(|e| anyhow::anyhow!(e))?;
        }
        let opens = store
            .sqlite_backing
            .as_ref()
            .map_or(0, |b| b.read_connection_opens());
        drop(store);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", db.display()));
        }
        anyhow::ensure!(
            opens == 1,
            "{docs} docs: cold reads opened {opens} read connections"
        );
        report.push(json!({
            "docs": docs,
            "sidebar_rows": row_count,
            "max_mounted_rows": max_mounted,
            "mounted_row_limit": SCALE_MAX_MOUNTED_ROWS,
            "view_builds_first_frame": cold.view_builds,
            "warm_view_builds": warm.view_builds - cold.view_builds,
            "warm_row_index_builds": warm_rows - cold_rows,
            "search_index_builds": searched.search_index_builds,
            "warm_search_runs": search_warm.search_runs - searched.search_runs,
            "move_link_index_updates": moved.link_index_updates - link_updates_before,
            "cold_read_docs": ids.len(),
            "cold_read_connection_opens": opens,
        }));
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        bail!(
            "usage: desktop-harness <audit | gallery --out <dir> | stress-sqlite --db <path> | scale | cloud-gallery <dir>>"
        );
    };
    match cmd.as_str() {
        "audit" => run_audit(),
        "scale" => run_scale(),
        "gallery" => {
            let mut out_dir = PathBuf::from("evidence/desktop");
            while let Some(arg) = args.next() {
                if arg == "--out" {
                    out_dir = PathBuf::from(args.next().context("--out requires a directory")?);
                }
            }
            run_gallery(out_dir)
        }
        "cloud-gallery" => run_cloud_gallery(PathBuf::from(
            args.next()
                .context("cloud-gallery needs an output directory")?,
        )),
        "collab-gallery" => collab_gallery::run_collab_gallery(PathBuf::from(
            args.next()
                .context("collab-gallery needs an output directory")?,
        )),
        "settings-gallery" => settings_gallery::run_settings_gallery(PathBuf::from(
            args.next()
                .context("settings-gallery needs an output directory")?,
        )),
        "sidebar-notif-gallery" => sidebar_notif_gallery::run_sidebar_notif_gallery(PathBuf::from(
            args.next()
                .context("sidebar-notif-gallery needs an output directory")?,
        )),
        "stress-sqlite" => {
            let mut db_path: Option<PathBuf> = None;
            while let Some(arg) = args.next() {
                if arg == "--db" {
                    db_path = Some(PathBuf::from(args.next().context("--db requires a path")?));
                }
            }
            run_stress_sqlite(db_path.context("--db <path> is required")?)
        }
        other => bail!("unknown subcommand `{other}`"),
    }
}
