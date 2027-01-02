//! Deterministic table-driven tests for Desktop cloud auth error forwarding,
//! `AccountDeleted` account-wide sealing, and off-catalog `Sealed` retention.
#![cfg(not(target_family = "wasm"))]

mod stubs;
mod surfaces;

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    HostKind, WorkspaceSession, WorkspaceSyncProgress,
    auth::{AccountAccess, AuthEffect},
    host::PlatformKind,
    remote::{InvitePreview, InviteToken, RemoteError, RemoteWorkspace, UserSettings},
};
use blocksuite_editor::overlays::OverlayEvent;
use ui::{
    AppContext as _, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use super::{
    AuthErrorOrigin, CloudBinding, CloudMoveRequest, DesktopCloud, DesktopCloudAccount,
    DesktopCloudHost, DesktopCloudState, DesktopCloudWorkspace, DesktopCollabPorts,
    DesktopMigration, DocFactsPorts, NotificationMail, RemoteErrorScope,
};
use crate::{DesktopAppState, DesktopShellView, WorkspaceKind, register_desktop_fonts};
use stubs::{
    StubHistoryPort, StubMembersPort, TestCloudHost, TestServices, TestVault, block_on, origin,
    scope,
};

struct ShellHarness {
    pub(super) platform: Rc<HeadlessPlatform>,
    pub(super) app: ApplicationHandle,
    pub(super) handle: WindowHandle<DesktopShellView>,
    pub(super) window: HeadlessWindow,
}

impl ShellHarness {
    pub(super) fn new_cloud_bound(
        services: TestServices,
        host: TestCloudHost,
        with_cloud_runtime: bool,
    ) -> Self {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
        state.open_doc_in_active_pane("doc-arch");
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut shell = DesktopShellView::new(state, cx);
                        let sc = scope();
                        if with_cloud_runtime {
                            let cloud = DesktopCloud::new(
                                PlatformKind::Desktop,
                                origin(),
                                Box::new(services),
                                Box::new(TestVault::signed_in(&sc)),
                                Box::new(host),
                            );
                            shell.attach_cloud(cloud, cx);
                        }
                        shell
                    })
                },
            )
            .expect("window")
        });
        let window = platform.windows().into_iter().next().expect("window");
        platform.run_until_parked();
        let harness = Self {
            platform,
            app,
            handle,
            window,
        };
        harness.bind_active_cloud_workspace("ws-1");
        harness
    }

    fn bind_active_cloud_workspace(&self, remote_id: &str) {
        let remote_id = remote_id.to_owned();
        self.shell(|view, _| {
            let sc = scope();
            let idx = view.state.store.active_workspace_idx;
            let shell_id = view.state.store.workspaces[idx].id.clone();
            view.state.store.workspaces[idx].kind = WorkspaceKind::Cloud;
            let session = WorkspaceSession::new(
                &remote_id,
                &sc.user_id,
                1,
                HostKind::Native,
                "test",
                sc.origin.as_str(),
                1,
            )
            .expect("session");
            view.cloud.active_scope = Some(sc.clone());
            view.cloud.access.insert(sc.clone(), AccountAccess::Active);
            view.cloud.auth_generations.entry(sc.clone()).or_insert(1);
            view.cloud.session_epochs.entry(sc.clone()).or_insert(1);
            view.cloud.accounts.insert(
                sc.clone(),
                DesktopCloudAccount {
                    profile: None,
                    workspaces: vec![
                        RemoteWorkspace {
                            id: remote_id.clone(),
                            name: "Primary".into(),
                            read_only: false,
                        },
                        RemoteWorkspace {
                            id: "ws-2".into(),
                            name: "Sibling".into(),
                            read_only: false,
                        },
                    ],
                },
            );
            view.cloud.binding = Some(CloudBinding {
                scope: sc,
                remote_id,
                shell_id,
                session: Arc::new(Mutex::new(session)),
                editor_updates: Default::default(),
                doc_id: Some("doc-arch".into()),
                collaborators: Vec::new(),
            });
        });
    }

    pub(super) fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app.update(|cx| {
            self.handle
                .update(cx, |view, _, cx| f(view, cx))
                .expect("desktop shell")
        })
    }

    pub(super) fn run(&self) {
        self.platform.run_until_parked();
    }
}

#[test]
fn account_deleted_with_workspace_id_seals_whole_account_in_controller_and_shell() {
    let sc = scope();
    for ws in [None, Some("ws-1")] {
        let effects = Rc::new(RefCell::new(Vec::new()));
        let mut cloud = DesktopCloud::new(
            PlatformKind::Desktop,
            origin(),
            Box::new(TestServices::default()),
            Box::new(TestVault::signed_in(&sc)),
            Box::new(TestCloudHost {
                effects: effects.clone(),
                ..Default::default()
            }),
        );
        block_on(cloud.restore(1)).expect("restore");
        effects.borrow_mut().clear();

        block_on(cloud.on_remote_error(&sc, ws, RemoteError::AccountDeleted, 2))
            .expect("on_remote_error");

        assert_eq!(cloud.coordinator.access(&sc), AccountAccess::Sealed);
        assert_eq!(
            cloud.coordinator.workspace_access(&sc, "ws-2"),
            AccountAccess::Sealed
        );
        assert!(effects.borrow().iter().any(|effect| matches!(
            effect,
            AuthEffect::Seal {
                scope: s,
                workspace_id: None
            } if s == &sc
        )));

        let harness =
            ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
        harness.shell(|view, cx| {
            view.cloud_remote_error(
                sc.clone(),
                ws.map(str::to_owned),
                RemoteError::AccountDeleted,
                cx,
            );
            assert_eq!(view.cloud.access(&sc), AccountAccess::Sealed);
            assert!(view.cloud.is_workspace_write_fenced(&sc, "ws-2"));
        });
        harness.run();
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&sc), AccountAccess::Sealed);
            assert!(view.cloud.is_workspace_write_fenced(&sc, "ws-2"));
        });
    }
}

#[test]
fn publish_preserves_sealed_workspace_and_account_outside_catalog() {
    let sc = scope();
    let services = TestServices::default();
    services.workspaces.borrow_mut().push(RemoteWorkspace {
        id: "ws-in-catalog".into(),
        name: "Catalog".into(),
        read_only: false,
    });
    let mut cloud = DesktopCloud::new(
        PlatformKind::Desktop,
        origin(),
        Box::new(services),
        Box::new(TestVault::signed_in(&sc)),
        Box::new(TestCloudHost::default()),
    );
    block_on(cloud.restore(1)).expect("restore");

    block_on(cloud.on_remote_error(
        &sc,
        Some("ws-off-catalog"),
        RemoteError::PermissionRevoked,
        2,
    ))
    .expect("seal off-catalog workspace");

    let mut state = DesktopCloudState::default();
    cloud.publish(&mut state);
    assert_eq!(state.access(&sc), AccountAccess::Active);
    assert_eq!(
        state
            .workspace_access
            .get(&(sc.clone(), "ws-off-catalog".into())),
        Some(&AccountAccess::Sealed)
    );
    assert_eq!(
        state.workspace_sync_progress(&sc, "ws-off-catalog"),
        Some(WorkspaceSyncProgress::PermissionRevoked)
    );
    assert!(state.is_workspace_write_fenced(&sc, "ws-off-catalog"));

    cloud.accounts.remove(&sc);
    block_on(cloud.on_remote_error(&sc, None, RemoteError::AccountDeleted, 3))
        .expect("seal account");
    cloud.publish(&mut state);
    assert_eq!(state.access(&sc), AccountAccess::Sealed);
}

#[test]
fn forward_cloud_remote_error_table_and_auth_origin_guard() {
    let sc = scope();
    let cur = AuthErrorOrigin {
        generation: Some(1),
        session_epoch: Some(1),
    };
    let stale_gen = AuthErrorOrigin {
        generation: Some(99),
        session_epoch: Some(1),
    };
    let stale_epoch = AuthErrorOrigin {
        generation: Some(1),
        session_epoch: Some(2),
    };
    let cases = [
        (
            "session-only session expired",
            RemoteErrorScope::SessionOnly,
            RemoteError::SessionExpired,
            cur,
            AccountAccess::ReauthRequired,
            None,
            true,
        ),
        (
            "account deleted",
            RemoteErrorScope::Workspace("ws-1".into()),
            RemoteError::AccountDeleted,
            cur,
            AccountAccess::Sealed,
            None,
            true,
        ),
        (
            "workspace permission revoked seals only workspace",
            RemoteErrorScope::Workspace("ws-1".into()),
            RemoteError::PermissionRevoked,
            cur,
            AccountAccess::Active,
            Some(AccountAccess::Sealed),
            true,
        ),
        (
            "session-only ignores permission revoked",
            RemoteErrorScope::SessionOnly,
            RemoteError::PermissionRevoked,
            cur,
            AccountAccess::Active,
            None,
            false,
        ),
        (
            "stale auth generation is ignored",
            RemoteErrorScope::SessionOnly,
            RemoteError::SessionExpired,
            stale_gen,
            AccountAccess::Active,
            None,
            false,
        ),
        (
            "stale session epoch with reused generation=1 is ignored",
            RemoteErrorScope::SessionOnly,
            RemoteError::AccountDeleted,
            stale_epoch,
            AccountAccess::Active,
            None,
            false,
        ),
        (
            "transient network is ignored",
            RemoteErrorScope::SessionOnly,
            RemoteError::TransientNetwork,
            cur,
            AccountAccess::Active,
            None,
            false,
        ),
    ];

    for (label, target, error, expected_origin, want_access, want_ws_access, want_forwarded) in
        cases
    {
        let harness =
            ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), false);
        harness.shell(|view, cx| {
            let forwarded =
                view.forward_cloud_remote_error(&sc, expected_origin, target, &error, cx);
            assert_eq!(forwarded, want_forwarded, "{label}");
            assert_eq!(view.cloud.access(&sc), want_access, "{label}");
            assert_eq!(
                view.cloud
                    .workspace_access
                    .get(&(sc.clone(), "ws-1".into()))
                    .copied(),
                want_ws_access,
                "{label}"
            );
        });
    }
}

#[test]
fn invite_ops_permission_revoked_never_seals_account_while_session_errors_forward() {
    let sc = scope();
    let cases = [
        (
            "preview permission revoked keeps account active",
            false,
            RemoteError::PermissionRevoked,
            AccountAccess::Active,
        ),
        (
            "preview session expired expires account",
            false,
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
        ),
        (
            "preview account deleted seals account",
            false,
            RemoteError::AccountDeleted,
            AccountAccess::Sealed,
        ),
        (
            "accept permission revoked keeps account active",
            true,
            RemoteError::PermissionRevoked,
            AccountAccess::Active,
        ),
        (
            "accept session expired expires account",
            true,
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
        ),
        (
            "accept account deleted seals account",
            true,
            RemoteError::AccountDeleted,
            AccountAccess::Sealed,
        ),
    ];

    for (label, is_accept, error, want_access) in cases {
        let harness =
            ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
        harness.shell(|view, cx| {
            view.attach_collab_ports(
                DesktopCollabPorts {
                    members: Some(Box::new(StubMembersPort::failing(error))),
                    ..Default::default()
                },
                cx,
            );
            if is_accept {
                view.collab.invite = Some(super::InviteModalState {
                    origin: origin(),
                    token: InviteToken::new("tok-1"),
                    preview: Some(InvitePreview {
                        workspace_id: "ws-foreign".into(),
                        workspace_name: Some("Foreign".into()),
                        inviter_name: None,
                        email: None,
                        status: None,
                    }),
                    outcome: None,
                    pending_confirmation: None,
                    loading: false,
                    accepting: false,
                    error: None,
                    generation: 1,
                });
                view.accept_current_invite(cx);
            } else {
                view.open_invite(origin(), InviteToken::new("tok-1"), cx);
            }
        });
        harness.run();
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&sc), want_access, "{label}");
        });
    }
}

#[test]
fn members_history_leave_and_workspace_names_forward_auth_errors() {
    let sc = scope();

    // 1. members_ops: get_invite_link returning SessionExpired must not be swallowed.
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                members: Some(Box::new(StubMembersPort {
                    error: RemoteError::SessionExpired,
                    invite_link_err_only: true,
                    mention_doc_denied: false,
                    list_bert_member: false,
                })),
                ..Default::default()
            },
            cx,
        );
        view.load_workspace_members(true, cx);
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(view.cloud.access(&sc), AccountAccess::ReauthRequired);
    });

    // 2. history_ops: list_doc_histories returning PermissionRevoked seals ws-1.
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                history: Some(Box::new(StubHistoryPort(RemoteError::PermissionRevoked))),
                ..Default::default()
            },
            cx,
        );
        view.open_doc_history("doc-arch", cx);
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(
            view.cloud
                .workspace_access
                .get(&(sc.clone(), "ws-1".into())),
            Some(&AccountAccess::Sealed)
        );
    });

    // 3. leave_ops: leave_workspace returning SessionExpired expires account.
    let harness =
        ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                members: Some(Box::new(StubMembersPort::failing(
                    RemoteError::SessionExpired,
                ))),
                ..Default::default()
            },
            cx,
        );
        view.collab.members.confirm = Some(super::collab::MemberConfirm::LeaveGuard {
            scope: sc.clone(),
            workspace_id: "ws-1".into(),
            workspace_name: "Primary".into(),
            pending_count: 1,
            waiting: false,
        });
        view.resolve_leave_workspace(super::LeaveWorkspaceChoice::DiscardUnsyncedAndLeave, cx);
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(view.cloud.access(&sc), AccountAccess::ReauthRequired);
    });

    // 4. workspace_names: workspace_root_snapshot returning PermissionRevoked seals ws-2.
    let services = TestServices::default();
    *services.root_snapshot_err.borrow_mut() = Some(RemoteError::PermissionRevoked);
    let services_for_catalog = services.clone();
    let harness = ShellHarness::new_cloud_bound(services, TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.attach_collab_ports(
            DesktopCollabPorts {
                catalog_ports: Some(Rc::new(move || Box::new(services_for_catalog.clone()))),
                ..Default::default()
            },
            cx,
        );
        view.sync_cloud_workspace_names(cx);
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(
            view.cloud
                .workspace_access
                .get(&(sc.clone(), "ws-2".into())),
            Some(&AccountAccess::Sealed)
        );
    });
}

#[test]
fn settings_enable_cloud_and_revoke_ops_forward_auth_errors() {
    let sc = scope();

    // 1. settings_ops: set_notification_mail follow-up user_settings read SessionExpired.
    let services = TestServices::default();
    *services.user_settings_err.borrow_mut() = Some(RemoteError::SessionExpired);
    let harness = ShellHarness::new_cloud_bound(services, TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        let entry = view
            .cloud
            .settings
            .notifications
            .entry(sc.clone())
            .or_default();
        entry.settings = Some(UserSettings {
            receive_comment_email: false,
            receive_invitation_email: false,
            receive_mention_email: false,
        });
        view.set_notification_mail(sc.clone(), NotificationMail::Mention, true, cx);
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(view.cloud.access(&sc), AccountAccess::ReauthRequired);
    });

    // 2. workspace_settings_ops: workspace_quota returning PermissionRevoked seals ws-1.
    let services = TestServices::default();
    *services.workspace_quota_err.borrow_mut() = Some(RemoteError::PermissionRevoked);
    let harness = ShellHarness::new_cloud_bound(services, TestCloudHost::default(), true);
    harness.shell(|view, cx| {
        view.fetch_workspace_settings(true, false, cx);
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(
            view.cloud
                .workspace_access
                .get(&(sc.clone(), "ws-1".into())),
            Some(&AccountAccess::Sealed)
        );
    });

    // 3. enable_cloud_ops: open_cloud_workspace forwards SessionExpired even when restore is not explicit.
    let host = TestCloudHost::default();
    *host.open_error.borrow_mut() = Some(RemoteError::SessionExpired);
    let harness = ShellHarness::new_cloud_bound(TestServices::default(), host, true);
    harness.shell(|view, cx| {
        let nav_gen = view.cloud.nav_gen;
        view.open_cloud_workspace(
            sc.clone(),
            "ws-2".into(),
            "Sibling".into(),
            Some(nav_gen),
            cx,
        );
    });
    harness.run();
    harness.shell(|view, _| {
        assert_eq!(view.cloud.access(&sc), AccountAccess::ReauthRequired);
    });

    // 4. revoke_ops: SessionExpired during revoke_all_sessions moves coordinator to ReauthRequired.
    let services = TestServices::default();
    *services.revoke_all_err.borrow_mut() = Some(RemoteError::SessionExpired);
    let mut cloud = DesktopCloud::new(
        PlatformKind::Desktop,
        origin(),
        Box::new(services),
        Box::new(TestVault::signed_in(&sc)),
        Box::new(TestCloudHost::default()),
    );
    block_on(cloud.restore(1)).expect("restore");
    let err = block_on(cloud.revoke_guarded_sessions(&sc, Some(1), None, 2, true));
    assert!(err.is_err());
    assert_eq!(cloud.coordinator.access(&sc), AccountAccess::ReauthRequired);
}

#[test]
fn mentions_delivery_forwards_auth_errors() {
    let sc = scope();
    let cases = [
        (
            "mention_user session expired",
            false,
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
        ),
        (
            "mention_user account deleted",
            false,
            RemoteError::AccountDeleted,
            AccountAccess::Sealed,
        ),
        (
            "mention_user permission revoked keeps account active",
            false,
            RemoteError::PermissionRevoked,
            AccountAccess::Active,
        ),
        (
            "can_manage_doc_users session expired",
            true,
            RemoteError::SessionExpired,
            AccountAccess::ReauthRequired,
        ),
    ];

    for (label, doc_denied_then_manage, error, want_access) in cases {
        let harness =
            ShellHarness::new_cloud_bound(TestServices::default(), TestCloudHost::default(), true);
        let block = harness.shell(|view, cx| {
            let doc = view.state.store.create_doc(
                "Draft",
                affine_store::directory::DocMode::Page,
                None,
                20,
            );
            let block = view
                .state
                .store
                .append_paragraph(&doc, "Body", 21)
                .expect("paragraph");
            view.state.open_doc_in_active_pane(&doc);
            view.attach_mention_members_port(Box::new(StubMembersPort {
                error,
                invite_link_err_only: false,
                mention_doc_denied: doc_denied_then_manage,
                list_bert_member: true,
            }));
            cx.notify();
            block
        });
        harness.window.request_frame();
        harness.run();

        let _ = harness.app.update(|cx| {
            harness.handle.update(cx, |shell, window, cx| {
                let id = shell.state.split.active().id;
                let editor = shell.editor_host().pane_entity(id).expect("pane editor");
                editor.update(cx, |editor, cx| {
                    editor.dispatch_overlay(
                        OverlayEvent::OpenLinkedDocMenu {
                            block_id: block.clone(),
                            query: "Bert".into(),
                        },
                        window,
                        cx,
                    );
                });
                shell.sync_inline_mentions(cx);
            })
        });
        harness.run();

        let _ = harness.app.update(|cx| {
            harness.handle.update(cx, |shell, window, cx| {
                let id = shell.state.split.active().id;
                let editor = shell.editor_host().pane_entity(id).expect("pane editor");
                editor.update(cx, |editor, cx| {
                    editor.dispatch_overlay(OverlayEvent::LinkedDocSelect(0), window, cx);
                });
                shell.sync_inline_mentions(cx);
            })
        });
        harness.run();

        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&sc), want_access, "{label}");
        });
    }
}
