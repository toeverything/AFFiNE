#![cfg(not(target_family = "wasm"))]

use std::sync::{Arc, Mutex};

use affine_client::{
    HostKind, WorkspaceSession,
    auth::AccountAccess::{Active, ReauthRequired, Sealed},
};
use ui::{point, px};
use ui_tokens::ThemeMode;

use super::{AccountScope, CloudBinding, CloudDialog};
use crate::{DesktopAppState, WorkspaceKind, editor_host::tests::open_test_shell};

#[test]
fn recovery_banner_visibility_priority_and_sign_in_target() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
    let active_workspace = state.store.active_workspace_idx;
    state.store.workspaces[active_workspace].kind = WorkspaceKind::Cloud;
    let shell_id = state.store.active_workspace().id.clone();
    let remote_id = "cloud-project".to_owned();
    let scope = AccountScope {
        origin: "https://cloud.example.com".parse().unwrap(),
        user_id: "lin".into(),
    };
    let other_account = AccountScope {
        origin: "https://other.example.com".parse().unwrap(),
        user_id: "mei".into(),
    };
    let workspace_key = (scope.clone(), remote_id.clone());
    let replica = WorkspaceSession::new(
        &remote_id,
        &scope.user_id,
        1,
        HostKind::Native,
        scope.origin.as_str(),
        scope.origin.as_str(),
        0,
    )
    .unwrap();
    let session = Arc::new(Mutex::new(replica));
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
    let frame = || {
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |_, window, _| window.frame_snapshot().clone())
                .unwrap()
        })
    };

    let matching = Some(shell_id.as_str());
    let cases = [
        ("active", matching, Some(Active), None),
        ("no binding", None, Some(ReauthRequired), None),
        (
            "wrong binding",
            Some("another-workspace"),
            Some(ReauthRequired),
            None,
        ),
        ("no account", matching, None, None),
        (
            "sealed workspace",
            matching,
            Some(ReauthRequired),
            Some(Sealed),
        ),
    ];
    for (case, binding_id, access, workspace_access) in cases {
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.cloud.binding = binding_id.map(|id| CloudBinding {
                        scope: scope.clone(),
                        remote_id: remote_id.clone(),
                        shell_id: id.into(),
                        session: Arc::clone(&session),
                        editor_updates: Default::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                    });
                    shell.cloud.active_scope = Some(other_account.clone());
                    shell.cloud.access.remove(&scope);
                    if let Some(access) = access {
                        shell.cloud.access.insert(scope.clone(), access);
                    }
                    if let Some(access) = workspace_access {
                        shell
                            .cloud
                            .workspace_access
                            .insert(workspace_key.clone(), access);
                    }
                    cx.notify();
                })
                .unwrap();
        });

        assert!(
            !frame()
                .elements
                .contains_key("desktop.shell.session_expired"),
            "{case}"
        );
    }

    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.cloud.workspace_access.remove(&workspace_key);
                shell.cloud.access.insert(scope.clone(), ReauthRequired);
                shell.cloud.workspace_error = Some("Could not open the workspace.".into());
                cx.notify();
            })
            .unwrap();
    });
    let elements = frame().elements;
    assert!(elements.contains_key("desktop.shell.workspace_open_failed"));
    assert!(!elements.contains_key("desktop.shell.session_expired"));

    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.cloud.workspace_error = None;
                shell.cloud.access.insert(other_account.clone(), Active);
                shell
                    .cloud
                    .set_workspace_write_fenced(scope.clone(), remote_id, true);
                cx.notify();
            })
            .unwrap();
    });
    let snapshot = frame();
    assert!(
        snapshot
            .elements
            .contains_key("desktop.shell.session_expired")
    );
    let bounds = &snapshot.elements["desktop.shell.session_sign_in"].bounds;
    window.simulate_click(point(
        px(bounds.x + bounds.width / 2.0),
        px(bounds.y + bounds.height / 2.0),
    ));
    platform.run_until_parked();
    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                assert!(matches!(
                    &shell.cloud.dialog,
                    Some(CloudDialog::SignIn { origin, required_scope: Some(target), .. })
                        if origin == &scope.origin && target == &scope
                ));
            })
            .unwrap();
    });
}
