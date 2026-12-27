//! Cloud account screenshots, and the signed-in collaboration fixture of `shot`.
//!
//! - `cloud-gallery <dir>`: signs in through the shell, opens a cloud workspace, and renders
//!   the sign-in, account, and collaborator states in Light & Dark at `1280x800`.
//! - [`attach_collab_fixture`]: attaches the gallery cloud, collaboration, and administration
//!   ports and opens their cloud workspace, so the Account, Members, Share, History, and
//!   administration views have data.
//! - [`attach_signed_out_cloud`]: attaches the gallery cloud of a native host with no account.

use std::path::PathBuf;

use affine_client::{host::PlatformKind, remote::RemoteError};
use affine_desktop::{
    DesktopAppState, DesktopShellView,
    cloud::{DesktopCloud, DesktopCollabPorts},
};
use anyhow::{Context as _, Result};
use ui::{point, px};
use ui_tokens::ThemeMode;

use super::{
    DesktopSession,
    admin_gallery_ports::GalleryAdmin,
    cloud_fixture,
    collab_gallery_ports::{
        GalleryCloud, GalleryHistory, GalleryMembers, GalleryPublication, build_snapshot,
        demo_origin, demo_scope,
    },
    start_session,
};

/// Signs the shell in to the gallery cloud, attaches the gallery members, publication, and
/// history ports, and opens the `Product Design` cloud workspace with its members loaded.
pub(super) fn attach_collab_fixture(session: &DesktopSession, admin: GalleryAdmin) -> Result<()> {
    let (v1_bytes, v2_bytes) = (
        build_snapshot("doc-spec", "Release Spec (Draft 1)", &["First draft."]),
        build_snapshot("doc-spec", "Release Spec", &["Second draft."]),
    );
    let cloud = GalleryCloud {
        signed_in: true,
        live_doc_bytes: v2_bytes.clone(),
    };
    let ports = DesktopCollabPorts {
        members: Some(Box::new(GalleryMembers)),
        publication: Some(Box::new(GalleryPublication)),
        history: Some(Box::new(GalleryHistory { v1_bytes, v2_bytes })),
        ..Default::default()
    };
    let desktop_cloud = DesktopCloud::new(
        PlatformKind::Desktop,
        demo_origin(),
        Box::new(cloud.clone()),
        Box::new(cloud.clone()),
        Box::new(cloud),
    )
    .with_admin(Box::new(admin.clone()), Box::new(admin));
    update_shell(session, |view, cx| {
        view.attach_cloud(desktop_cloud, cx);
        view.attach_collab_ports(ports, cx);
        view.attach_mention_members_port(Box::new(GalleryMembers));
    })?;
    update_shell(session, |view, cx| {
        view.select_cloud_workspace(
            demo_scope(),
            "ws-collab".into(),
            "Product Design".into(),
            cx,
        )
    })?;
    update_shell(session, |view, cx| view.load_workspace_members(true, cx))
}

/// Attaches the gallery cloud of a native host with no account, so the shell shows the
/// signed-out rows and the native-only `Add Server` row.
pub(super) fn attach_signed_out_cloud(session: &DesktopSession) -> Result<()> {
    let cloud = GalleryCloud {
        signed_in: false,
        live_doc_bytes: Vec::new(),
    };
    let desktop_cloud = DesktopCloud::new(
        PlatformKind::Desktop,
        demo_origin(),
        Box::new(cloud.clone()),
        Box::new(cloud.clone()),
        Box::new(cloud),
    );
    update_shell(session, |view, cx| view.attach_cloud(desktop_cloud, cx))
}

fn update_shell(
    session: &DesktopSession,
    f: impl FnOnce(&mut DesktopShellView, &mut ui::Context<DesktopShellView>),
) -> Result<()> {
    session
        .app
        .update(|cx| session.window_handle.update(cx, |view, _, cx| f(view, cx)))?;
    session.platform.run_until_parked();
    Ok(())
}

/// Feeds real awareness frames to the shell without a network connection.
struct PresencePeer;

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

pub(super) fn run_cloud_gallery(out: PathBuf) -> Result<()> {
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
        bridge.on_event(
            &mut peer,
            &PeerSyncEvent::Subscribed {
                addresses: vec![address.clone()],
            },
            0,
        )?;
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
