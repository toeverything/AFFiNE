use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{AccountAccess, HostKind, WorkspaceSession, remote::RemoteWorkspace};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, MouseButton, MouseDownEvent,
    MouseUpEvent, PlatformInput, WindowBounds, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use super::{EditorCx, EditorView, FilterCx, FilterMenuState, FilterOwner};
use crate::{
    DesktopAppState, DesktopShellView, WorkspaceKind,
    cloud::{CloudBinding, DesktopCloudAccount},
    doc_store::{LocalUpdates, PendingUpdates},
    register_desktop_fonts,
};

const RUST: &str = "col-rust-core";

#[test]
fn collection_editor_save_rejects_cloud_viewer_and_write_fence_downgrade() {
    for (label, read_only, write_fenced) in
        [("cloud viewer", true, false), ("write fence", false, true)]
    {
        let storage = Rc::new(LocalUpdates::default());
        let (state, sessions) =
            DesktopAppState::open_local(&storage.0.borrow(), ThemeMode::Light, "2026-12-03", 123)
                .expect("local workspace");
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let storage_for_win = storage.clone();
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
                        let mut view = DesktopShellView::new(state, cx);
                        view.bind_local_workspaces(sessions, storage_for_win, 123, cx);
                        view
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        window.request_frame();
        platform.run_until_parked();

        let before = app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(view.state.open_collection_editor(RUST, Some(false)));
                    let editor = view.state.collection_editor.as_mut().unwrap();
                    editor.value.name = "Mutated Collection".into();
                    editor.toggle_doc("doc-sync");
                    view.state.store.collection_record(RUST).unwrap()
                })
                .unwrap()
        });

        // Downgrade workspace to read-only / write-fenced while editor is open.
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let account = AccountScope {
                        origin: CanonicalOrigin::parse("https://col-ro.example").unwrap(),
                        user_id: "viewer-1".into(),
                    };
                    let ws_id = view.state.store.active_workspace().id.clone();
                    view.state.store.workspaces[view.state.store.active_workspace_idx].kind =
                        WorkspaceKind::Cloud;
                    let sess = WorkspaceSession::new(
                        "remote-col",
                        "viewer-1",
                        1,
                        HostKind::Native,
                        "col-ro-test",
                        "https://col-ro.example",
                        1,
                    )
                    .unwrap();
                    view.cloud
                        .access
                        .insert(account.clone(), AccountAccess::Active);
                    view.cloud.accounts.insert(
                        account.clone(),
                        DesktopCloudAccount {
                            profile: None,
                            workspaces: vec![RemoteWorkspace {
                                id: "remote-col".into(),
                                name: "Cloud".into(),
                                read_only,
                            }],
                        },
                    );
                    view.cloud.session_epochs.insert(account.clone(), 1);
                    view.cloud
                        .mounted_keys
                        .insert((account.clone(), "remote-col".into()), ws_id.clone());
                    view.cloud.write_fenced_workspaces.clear();
                    if write_fenced {
                        view.cloud
                            .write_fenced_workspaces
                            .insert((account.clone(), "remote-col".into()));
                    }
                    view.cloud.binding = Some(CloudBinding {
                        scope: account,
                        remote_id: "remote-col".into(),
                        shell_id: ws_id,
                        session: Arc::new(Mutex::new(sess)),
                        editor_updates: PendingUpdates::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                        #[cfg(target_arch = "wasm32")]
                        web_root_revision: None,
                        #[cfg(target_arch = "wasm32")]
                        web_doc_revisions: Default::default(),
                    });
                    assert!(view.is_workspace_readonly(), "{label}");
                    cx.notify();
                })
                .unwrap()
        });
        window.request_frame();
        platform.run_until_parked();

        // Save button renders disabled and clicking it does not mutate the collection.
        let (save_interactive, save_center) = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let elem = &window.frame_snapshot().elements["desktop.collection_editor.save"];
                    let bounds = elem.bounds;
                    (
                        elem.interactive,
                        point(
                            px(bounds.x + bounds.width / 2.0),
                            px(bounds.y + bounds.height / 2.0),
                        ),
                    )
                })
                .unwrap()
        });
        assert!(!save_interactive, "{label}: save button must be disabled");
        window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: save_center,
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        }));
        window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: save_center,
            modifiers: Default::default(),
            click_count: 1,
        }));
        window.request_frame();
        platform.run_until_parked();

        let after_click = app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    view.state.store.collection_record(RUST).unwrap()
                })
                .unwrap()
        });
        assert_eq!(after_click, before, "{label}: click must not mutate store");

        // Direct `EditorCx::save` invocation (e.g. racing a downgrade) refuses to write and
        // closes the dialog cleanly.
        let ecx = app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let palette = crate::palette_for(view.state.theme);
                    let menu = cx.new(|_| FilterMenuState::default());
                    let view_entity = cx.new(|_| EditorView::default());
                    EditorCx {
                        shell: cx.entity(),
                        view: view_entity,
                        filters: FilterCx {
                            shell: cx.entity(),
                            owner: FilterOwner::CollectionEditor,
                            menu,
                            focus: cx.focus_handle(),
                            session: 1,
                            root: "desktop.collection_editor",
                            palette,
                            theme: view.state.theme,
                            locale: view.state.locale(),
                            people: (None, false),
                        },
                        session: 1,
                        palette,
                        theme: view.state.theme,
                        locale: view.state.locale(),
                        today_date: view.state.today_date.clone(),
                        writable: false,
                    }
                })
                .unwrap()
        });
        app.update(|app| ecx.save(app));
        app.update(|cx| {
            handle
                .update(cx, |view, _, _| {
                    assert!(
                        view.state.collection_editor.is_none(),
                        "{label}: save under readonly must close editor"
                    );
                    assert_eq!(
                        view.state.store.collection_record(RUST).unwrap(),
                        before,
                        "{label}: direct save must not mutate collection"
                    );
                })
                .unwrap()
        });
    }
}
