//! Offscreen `390x844` Light & Dark evidence for the notification pill, its detail dialog, the
//! line toasts with and without the tab bar, and the editor toast of a presentation without
//! frames.

use std::time::Duration;

use affine_client::{DirectKind, Origin};
use affine_mobile::{
    Locale, seed_showcase_state,
    state::{DocMode, MobileRoute},
};
use anyhow::{Context as _, Result, ensure};
use ui::{Edges, WindowInsets, px};
use ui_kit::notification::{Notification, NotificationAction};
use ui_tokens::ThemeMode;

use super::{MobileSession, shell_gallery::GalleryArgs, start_session};

const TODAY: &str = "2026-12-14";
/// Frame times of the short title, where the pill reaches its own width within 150 ms.
const SHORT_FRAMES: [u64; 6] = [0, 33, 66, 100, 133, 150];
/// Frame times of the long title, which follows the widening curve to its end.
const LONG_FRAMES: [u64; 9] = [0, 100, 200, 300, 400, 500, 600, 700, 800];

fn open_session(theme: ThemeMode, doc: Option<(&str, DocMode)>) -> Result<MobileSession> {
    let mut state = seed_showcase_state(Locale::En, theme, TODAY);
    if let Some((doc_id, mode)) = doc {
        state.open_doc(doc_id, Origin::Direct(DirectKind::Home));
        state.set_page_view_mode(doc_id, mode, 0.0);
    }
    let session = start_session(390, 844, 1.0, state)?;
    session.update_view(|shell, _| {
        shell.set_insets_override(Some(WindowInsets {
            safe_area: Edges {
                top: px(47.0),
                bottom: px(34.0),
                ..Default::default()
            },
            ..Default::default()
        }));
    })?;
    session.draw();
    Ok(session)
}

fn frames(args: &GalleryArgs, session: &MobileSession, name: &str, times: &[u64]) -> Result<()> {
    let mut at = 0;
    for &time in times {
        session
            .platform
            .advance_clock(Duration::from_millis(time - at));
        at = time;
        session.render_png(
            &args.out_dir.join(format!("{name}-{time:03}ms.png")),
            args.fast_png,
        )?;
    }
    Ok(())
}

/// Press and release the left button at the center of a painted element.
fn tap(session: &MobileSession, id: &str) -> Result<()> {
    session.headless_win.request_frame();
    let center = session.app.update(|cx| {
        session.window_handle.update(cx, |_, window, _| {
            let snapshot = window.frame_snapshot();
            snapshot.elements.get(id).map(|e| {
                (
                    e.bounds.x + e.bounds.width / 2.0,
                    e.bounds.y + e.bounds.height / 2.0,
                )
            })
        })
    })?;
    let (x, y) = center.with_context(|| format!("{id} is not painted"))?;
    let position = ui::point(px(x), px(y));
    session
        .headless_win
        .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
            button: ui::MouseButton::Left,
            position,
            modifiers: ui::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
    session
        .headless_win
        .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
            button: ui::MouseButton::Left,
            position,
            modifiers: ui::Modifiers::default(),
            click_count: 1,
        }));
    session.platform.run_until_parked();
    Ok(())
}

pub(super) fn run_notify_gallery(args: GalleryArgs) -> Result<()> {
    std::fs::create_dir_all(&args.out_dir)
        .with_context(|| format!("creating {}", args.out_dir.display()))?;
    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        // The pill widens from 44 px; a short title stops at its own width.
        for (title, times, name) in [
            ("Saved", &SHORT_FRAMES[..], "short"),
            ("Workspace is now on AFFiNE Cloud", &LONG_FRAMES[..], "long"),
        ] {
            let session = open_session(theme, None)?;
            session.update_view(|shell, cx| {
                shell.notify(Notification::success(title), cx);
            })?;
            frames(&args, &session, &format!("pill-{name}-{tag}"), times)?;
        }

        // A real entry with a message, then its detail dialog.
        let session = open_session(theme, Some(("doc-arch", DocMode::Page)))?;
        session.update_view(|shell, cx| {
            shell.notify(
                Notification::info("Block deleted")
                    .message("Undo restores the block and its children.")
                    .action(NotificationAction::new("undo", "Undo")),
                cx,
            );
        })?;
        session.platform.advance_clock(Duration::from_millis(800));
        session.render_png(
            &args.out_dir.join(format!("pill-message-{tag}.png")),
            args.fast_png,
        )?;
        tap(&session, "mobile.notify.pill")?;
        let opened = session.update_view(|shell, _| shell.state.notifications.detail_id())?;
        ensure!(opened.is_some(), "The detail dialog did not open.");
        session.platform.advance_clock(Duration::from_millis(400));
        session.render_png(
            &args.out_dir.join(format!("detail-{tag}.png")),
            args.fast_png,
        )?;

        // The editor toast of a presentation without frames wraps inside the phone width.
        let session = open_session(theme, Some(("doc-arch", DocMode::Edgeless)))?;
        session.platform.advance_clock(Duration::from_millis(500));
        let started = session.app.update(|cx| {
            session.window_handle.update(cx, |shell, window, cx| {
                let editor = shell.page_editor().cloned();
                editor.map(|editor| {
                    editor.update(cx, |editor, cx| editor.toggle_presentation(window, cx));
                })
            })
        })?;
        ensure!(started.is_some(), "The page editor is not mounted.");
        session.platform.run_until_parked();
        session.platform.advance_clock(Duration::from_millis(500));
        session.render_png(
            &args
                .out_dir
                .join(format!("present-no-frames-toast-{tag}.png")),
            args.fast_png,
        )?;

        // Line toasts of the shell above the tab bar of a document and of Home, and on a route
        // without the tab bar.
        for (name, doc, route, message) in [
            (
                "line-toast-page",
                Some(("doc-arch", DocMode::Page)),
                None,
                "Removed from favourites",
            ),
            ("line-toast", None, None, "Moved to trash"),
            (
                "line-toast-no-tabbar",
                None,
                Some(MobileRoute::Settings),
                "Moved to trash",
            ),
        ] {
            let session = open_session(theme, doc)?;
            session.update_view(|shell, cx| {
                if let Some(route) = route {
                    shell.state.route = route;
                }
                shell.show_line_toast(message, cx);
            })?;
            session.platform.advance_clock(Duration::from_millis(400));
            session.render_png(
                &args.out_dir.join(format!("{name}-{tag}.png")),
                args.fast_png,
            )?;
        }
    }
    Ok(())
}
