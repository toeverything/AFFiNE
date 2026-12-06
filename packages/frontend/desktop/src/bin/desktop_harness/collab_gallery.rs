//! Offscreen `1280x800` Light & Dark screenshot generator for desktop collaboration views.

use std::path::PathBuf;

use affine_client::{
    host::PlatformKind,
    remote::{InviteToken, PublicDocAddress},
};
use affine_desktop::{
    DesktopAppState, DesktopRoute,
    cloud::{DesktopCloud, DesktopCollabPorts, HistoryTab},
};
use anyhow::Result;
use ui::px;
use ui_tokens::ThemeMode;

use super::{
    collab_gallery_ports::{
        GalleryCloud, GalleryHistory, GalleryMembers, GalleryPublicReader, GalleryPublication,
        build_snapshot, demo_origin, demo_scope,
    },
    start_session,
};

pub(super) fn run_collab_gallery(out_dir: PathBuf) -> Result<()> {
    std::fs::create_dir_all(&out_dir)?;
    let v1_bytes = build_snapshot(
        "doc-spec",
        "Release Spec (Draft 1)",
        &[
            "Initial collaboration architecture overview.",
            "Supports workspace members, invite links, and read-only publishing.",
        ],
    );
    let v2_bytes = build_snapshot(
        "doc-spec",
        "Release Spec",
        &[
            "Updated collaboration architecture with isolated public document reader.",
            "Supports workspace members, invite links, read-only publishing, and forward-compensating history restore.",
        ],
    );
    let public_bytes = build_snapshot(
        "doc-public",
        "AFFiNE Collaboration Handbook",
        &[
            "This published document opens in a physically isolated anonymous reader without account credentials or local disk persistence.",
            "All blocks render in strict read-only mode with bounded per-frame section pagination.",
        ],
    );

    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        // 1. Signed-in session for Members, Invite Accept, Share Publish, Public Reader, Unavailable, History
        let cloud = GalleryCloud {
            signed_in: true,
            live_doc_bytes: v2_bytes.clone(),
        };
        let session = start_session(
            1280,
            800,
            1.0,
            DesktopAppState::seed_showcase(theme, "2026-12-06"),
        )?;
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.attach_cloud(
                    DesktopCloud::new(
                        PlatformKind::Desktop,
                        demo_origin(),
                        Box::new(cloud.clone()),
                        Box::new(cloud.clone()),
                        Box::new(cloud.clone()),
                    ),
                    cx,
                );
                view.attach_collab_ports(
                    DesktopCollabPorts {
                        members: Some(Box::new(GalleryMembers)),
                        publication: Some(Box::new(GalleryPublication)),
                        history: Some(Box::new(GalleryHistory {
                            v1_bytes: v1_bytes.clone(),
                            v2_bytes: v2_bytes.clone(),
                        })),
                        public_reader: Some(Box::new(GalleryPublicReader {
                            doc_bytes: public_bytes.clone(),
                        })),
                        local_copy_host: None,
                    },
                    cx,
                );
            })
        })?;
        session.platform.run_until_parked();
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.select_cloud_workspace(
                    demo_scope(),
                    "ws-collab".into(),
                    "Product Design".into(),
                    cx,
                );
            })
        })?;
        session.platform.run_until_parked();

        // 1a. Settings -> Members
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.state_mut().open_settings();
                view.load_workspace_members(true, cx);
                cx.notify();
            })
        })?;
        session.platform.run_until_parked();
        let snap = session.frame()?;
        if let Some(el) = snap.elements.get("desktop.settings.members") {
            let b = el.bounds;
            session
                .headless_win
                .simulate_click(ui::point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
            session.platform.run_until_parked();
        }
        session.render_png(&out_dir.join(format!("desktop-members-settings-{tag}.png")))?;

        // 1b. Invite Accept (signed in)
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.state_mut().close_modal();
                view.open_invite(demo_origin(), InviteToken::new("demo-tok"), cx);
            })
        })?;
        session.platform.run_until_parked();
        session.render_png(&out_dir.join(format!("desktop-invite-accept-{tag}.png")))?;

        // 1c. Share Publish modal
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.close_invite_modal(cx);
                view.state_mut()
                    .navigate_active_pane(DesktopRoute::Doc("doc-spec".into()));
                cx.notify();
            })
        })?;
        session.platform.run_until_parked();
        let snap = session.frame()?;
        if let Some(el) = snap.elements.get("desktop.topbar.share") {
            let b = el.bounds;
            session
                .headless_win
                .simulate_click(ui::point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
            session.platform.run_until_parked();
        }
        session.render_png(&out_dir.join(format!("desktop-share-publish-{tag}.png")))?;

        // 1d. History Preview & Diff modal
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, window, cx| {
                view.close_header_overlay(window, cx);
                view.open_doc_history("doc-spec", cx);
            })
        })?;
        session.platform.run_until_parked();
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.select_history_entry(1, cx);
                view.set_history_tab(HistoryTab::Changes, cx);
            })
        })?;
        session.platform.run_until_parked();
        session.render_png(&out_dir.join(format!("desktop-history-preview-diff-{tag}.png")))?;

        // 1e. Public Doc Reader (Ready)
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.close_doc_history(cx);
                view.open_public_doc(
                    PublicDocAddress {
                        origin: demo_origin(),
                        workspace_id: "ws-collab".into(),
                        doc_id: "doc-public".into(),
                    },
                    cx,
                );
            })
        })?;
        session.platform.run_until_parked();
        session.render_png(&out_dir.join(format!("desktop-public-doc-reader-{tag}.png")))?;

        // 1f. Public Doc Reader (Unavailable 403/404)
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.open_public_doc(
                    PublicDocAddress {
                        origin: demo_origin(),
                        workspace_id: "ws-collab".into(),
                        doc_id: "doc-missing".into(),
                    },
                    cx,
                );
            })
        })?;
        session.platform.run_until_parked();
        session.render_png(&out_dir.join(format!("desktop-public-unavailable-{tag}.png")))?;

        // 2. Signed-out Invite Accept modal
        let signed_out_cloud = GalleryCloud {
            signed_in: false,
            live_doc_bytes: v2_bytes.clone(),
        };
        let signed_out = start_session(
            1280,
            800,
            1.0,
            DesktopAppState::seed_showcase(theme, "2026-12-06"),
        )?;
        signed_out.app.update(|cx| {
            signed_out.window_handle.update(cx, |view, _, cx| {
                view.attach_cloud(
                    DesktopCloud::new(
                        PlatformKind::Desktop,
                        demo_origin(),
                        Box::new(signed_out_cloud.clone()),
                        Box::new(signed_out_cloud.clone()),
                        Box::new(signed_out_cloud.clone()),
                    ),
                    cx,
                );
                view.attach_collab_ports(
                    DesktopCollabPorts {
                        members: Some(Box::new(GalleryMembers)),
                        ..Default::default()
                    },
                    cx,
                );
                view.open_invite(demo_origin(), InviteToken::new("demo-tok"), cx);
            })
        })?;
        signed_out.platform.run_until_parked();
        signed_out.render_png(&out_dir.join(format!("desktop-invite-signed-out-{tag}.png")))?;
    }

    Ok(())
}
