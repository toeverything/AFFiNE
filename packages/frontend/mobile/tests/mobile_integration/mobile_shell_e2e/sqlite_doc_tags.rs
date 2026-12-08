//! `View Info` tags of a connected SQLite workspace: the tag options of the workspace root, and
//! tag writes that stay inside them across a cold reopen.

use affine_client::{HostKind, SqliteWorkspaceStore, WorkspaceSession};
use affine_mobile::{
    MobileA11yAction, MobileLocale, MobileSheet, MobileShellView, MobileWorkspaceBridge,
    register_mobile_fonts, seed_showcase_state,
};
use affine_store::workspace_db::{NavigationEdit, WorkspaceTag};
use ui::{
    Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
    prelude::*, px, size,
};
use ui_tokens::ThemeMode;

/// The primary showcase workspace, so the shell scope and the session space agree.
const WS_ID: &str = "ws-mobile-rust";

async fn load(store: &SqliteWorkspaceStore, client_id: u64, now_ms: i64) -> WorkspaceSession {
    store
        .load_workspace_session(
            affine_store::LOCAL_USER_ID,
            client_id,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            now_ms,
        )
        .await
        .expect("load session")
}

/// `(tag IDs of every page, tag IDs the root defines)` of a session.
fn page_tags_and_defined(session: &WorkspaceSession) -> (Vec<(String, Vec<String>)>, Vec<String>) {
    let dir = session.directory().lock_directory();
    let root = dir.db().root();
    let pages = root
        .list_pages()
        .expect("list pages")
        .into_iter()
        .map(|page| (page.id, page.tags))
        .collect();
    let defined = root.defined_tag_ids().expect("defined tags");
    (pages, defined.into_iter().collect())
}

#[tokio::test]
async fn view_info_lists_root_tags_and_writes_only_defined_tag_ids_across_reopen() {
    let base_dir = std::env::temp_dir().join(format!(
        "affine-mobile-view-info-tags-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base_dir);
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("open sqlite store");
    let mut bridge = MobileWorkspaceBridge::new(load(&store, 9811, 1_000).await);
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    bridge.sync_into_state(&mut state, 1_010);
    let doc_id = bridge
        .create_and_open_document_in_folder(&mut state, "Proof", None, None, 1_020)
        .expect("create doc")
        .id
        .as_str()
        .to_string();
    let session = bridge.session_mut();
    session
        .edit_workspace_navigation(
            &NavigationEdit::CreateTag(WorkspaceTag {
                id: "tag-proof".into(),
                name: "Manuscript".into(),
                color: "var(--affine-tag-blue)".into(),
            }),
            1_030,
        )
        .expect("define tag");
    session
        .set_document_tags(&doc_id, &["tag-proof".to_string()], 1_040)
        .expect("tag doc");
    bridge
        .flush_session_mutations(&state, &store, 1_050)
        .await
        .expect("flush");
    store.checkpoint().await.expect("checkpoint");
    store.close().await;

    // Cold reopen behind a fresh showcase state, whose own tags are `Rust` and `Sync`.
    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("reopen sqlite store");
    let bridge = MobileWorkspaceBridge::new(load(&store, 9812, 2_000).await);
    let state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle: std::rc::Rc<std::cell::RefCell<Option<WindowHandle<MobileShellView>>>> =
        Default::default();
    let handle_out = handle.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let win = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| MobileShellView::with_workspace_bridge(state, bridge, cx)),
            )
            .expect("open mobile window");
        *handle_out.borrow_mut() = Some(win);
    });
    let window = handle.borrow_mut().take().expect("window");
    let headless = platform
        .windows()
        .into_iter()
        .next()
        .expect("headless window");
    let open_doc_id = doc_id.clone();
    app.update(|cx| {
        window.update(cx, |v, _, cx| {
            v.state.open_document(&open_doc_id, 0.0);
            v.state.open_sheet(MobileSheet::DocInfo, 0.0);
            v.state.settle_animations(500.0);
            cx.notify();
        })
    })
    .expect("open View Info");
    platform.run_until_parked();
    headless.request_frame();

    let tag_rows = |app: &ui::ApplicationHandle| {
        app.update(|cx| {
            window.update(cx, |v, _, _| {
                v.published_a11y_tree()
                    .nodes
                    .values()
                    .filter(|n| n.id.starts_with("mobile.sheet.doc_info.tag."))
                    .map(|n| (n.id.clone(), n.name.clone(), n.state.checked))
                    .collect::<Vec<_>>()
            })
        })
        .expect("read tree")
    };
    assert_eq!(
        tag_rows(&app),
        vec![(
            "mobile.sheet.doc_info.tag.tag-proof".to_string(),
            "Manuscript".to_string(),
            Some(true)
        )],
        "View Info lists the root tags only"
    );

    for expected in [Vec::<String>::new(), vec!["tag-proof".to_string()]] {
        let tags = app
            .update(|cx| {
                window.update(cx, |v, _, cx| {
                    assert!(v.perform_a11y_action(
                        "mobile.sheet.doc_info.tag.tag-proof",
                        MobileA11yAction::Activate,
                        cx,
                    ));
                    v.state.doc_by_id(&doc_id).expect("doc").tags.clone()
                })
            })
            .expect("toggle tag");
        assert_eq!(tags, expected);
    }
    // A showcase tag ID is no row of this workspace and writes nothing.
    let rust = app
        .update(|cx| {
            window.update(cx, |v, _, cx| {
                v.perform_a11y_action(
                    "mobile.sheet.doc_info.tag.rust",
                    MobileA11yAction::Activate,
                    cx,
                )
            })
        })
        .expect("toggle showcase tag");
    assert!(!rust);

    let (mut bridge, state) = app
        .update(|cx| {
            window.update(cx, |v, _, _| {
                let bridge = v
                    .take_workspace_bridge(3_000)
                    .expect("mounted bridge")
                    .expect("detach bridge");
                let state = std::mem::replace(
                    &mut v.state,
                    seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28"),
                );
                (bridge, state)
            })
        })
        .expect("detach");
    bridge
        .flush_session_mutations(&state, &store, 3_010)
        .await
        .expect("flush");
    store.checkpoint().await.expect("checkpoint");
    store.close().await;

    let store = SqliteWorkspaceStore::open(&base_dir, "workspace", "local", WS_ID)
        .await
        .expect("third open");
    let (pages, defined) = page_tags_and_defined(&load(&store, 9813, 4_000).await);
    assert_eq!(defined, vec!["tag-proof".to_string()]);
    assert!(
        pages
            .iter()
            .all(|(_, tags)| tags.iter().all(|t| defined.contains(t))),
        "every page tag is a root tag: {pages:?}"
    );
    assert!(pages.contains(&(doc_id, vec!["tag-proof".to_string()])));
    store.close().await;
    let _ = std::fs::remove_dir_all(&base_dir);
}
