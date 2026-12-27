//! Quick-actions submenu order, read-only inline row order, and narrow-width prefix truncation tests.

use std::sync::{Arc, Mutex};

use affine_client::{AccountAccess, remote::RemoteWorkspace};
use affine_store::AccountScope;
use ui_tokens::ThemeMode;

use super::{ExplorerRouteScope, tests::ExplorerShell};
use crate::{
    DesktopAppState, DesktopRoute, WorkspaceKind, cloud::CloudBinding, doc_store::PendingUpdates,
    workbench::StoredWorkspaces,
};

fn enable_all_quick_actions(shell: &ExplorerShell) {
    shell.update(|view, _, cx| {
        let workspace = view.state.store.active_workspace().id.clone();
        view.explorer_prefs.update(cx, |store, _| {
            let prefs = &mut store
                .workspace_prefs(&workspace)
                .route_state(ExplorerRouteScope::AllDocs)
                .list;
            prefs.quick_favorite = true;
            prefs.quick_trash = true;
            prefs.quick_split = true;
            prefs.quick_tab = true;
            prefs.quick_select = true;
        });
        cx.notify();
    });
    shell.window.request_frame();
}

#[test]
fn display_quick_actions_order_matches_js_map_for_writable_and_read_only_workspaces() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    state.navigate_active_pane(DesktopRoute::AllDocs);
    let shell = ExplorerShell::open(1280, 800, state);

    // 1. Writable workspace (`can_split = true`): 5 items in JS QUICK_ACTION_MAP order.
    shell.click("desktop.explorer.display");
    shell.click("desktop.explorer.display.quick_actions");
    let writable_keys = ["favorite", "trash", "split", "tab", "select"];
    let ys: Vec<f32> = writable_keys
        .iter()
        .map(|k| shell.bounds(&format!("desktop.explorer.display.qa.{k}")).y)
        .collect();
    for pair in ys.windows(2) {
        assert!(
            pair[0] < pair[1],
            "writable quick-actions submenu order must be favorite -> trash -> split -> tab -> select, got ys={ys:?}"
        );
    }

    // Enable the remaining 4 quick actions (`favorite` is on by default) and verify
    // rendered row buttons follow the exact same order.
    for key in ["trash", "split", "tab", "select"] {
        shell.click(&format!("desktop.explorer.display.qa.{key}"));
    }
    shell.key("escape");
    let row_ids = [
        "desktop.explorer.favorite.doc-sync",
        "desktop.explorer.quick_trash.doc-sync",
        "desktop.explorer.quick_split.doc-sync",
        "desktop.explorer.quick_tab.doc-sync",
        "desktop.explorer.quick_select.doc-sync",
    ];
    let xs: Vec<f32> = row_ids.iter().map(|id| shell.bounds(id).x).collect();
    for pair in xs.windows(2) {
        assert!(
            pair[0] < pair[1],
            "rendered row quick-action buttons must follow favorite -> trash -> split -> tab -> select, got xs={xs:?}"
        );
    }

    // 2. Read-only workspace (`!writable`, `can_split = true`): hides trash & select, keeps
    // favorite -> split -> tab in both the submenu and rendered inline row buttons.
    const TIME: i64 = 1_796_385_600_000;
    let (mut ro_state, mut sessions) = DesktopAppState::open_local(
        &StoredWorkspaces::new(),
        ThemeMode::Light,
        "2026-12-03",
        TIME,
    )
    .expect("open workspace");
    ro_state.navigate_active_pane(DesktopRoute::AllDocs);
    let doc_id = ro_state
        .store
        .visible_docs()
        .first()
        .expect("seeded local workspace must have at least one doc")
        .id
        .clone();
    let ws_id = ro_state.store.active_workspace().id.clone();
    let index = sessions
        .iter()
        .position(|(id, _)| id == &ws_id)
        .expect("active session");
    let (_, session) = sessions.swap_remove(index);
    ro_state.store.workspaces[ro_state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
    let scope = AccountScope {
        origin: "https://example.com".parse().expect("origin"),
        user_id: "reader".into(),
    };
    let ro_shell = ExplorerShell::open(1280, 800, ro_state);
    ro_shell.update(|view, _, cx| {
        view.cloud.active_scope = Some(scope.clone());
        view.cloud
            .access
            .insert(scope.clone(), AccountAccess::Active);
        view.cloud
            .accounts
            .entry(scope.clone())
            .or_default()
            .workspaces
            .push(RemoteWorkspace {
                id: "remote-ws".into(),
                name: "Team Cloud".into(),
                read_only: true,
            });
        view.cloud.binding = Some(CloudBinding {
            scope,
            remote_id: "remote-ws".into(),
            shell_id: ws_id,
            session: Arc::new(Mutex::new(session)),
            editor_updates: PendingUpdates::default(),
            doc_id: None,
            collaborators: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            web_root_revision: None,
            #[cfg(target_arch = "wasm32")]
            web_doc_revisions: Default::default(),
        });
        assert!(view.is_cloud_workspace_readonly());
        cx.notify();
    });
    ro_shell.window.request_frame();
    ro_shell.click("desktop.explorer.display");
    ro_shell.click("desktop.explorer.display.quick_actions");
    assert!(!ro_shell.contains("desktop.explorer.display.qa.trash"));
    assert!(!ro_shell.contains("desktop.explorer.display.qa.select"));
    let ro_ys: Vec<f32> = ["favorite", "split", "tab"]
        .iter()
        .map(|k| {
            ro_shell
                .bounds(&format!("desktop.explorer.display.qa.{k}"))
                .y
        })
        .collect();
    for pair in ro_ys.windows(2) {
        assert!(
            pair[0] < pair[1],
            "read-only quick-actions submenu order must be favorite -> split -> tab, got ys={ro_ys:?}"
        );
    }
    ro_shell.key("escape");

    // Even with all 5 quick-action preferences enabled, read-only inline row rendering keeps
    // strictly `favorite -> split -> tab` and omits `trash` and `select`.
    enable_all_quick_actions(&ro_shell);
    let ro_row_ids = [
        format!("desktop.explorer.favorite.{doc_id}"),
        format!("desktop.explorer.quick_split.{doc_id}"),
        format!("desktop.explorer.quick_tab.{doc_id}"),
    ];
    let ro_xs: Vec<f32> = ro_row_ids.iter().map(|id| ro_shell.bounds(id).x).collect();
    for pair in ro_xs.windows(2) {
        assert!(
            pair[0] < pair[1],
            "read-only rendered row buttons must follow favorite -> split -> tab, got xs={ro_xs:?}"
        );
    }
    assert!(
        !ro_shell.contains(&format!("desktop.explorer.quick_trash.{doc_id}")),
        "read-only row must omit quick_trash even when pref is enabled"
    );
    assert!(
        !ro_shell.contains(&format!("desktop.explorer.quick_select.{doc_id}")),
        "read-only row must omit quick_select even when pref is enabled"
    );
}

#[test]
fn narrow_row_width_truncates_quick_actions_prefix_to_favorite_and_trash() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    state.navigate_active_pane(DesktopRoute::AllDocs);
    state.sidebar.open = false;

    // In narrow non-compact list layout (`row_gap = 8`, `action_slot = 36`, `brief_width = 86`),
    // a 260px window yields `remaining` in `[74, 90]` (< 118px inline-properties budget), so
    // `quick_limit == 2` and a writable row with all 5 quick actions enabled keeps the prefix
    // `favorite -> trash` and truncates the rest.
    let shell = ExplorerShell::open(260, 800, state);
    enable_all_quick_actions(&shell);

    let fav = shell.bounds("desktop.explorer.favorite.doc-sync");
    let trash = shell.bounds("desktop.explorer.quick_trash.doc-sync");
    assert!(
        fav.x < trash.x,
        "narrow row with quick_limit == 2 must preserve favorite -> trash order, got fav={} trash={}",
        fav.x,
        trash.x
    );
    assert!(
        !shell.contains("desktop.explorer.quick_split.doc-sync"),
        "quick_split must be truncated when quick_limit == 2"
    );
    assert!(
        !shell.contains("desktop.explorer.quick_tab.doc-sync"),
        "quick_tab must be truncated when quick_limit == 2"
    );
    assert!(
        !shell.contains("desktop.explorer.quick_select.doc-sync"),
        "quick_select must be truncated when quick_limit == 2"
    );
}
