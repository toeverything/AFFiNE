//! End-to-end deterministic tests for the mobile workspace shell:
//! - Workspace drawer open/filter/new-doc/switch + iOS 27 structure
//! - `MobileWorkspaceBridge` live `WorkspaceSession` integration (`open_document`, `@` query,
//!   image/attachment ingestion + single-step Undo)
//! - Production `PlatformAccessibility` tree (drawer, topbar, document title, block-level nodes,
//!   focus and action dispatch without `harness` branches)

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use affine_client::{
    AccessibilityRole, DocQueryCancelToken, DocQueryRequest, HostKind, PickedMediaInput,
    WorkspaceSession, WorkspaceSyncStatus,
};
use affine_mobile::{
    InMemoryPlatformAccessibility, MobileA11yAction, MobileDocBlock, MobileLocale, MobileRoute,
    MobileSheet, MobileShellView, MobileWorkspaceBridge, register_mobile_fonts,
    seed_showcase_state, validate_accessibility_tree,
};
use ui::{
    Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
    prelude::*, px, size,
};
use ui_tokens::ThemeMode;

use crate::minimal_png_bytes;

#[test]
fn workspace_drawer_doc_switch_media_undo_and_production_a11y_tree() {
    let sink = InMemoryPlatformAccessibility::new();
    let sink_for_view = sink.clone();

    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
    let ws_session = WorkspaceSession::new(
        "ws-mobile-rust",
        affine_store::LOCAL_USER_ID,
        42,
        HostKind::Native,
        "affine-cloud",
        "https://app.affine.pro",
        1_000,
    )
    .unwrap();
    let mut bridge = MobileWorkspaceBridge::new(ws_session);

    // Create real session documents for drawer switch, `@` directory search, and trashed readonly.
    let (arch_doc, _) = bridge
        .create_and_open_document(
            &mut state,
            "Breadcrumb Architecture",
            Some("mobile-arch-1"),
            1_900,
        )
        .unwrap();
    let arch_doc_id = arch_doc.id.as_str().to_string();
    let (sync_doc, _) = bridge
        .create_and_open_document(&mut state, "Sync Design", Some("mobile-sync-1"), 1_920)
        .unwrap();
    let sync_doc_id = sync_doc.id.as_str().to_string();
    let (trash_doc, _) = bridge
        .create_and_open_document(&mut state, "Trashed Note", Some("mobile-trash-1"), 1_940)
        .unwrap();
    let trash_doc_id = trash_doc.id.as_str().to_string();
    bridge
        .session_mut()
        .trash_document(&trash_doc_id, 1_960)
        .unwrap();
    bridge.sync_into_state(&mut state, 1_700_000_000_000);

    // Create a new document through the live bridge, ingest image + attachment, then undo attachment.
    let (created, _) = bridge
        .create_and_open_document(
            &mut state,
            "Live Workspace Doc",
            Some("mobile-live-1"),
            2_000,
        )
        .unwrap();
    let doc_id = created.id.as_str().to_string();
    assert_eq!(state.route, MobileRoute::Page(doc_id.clone()));

    let q = bridge
        .query_linked_docs(&DocQueryRequest {
            query: "Live Workspace".into(),
            limit: 5,
            cursor: None,
            cancel: DocQueryCancelToken::default(),
        })
        .unwrap();
    assert_eq!(q.items.len(), 1);
    assert_eq!(q.items[0].doc.id.as_str(), doc_id);

    let img_in = PickedMediaInput {
        filename: "shot.png".into(),
        mime_type: "image/png".into(),
        bytes: minimal_png_bytes(1024, 768),
        dimensions: None,
        caption: "Design mockup".into(),
    };
    let img_res = bridge
        .ingest_picked_media(&mut state, &doc_id, "note-1", None, &img_in, 2_500)
        .unwrap();

    let att_in = PickedMediaInput {
        filename: "notes.txt".into(),
        mime_type: "text/plain".into(),
        bytes: b"hello attachment".to_vec(),
        dimensions: None,
        caption: String::new(),
    };
    let att_res = bridge
        .ingest_picked_media(&mut state, &doc_id, "note-1", None, &att_in, 2_800)
        .unwrap();

    let blocks_before_undo = state.doc_by_id(&doc_id).unwrap().blocks.clone();
    assert!(
        blocks_before_undo
            .iter()
            .any(|b| matches!(b, MobileDocBlock::Image { id, .. } if id == &img_res.block_id))
    );
    assert!(
        blocks_before_undo
            .iter()
            .any(|b| matches!(b, MobileDocBlock::Attachment { id, .. } if id == &att_res.block_id))
    );

    // Single-step Undo removes the attachment while keeping the image block.
    assert!(bridge.undo_doc(&mut state, &doc_id, 3_000).unwrap());
    let blocks_after_undo = state.doc_by_id(&doc_id).unwrap().blocks.clone();
    assert!(!blocks_after_undo.iter().any(|b| b.id() == att_res.block_id));
    assert!(blocks_after_undo.iter().any(|b| b.id() == img_res.block_id));

    // Mount MobileShellView and verify production PlatformAccessibility tree + drawer interactions.
    state.set_sync_status(WorkspaceSyncStatus::Synced);
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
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
                move |_, cx| {
                    cx.new(|cx| {
                        MobileShellView::with_a11y_sink(
                            state,
                            Arc::new(Mutex::new(sink_for_view)),
                            cx,
                        )
                    })
                },
            )
            .expect("open headless mobile window");
        *handle_out.borrow_mut() = Some(win);
    });
    let window_handle = handle_cell.borrow_mut().take().unwrap();
    let headless_win = platform.windows().into_iter().next().unwrap();
    headless_win.request_frame();

    let page_tree = sink.latest_tree().expect("frame-1 a11y tree");
    assert!(validate_accessibility_tree(&page_tree).is_empty());
    assert_eq!(
        page_tree.nodes["mobile.page.title"].role,
        AccessibilityRole::Heading
    );
    assert!(
        !page_tree.nodes.contains_key("mobile.page.sync_status"),
        "the page header carries no sync status of its own"
    );
    assert_eq!(
        page_tree.nodes[&format!("mobile.page.block.{}", img_res.block_id)].role,
        AccessibilityRole::Image
    );

    // Open WorkspaceDrawer via a11y action, verify Dialog children, and switch to `doc-sync`.
    app.update(|cx| {
        window_handle.update(cx, |v, _, cx| {
            assert!(v.perform_a11y_action(
                "mobile.page.drawer_btn",
                MobileA11yAction::Activate,
                cx
            ));
        })
    })
    .unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();
    headless_win.request_frame();

    let drawer_tree = sink.latest_tree().expect("drawer a11y tree");
    assert!(validate_accessibility_tree(&drawer_tree).is_empty());
    let dialog = drawer_tree.nodes.get("app.sheet.dialog").expect("dialog");
    assert_eq!(dialog.role, AccessibilityRole::Dialog);
    assert_eq!(dialog.name, "Workspace");
    assert!(drawer_tree.nodes.contains_key("mobile.drawer.close_btn"));
    assert!(drawer_tree.nodes.contains_key("mobile.drawer.new_doc_btn"));

    // Focus and activate `mobile.drawer.doc.<sync_doc_id>` via a11y actions.
    let sync_drawer_node = format!("mobile.drawer.doc.{sync_doc_id}");
    app.update(|cx| {
        window_handle.update(cx, |v, _, cx| {
            assert!(v.perform_a11y_action(&sync_drawer_node, MobileA11yAction::Focus, cx));
            assert!(v.perform_a11y_action(&sync_drawer_node, MobileA11yAction::Activate, cx));
        })
    })
    .unwrap();
    platform.advance_clock(Duration::from_millis(400));
    platform.run_until_parked();
    headless_win.request_frame();

    let (route, sheet) = app
        .update(|cx| {
            window_handle.update(cx, |v, _, _| (v.state.route.clone(), v.state.active_sheet))
        })
        .unwrap();
    assert_eq!(route, MobileRoute::Page(sync_doc_id.clone()));
    assert_eq!(sheet, MobileSheet::None);

    // Verify live embedded PlaygroundView is mounted on Page route with WorkspaceDocDirectory,
    // real media ingestion + single-step Undo, and readonly mode for trashed documents.
    app.update(|cx| {
        window_handle.update(cx, |v, _, cx| {
            let editor = v.page_editor().expect("embedded PlaygroundView").clone();
            assert!(!editor.read(cx).page_readonly());
            let q = editor
                .read(cx)
                .query_linked_docs(&playground::directory::DocQueryRequest::new(
                    "Breadcrumb",
                    10,
                ))
                .expect("query injected WorkspaceDocDirectory");
            assert!(
                q.items.iter().any(|m| m.doc.id.as_str() == arch_doc_id),
                "injected WorkspaceDocDirectory must search active workspace docs"
            );
            let created = editor
                .update(cx, |pv, _| {
                    pv.create_linked_doc(
                        "Linked From Mention",
                        playground::directory::EditorDocMode::Page,
                        Some("intent-mobile-1"),
                    )
                })
                .expect("create linked doc through PlaygroundView");
            assert_eq!(created.title, "Linked From Mention");

            let ingested = v
                .ingest_media_into_active_page(
                    &PickedMediaInput {
                        filename: "live-shot.png".into(),
                        mime_type: "image/png".into(),
                        bytes:
                            b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x01\x40\x00\x00\x00\xc8"
                                .to_vec(),
                        caption: "Live editor image".into(),
                        dimensions: Some((320, 200)),
                    },
                    "b-live-img-1",
                    1_764_001_500_000,
                    cx,
                )
                .expect("ingest image into live PlaygroundView");
            assert_eq!(ingested.block_id, "b-live-img-1");
            assert!(
                editor
                    .read(cx)
                    .page_snapshot()
                    .and_then(|s| s.block("b-live-img-1"))
                    .is_some()
            );

            // Single-step Undo inside PlaygroundView's PageDocSession removes the image block.
            editor.update(cx, |pv, cx| {
                pv.edit_document(cx, |ds| {
                    let page = ds.workspace.page_mut(&sync_doc_id).unwrap();
                    assert!(page.undo().unwrap().is_some());
                });
            });
            assert!(
                editor
                    .read(cx)
                    .page_snapshot()
                    .and_then(|s| s.block("b-live-img-1"))
                    .is_none()
            );

            // Trashed document puts embedded PlaygroundView into page_readonly = true.
            v.state.open_doc(
                &trash_doc_id,
                affine_client::Origin::Direct(affine_client::DirectKind::AllDocs),
            );
            cx.notify();
        })
    })
    .unwrap();
    platform.run_until_parked();
    headless_win.request_frame();
    let (has_linked_doc, trash_readonly) = app
        .update(|cx| {
            window_handle.update(cx, |v, _, cx| {
                let has_linked = v
                    .state
                    .active_workspace()
                    .docs()
                    .iter()
                    .any(|d| d.title == "Linked From Mention");
                let ro = v
                    .page_editor()
                    .map(|e| e.read(cx).page_readonly())
                    .unwrap_or(false);
                (has_linked, ro)
            })
        })
        .unwrap();
    assert!(
        has_linked_doc,
        "created linked doc must sync into MobileAppState"
    );
    assert!(
        trash_readonly,
        "trashed doc must set PlaygroundView page_readonly = true"
    );
}

#[test]
fn mobile_shell_locale_back_doc_actions_journals_settings_search_and_backlinks() {
    use affine_client::{DirectKind, Origin, WorkspaceSyncStatus};
    use affine_mobile::{
        BackOutcome, MobileBackCoordinator, MobileTab, SettingsGroupId, build_accessibility_tree,
        perform_a11y_action,
    };

    // `fa` / `ur` map to RtlFallback (RTL direction + English strings, never Arabic).
    let fa = MobileLocale::parse("fa-IR");
    assert_eq!(fa, MobileLocale::RtlFallback);
    assert!(fa.direction().is_rtl());
    assert_eq!(fa.strings().tab_home, "Home");
    assert_eq!(MobileLocale::parse("ur"), MobileLocale::RtlFallback);

    // Root tab switches reset history so Back at any root tab yields YieldToHostExit.
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
    state.switch_tab(MobileTab::Explorer, 10.0);
    state.switch_tab(MobileTab::Journals, 20.0);
    state.switch_tab(MobileTab::Search, 30.0);
    assert_eq!(state.active_workspace().history.len(), 1);
    assert_eq!(
        MobileBackCoordinator::handle_back(&mut state, 40.0),
        BackOutcome::YieldToHostExit
    );

    // DocActions Favorite + Move to Trash, and trashed doc hides `mobile.page.more_btn`.
    state.open_doc("doc-sync", Origin::Direct(DirectKind::Home));
    assert!(perform_a11y_action(
        &mut state,
        "mobile.page.more_btn",
        MobileA11yAction::Activate,
        50.0
    ));
    assert_eq!(state.active_sheet, MobileSheet::DocActions);
    let was_fav = state.doc_by_id("doc-sync").unwrap().is_favorite;
    assert!(perform_a11y_action(
        &mut state,
        "mobile.sheet.doc_action.favorite",
        MobileA11yAction::Activate,
        60.0
    ));
    assert_eq!(state.doc_by_id("doc-sync").unwrap().is_favorite, !was_fav);

    assert!(perform_a11y_action(
        &mut state,
        "mobile.page.more_btn",
        MobileA11yAction::Activate,
        70.0
    ));
    assert!(perform_a11y_action(
        &mut state,
        "mobile.sheet.doc_action.trash",
        MobileA11yAction::Activate,
        80.0
    ));
    assert!(state.doc_by_id("doc-sync").unwrap().trashed);
    let trashed_tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(!trashed_tree.nodes.contains_key("mobile.page.more_btn"));

    // Journals week navigation + Today jump.
    state.switch_tab(MobileTab::Journals, 90.0);
    assert!(perform_a11y_action(
        &mut state,
        "mobile.journals.prev_week_btn",
        MobileA11yAction::Activate,
        100.0
    ));
    assert_eq!(state.selected_journal_date, "2026-11-18");
    assert!(perform_a11y_action(
        &mut state,
        "mobile.journals.today_btn",
        MobileA11yAction::Activate,
        110.0
    ));
    assert_eq!(state.selected_journal_date, "2026-11-25");

    // Settings Editor font scale; Sync & Offline only reports the workspace sync status.
    state.open_settings();
    assert!(state.activate_setting(SettingsGroupId::Editor, 115.0));
    assert!((state.font_scale - 1.15).abs() < 0.01);
    assert!(!state.activate_setting(SettingsGroupId::SyncOffline, 115.0));
    assert_eq!(
        state.active_workspace().sync_status,
        WorkspaceSyncStatus::Offline
    );
    let settings_tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(
        settings_tree
            .nodes
            .contains_key("mobile.settings.row.account")
    );
    assert_eq!(
        settings_tree.nodes["mobile.settings.group.5"]
            .value
            .as_deref(),
        Some("Offline")
    );
    assert!(
        settings_tree
            .nodes
            .contains_key("mobile.settings.row.editor")
    );

    // Search route publishes input, clear_btn, and hits in A11y tree.
    state.switch_tab(MobileTab::Search, 120.0);
    let search_tree = build_accessibility_tree(&mut state, 390.0, 844.0);
    assert!(search_tree.nodes.contains_key("mobile.search.input"));
    assert!(search_tree.nodes.contains_key("mobile.search.clear_btn"));

    // Backlink navigation sets Origin::Backlink.source_doc_id to the page navigated FROM.
    state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    state.open_sheet(MobileSheet::Backlinks, 130.0);
    assert!(perform_a11y_action(
        &mut state,
        "mobile.sheet.backlink.0",
        MobileA11yAction::Activate,
        140.0
    ));
    let origin = state
        .active_workspace()
        .history
        .current()
        .unwrap()
        .origin
        .clone();
    assert!(
        matches!(origin, Origin::Backlink { ref source_doc_id, .. } if source_doc_id == "doc-arch"),
        "expected source_doc_id == doc-arch, got {origin:?}"
    );
}

#[test]
fn embedded_playground_screen_click_hits_body_block_and_types_accurately() {
    use ui::{
        Application, Bounds, EntityInputHandler, HeadlessPlatform, WindowBounds, WindowHandle,
        WindowOptions, point, prelude::*, px, size,
    };

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let handle_cell: std::rc::Rc<std::cell::RefCell<Option<WindowHandle<MobileShellView>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let handle_out = handle_cell.clone();

    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-28");
        state.open_doc(
            "doc-arch",
            affine_client::Origin::Direct(affine_client::DirectKind::Home),
        );
        let win = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
            )
            .expect("open mobile window");
        *handle_out.borrow_mut() = Some(win);
    });

    let window_handle = handle_cell.borrow_mut().take().unwrap();
    let headless_win = platform.windows().into_iter().next().unwrap();
    headless_win.request_frame();
    platform.run_until_parked();
    headless_win.request_frame();

    // Locate the body paragraph block in window coordinates using PlaygroundView::canvas_rect.
    let (body_block_id, click_pt, canvas_origin_y) = app
        .update(|cx| {
            window_handle.update(cx, |v, window, cx| {
                let editor = v.page_editor().expect("embedded PlaygroundView").clone();
                let pv = editor.read(cx);
                let (origin, canvas_size) = pv.canvas_rect(window);
                let geom = playground::block_flow::page_geometry(f32::from(canvas_size.width));
                let layout = pv.flow_layout().expect("embedded page flow layout");
                let body = layout
                    .blocks
                    .iter()
                    .find(|b| {
                        b.editable()
                            && !matches!(b.body.kind, playground::block_flow::FlowKind::Title)
                    })
                    .expect("editable body paragraph block");
                let rect = body.rect();
                let pt = point(
                    px(f32::from(origin.x) + geom.column_x + rect.x + 16.0),
                    px(f32::from(origin.y) + rect.y + rect.h * 0.5),
                );
                (body.block_id.clone(), pt, f32::from(origin.y))
            })
        })
        .unwrap();

    assert!(
        canvas_origin_y > 120.0,
        "embedded PlaygroundView must be offset below Header+Breadcrumb+Backlinks, got y={canvas_origin_y}"
    );

    // Click at the computed window screen coordinate on the body paragraph block.
    headless_win.simulate_click(click_pt);
    platform.run_until_parked();

    // Verify selection landed on the exact body paragraph block and type text into it.
    let (selected_block, title_text, body_text) = app
        .update(|cx| {
            window_handle.update(cx, |v, window, cx| {
                let editor = v.page_editor().expect("embedded PlaygroundView").clone();
                let selected = editor
                    .read(cx)
                    .document_selection()
                    .map(|sel| sel.focus.block_id.clone());
                editor.update(cx, |pv, cx| {
                    pv.replace_text_in_range(None, " [hit-ok]", window, cx);
                });
                let snap = editor.read(cx).page_snapshot().expect("snapshot");
                let title = snap
                    .root
                    .as_ref()
                    .and_then(|r| match &r.content {
                        blocksuite_playground_doc::read::BlockContent::Page { title } => {
                            Some(title.plain.clone())
                        }
                        _ => None,
                    })
                    .unwrap_or_default();
                let body = snap
                    .block(&body_block_id)
                    .and_then(|b| match &b.content {
                        blocksuite_playground_doc::read::BlockContent::Paragraph {
                            text, ..
                        } => Some(text.plain.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                (selected, title, body)
            })
        })
        .unwrap();

    assert_eq!(
        selected_block.as_deref(),
        Some(body_block_id.as_str()),
        "screen-space click must land on target body block `{body_block_id}`, not title or miss"
    );
    assert!(
        body_text.contains("[hit-ok]"),
        "typed text must land in target body block, got: {body_text:?}"
    );
    assert!(
        !title_text.contains("[hit-ok]"),
        "typed text must NOT shift upward into page title, got: {title_text:?}"
    );

    // Next frame reflects the edited body paragraph back into MobileAppState.
    headless_win.request_frame();
    platform.run_until_parked();
    let synced_preview = app
        .update(|cx| {
            window_handle.update(cx, |v, _, _| {
                v.state
                    .doc_by_id("doc-arch")
                    .map(|d| d.body_preview.clone())
                    .unwrap_or_default()
            })
        })
        .unwrap();
    assert!(
        synced_preview.contains("[hit-ok]"),
        "MobileAppState must reflect live PlaygroundView edit, got: {synced_preview:?}"
    );
}
