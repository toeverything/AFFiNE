//! Offscreen `1280x800` Light & Dark evidence generator for desktop notification cards, stack,
//! and deterministic scheduler-clock motion keyframes.

use std::{fmt::Write as _, path::PathBuf, time::Duration};

use affine_desktop::{DesktopAppState, MotionPolicy, set_desktop_motion_policy};
use anyhow::{Context as _, Result};
use ui::{AnyWindowHandle, Focusable as _, Keystroke};
use ui_kit::notification::{Notification, NotificationAction, NotificationCheck};
use ui_tokens::ThemeMode;

use super::{DesktopSession, start_session};

const TODAY: &str = "2026-12-01";

pub(super) fn run_notify_gallery(out_dir: PathBuf) -> Result<()> {
    std::fs::create_dir_all(&out_dir).with_context(|| format!("creating {}", out_dir.display()))?;

    for (mode, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        // 1. Single card (copied link success)
        let session = start_session(1280, 800, 1.0, DesktopAppState::seed_showcase(mode, TODAY))?;
        session
            .app
            .update(|cx| {
                session.window_handle.update(cx, |view, _, cx| {
                    view.notify_success("Copied link to clipboard", cx);
                })
            })
            .context("updating desktop shell")?;
        session.render_png(&out_dir.join(format!("notify-single-{tag}.png")))?;

        // 2. Three-card stack (collapsed, then expanded via Alt+T)
        let session = start_session(1280, 800, 1.0, DesktopAppState::seed_showcase(mode, TODAY))?;
        session
            .app
            .update(|cx| {
                session.window_handle.update(cx, |view, window, cx| {
                    let focus = view.focus_handle(cx);
                    window.focus(&focus, cx);
                    view.notify(
                        Notification::error("Failed to sync workspace")
                            .message("Check your network connection and retry."),
                        cx,
                    );
                    view.notify(
                        Notification::warning("Split view does not support folders.")
                            .message("Select a document to open in a split pane."),
                        cx,
                    );
                    view.notify_success("Copied link to clipboard", cx);
                })
            })
            .context("updating desktop shell")?;
        session.headless_win.request_frame();
        session.render_png(&out_dir.join(format!("notify-stack-collapsed-{tag}.png")))?;

        let alt_t = Keystroke::parse("alt-t").context("parsing alt-t keystroke")?;
        session.app.update(|cx| {
            AnyWindowHandle::from(session.window_handle).update(cx, |_, window, cx| {
                window.dispatch_keystroke(alt_t, cx);
            })
        })?;
        session.platform.run_until_parked();
        session.headless_win.request_frame();
        session.platform.run_until_parked();
        session.render_png(&out_dir.join(format!("notify-stack-expanded-{tag}.png")))?;

        // 3. Card with message, checkbox, and plain action buttons
        let session = start_session(1280, 800, 1.0, DesktopAppState::seed_showcase(mode, TODAY))?;
        session
            .app
            .update(|cx| {
                session.window_handle.update(cx, |view, _, cx| {
                    view.notify_keyed(
                        "split-folder-warning",
                        Notification::warning("Split view does not support folders.")
                            .message(
                                "You can still open any document inside the folder in split view.",
                            )
                            .check(NotificationCheck::new("Do not show this again", true))
                            .action(
                                NotificationAction::new("learn", "Learn more").auto_close(false),
                            )
                            .action(NotificationAction::new("ok", "Got it")),
                        cx,
                    );
                })
            })
            .context("updating desktop shell")?;
        session.render_png(&out_dir.join(format!("notify-actions-check-{tag}.png")))?;

        // 4. Split-view folder warning (unchecked vs checked) via keyed update
        let session = start_session(1280, 800, 1.0, DesktopAppState::seed_showcase(mode, TODAY))?;
        session
            .app
            .update(|cx| {
                session.window_handle.update(cx, |view, _, cx| {
                    view.notify_keyed(
                        "split-folder-warning",
                        Notification::info("Tips")
                            .message("Split view does not support folders.")
                            .check(NotificationCheck::new("Do not show this again", false)),
                        cx,
                    );
                })
            })
            .context("enqueue unchecked split folder warning")?;
        session.render_png(&out_dir.join(format!("notify-split-folder-unchecked-{tag}.png")))?;

        session
            .app
            .update(|cx| {
                session.window_handle.update(cx, |view, _, cx| {
                    view.notify_keyed(
                        "split-folder-warning",
                        Notification::info("Tips")
                            .message("Split view does not support folders.")
                            .check(NotificationCheck::new("Do not show this again", true)),
                        cx,
                    );
                })
            })
            .context("update checked split folder warning")?;
        session.render_png(&out_dir.join(format!("notify-split-folder-checked-{tag}.png")))?;

        // 5. Local workspace read error card
        let session = start_session(1280, 800, 1.0, DesktopAppState::seed_showcase(mode, TODAY))?;
        session
            .app
            .update(|cx| {
                session.window_handle.update(cx, |view, _, cx| {
                    view.show_local_workspace_read_error(cx);
                })
            })
            .context("enqueue local workspace read error")?;
        session.render_png(&out_dir.join(format!("notify-local-workspace-error-{tag}.png")))?;

        // 6. Line toast of a Quick Search command, beside a notification card
        let session = start_session(1280, 800, 1.0, DesktopAppState::seed_showcase(mode, TODAY))?;
        session
            .app
            .update(|cx| {
                session.window_handle.update(cx, |view, _, cx| {
                    view.show_line_toast("Edgeless mode", cx);
                })
            })
            .context("show line toast")?;
        session.render_png(&out_dir.join(format!("line-toast-{tag}.png")))?;
    }

    run_motion_keyframes(&out_dir)?;
    Ok(())
}

fn run_motion_keyframes(out_dir: &PathBuf) -> Result<()> {
    let mut table = String::from(
        "scenario | t_ms | idx | title | bottom_offset_px | translate_y | scale | opacity | exit_progress\n",
    );

    // A. Enter (0, 100, 200, 400 ms) + Expiry exit (4000+0, +100, +199 ms)
    let session = start_session(
        1280,
        800,
        1.0,
        DesktopAppState::seed_showcase(ThemeMode::Light, TODAY),
    )?;
    session.app.update(|cx| {
        set_desktop_motion_policy(cx, MotionPolicy::LIVE);
    });
    session
        .app
        .update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.notify_success("Copied link to clipboard", cx);
            })
        })
        .context("enqueue enter card")?;

    let mut elapsed = 0u64;
    for target in [0u64, 100, 200, 400] {
        if target > elapsed {
            session
                .platform
                .advance_clock(Duration::from_millis(target - elapsed));
            elapsed = target;
        }
        session.render_png(&out_dir.join(format!("notify-motion-enter-{target}ms.png")))?;
        record_rows(&session, "enter", target, target as f64, &mut table)?;
    }

    for offset in [0u64, 100, 199] {
        let target = 4_000 + offset;
        session
            .platform
            .advance_clock(Duration::from_millis(target - elapsed));
        elapsed = target;
        session.render_png(&out_dir.join(format!("notify-motion-exit-{offset}ms.png")))?;
        record_rows(&session, "exit", offset, target as f64, &mut table)?;
    }

    // B. 3-card insert reorder (insert 3rd card at t=400 ms, sample 0/100/200/400 ms)
    let session = start_session(
        1280,
        800,
        1.0,
        DesktopAppState::seed_showcase(ThemeMode::Light, TODAY),
    )?;
    session.app.update(|cx| {
        set_desktop_motion_policy(cx, MotionPolicy::LIVE);
    });
    session
        .app
        .update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.notify(Notification::error("Failed to sync workspace"), cx);
                view.notify(
                    Notification::warning("Split view does not support folders."),
                    cx,
                );
            })
        })
        .context("enqueue initial 2 cards")?;
    session.platform.advance_clock(Duration::from_millis(400));
    session.headless_win.request_frame();

    session
        .app
        .update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.notify_success("Copied link to clipboard", cx);
            })
        })
        .context("enqueue 3rd card for reorder")?;

    let mut reorder_elapsed = 0u64;
    for offset in [0u64, 100, 200, 400] {
        if offset > reorder_elapsed {
            session
                .platform
                .advance_clock(Duration::from_millis(offset - reorder_elapsed));
            reorder_elapsed = offset;
        }
        session.render_png(&out_dir.join(format!("notify-motion-reorder-{offset}ms.png")))?;
        record_rows(
            &session,
            "reorder",
            offset,
            (400 + offset) as f64,
            &mut table,
        )?;
    }

    std::fs::write(out_dir.join("notify-motion-table.txt"), table)
        .context("writing notify-motion-table.txt")?;
    Ok(())
}

fn record_rows(
    session: &DesktopSession,
    scenario: &str,
    sample_ms: u64,
    now_ms: f64,
    out: &mut String,
) -> Result<()> {
    session.app.update(|cx| {
        session.window_handle.read_with(cx, |view, _| {
            for entry in view
                .notification_state()
                .entries(now_ms, MotionPolicy::LIVE)
            {
                let l = entry.layout;
                let _ = writeln!(
                    out,
                    "{scenario} | {sample_ms} | {} | {} | {:.2} | {:.2} | {:.4} | {:.4} | {:.4}",
                    l.stack_index,
                    entry.notification.title,
                    l.bottom_offset_px,
                    l.translate_y,
                    l.scale,
                    l.opacity,
                    l.exit_progress,
                );
            }
        })
    })?;
    Ok(())
}
