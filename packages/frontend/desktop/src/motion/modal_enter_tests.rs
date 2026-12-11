//! Enter transitions of the shell dialogs, measured frame by frame on the scheduler clock.

use std::{rc::Rc, time::Duration};

use ui::{
    App, ApplicationHandle, Context, HeadlessPlatform, HeadlessWindow, SnapshotRect, Window,
    WindowHandle,
};
use ui_kit::motion::{MASK_FADE, MODAL_FADE_SCALE, MotionPreset};

use super::{MotionPolicy, set_desktop_motion_policy};
use crate::DesktopShellView;

/// The frames of one enter, in milliseconds after the frame that opened the dialog.
const ENTER_FRAMES_MS: [u64; 5] = [0, 40, 80, 120, 150];

type ShellStep = dyn Fn(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>);

/// One window of the shell and the steps that open and close one dialog in it.
pub(crate) struct EnterProbe<'a> {
    pub(crate) platform: &'a Rc<HeadlessPlatform>,
    pub(crate) app: &'a ApplicationHandle,
    pub(crate) handle: &'a WindowHandle<DesktopShellView>,
    pub(crate) window: &'a HeadlessWindow,
    /// The snapshot ID of the card of the dialog.
    pub(crate) card: &'a str,
    /// The snapshot ID of the title when the probe requires ink in that exact region.
    pub(crate) title: Option<&'a str>,
    pub(crate) open: &'a ShellStep,
    pub(crate) close: &'a ShellStep,
}

struct Frame {
    image: image::RgbaImage,
    card: SnapshotRect,
    /// The scale of the primitive that paints the card, against the card bounds.
    card_scale: Option<f32>,
    /// The bounds of the texts inside the card.
    texts: Vec<SnapshotRect>,
}

impl EnterProbe<'_> {
    fn step(&self, f: &ShellStep) {
        self.app.update(|cx| {
            self.handle
                .update(cx, |shell, window, cx| {
                    f(shell, window, cx);
                    cx.notify();
                })
                .expect("desktop window")
        });
        self.platform.run_until_parked();
        self.draw();
    }

    fn draw(&self) {
        self.app.update(App::refresh_windows);
        self.window.request_frame();
    }

    fn advance(&self, ms: u64) {
        self.platform.advance_clock(Duration::from_millis(ms));
        self.draw();
    }

    fn set_policy(&self, policy: MotionPolicy) {
        self.app.update(|cx| set_desktop_motion_policy(cx, policy));
        self.platform.run_until_parked();
        self.draw();
    }

    fn image(&self) -> image::RgbaImage {
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.render_to_image().expect("render"))
                .expect("desktop window")
        })
    }

    fn frame(&self, stage: &str) -> Frame {
        let image = self.image();
        let (card, card_scale, texts) = self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| {
                    let snapshot = window.frame_snapshot();
                    let card = snapshot
                        .elements
                        .get(self.card)
                        .unwrap_or_else(|| panic!("{stage}: no `{}`", self.card))
                        .bounds;
                    let scale = card_scale(window, card);
                    let texts = if let Some(id) = self.title {
                        let title = snapshot
                            .elements
                            .get(id)
                            .unwrap_or_else(|| panic!("{stage}: no title node `{id}`"))
                            .bounds;
                        let scale = scale.unwrap_or(1.0);
                        let cx = card.x + card.width * 0.5;
                        let cy = card.center_y();
                        vec![SnapshotRect::new(
                            cx + (title.x - cx) * scale,
                            cy + (title.y - cy) * scale,
                            title.width * scale,
                            title.height * scale,
                        )]
                    } else {
                        snapshot
                            .elements
                            .values()
                            .filter(|node| {
                                node.text.as_deref().is_some_and(|t| !t.trim().is_empty())
                            })
                            .map(|node| node.bounds)
                            .filter(|b| {
                                b.width >= 8.0
                                    && b.height >= 8.0
                                    && b.x >= card.x
                                    && b.y >= card.y
                                    && b.right() <= card.right()
                                    && b.bottom() <= card.bottom()
                            })
                            .collect()
                    };
                    (card, scale, texts)
                })
                .expect("desktop window")
        });
        Frame {
            image,
            card,
            card_scale,
            texts,
        }
    }

    /// Open the dialog under `LIVE` and check its frames against the `0.27.5` curve. Then open
    /// it again under `REDUCED` and `INSTANT`, which show the last frame at once.
    pub(crate) fn check(&self, label: &str) {
        self.set_policy(MotionPolicy::LIVE);
        let closed = self.image();
        let probe = mask_probe(&closed);
        self.step(self.open);
        let mut frames = Vec::new();
        let mut at = 0;
        for ms in ENTER_FRAMES_MS {
            self.advance(ms - at);
            at = ms;
            frames.push((ms, self.frame(&format!("{label} {ms} ms"))));
        }
        let settled = &frames.last().expect("settled frame").1.image;
        let from = closed.get_pixel(probe.0, probe.1).0;
        let to = settled.get_pixel(probe.0, probe.1).0;
        assert!(
            (0..3).any(|channel| from[channel].saturating_sub(to[channel]) > 3),
            "{label}: the backdrop must darken the sample from {from:?} to {to:?}"
        );
        for (ms, frame) in &frames {
            let stage = format!("{label} {ms} ms");
            let eased = |preset: MotionPreset| {
                preset
                    .curve
                    .sample(*ms as f64 / f64::from(preset.duration_ms)) as f32
            };
            let (mask, card) = (eased(MASK_FADE), eased(MODAL_FADE_SCALE));
            for channel in 0..3 {
                let (from, to) = (f32::from(from[channel]), f32::from(to[channel]));
                let got = f32::from(frame.image.get_pixel(probe.0, probe.1).0[channel]);
                let want = from + (to - from) * mask;
                assert!(
                    (got - want).abs() <= 3.0,
                    "{stage}: the backdrop channel {channel} is {got}, the curve gives {want}"
                );
            }
            if *ms == 0 {
                continue;
            }
            let scale = frame
                .card_scale
                .unwrap_or_else(|| panic!("{stage}: no primitive paints the card"));
            let want = 0.96 + 0.04 * card;
            assert!(
                (scale - want).abs() <= 0.002,
                "{stage}: the card scale is {scale}, the curve gives {want}"
            );
            // A card that names no text in the snapshot shows its ink within its own bounds.
            let ink = if frame.texts.is_empty() {
                ink_span(&frame.image, frame.card)
            } else {
                frame
                    .texts
                    .iter()
                    .map(|text| ink_span(&frame.image, *text))
                    .max()
                    .unwrap_or(0)
            };
            assert!(
                ink > 12,
                "{stage}: no text ink in `{}`",
                self.title.unwrap_or(self.card)
            );
        }
        strip::save(label, &frames);

        self.step(self.close);
        for policy in [MotionPolicy::REDUCED, MotionPolicy::INSTANT] {
            self.set_policy(policy);
            self.step(self.open);
            assert!(
                self.image() == *settled,
                "{label}: {policy:?} must show the settled frame at once"
            );
            self.step(self.close);
        }
    }
}

/// A point of the backdrop far from every card: the bottom start corner of the window.
fn mask_probe(image: &image::RgbaImage) -> (u32, u32) {
    (2, image.height() - 3)
}

/// The scale that paints `card`: the transform of the primitives centered on it, or, when the
/// renderer baked the transform into a layer sprite, the size of that sprite against the card.
fn card_scale(window: &Window, card: SnapshotRect) -> Option<f32> {
    let scene = window.rendered_scene();
    let center = (card.x + card.width / 2.0, card.y + card.height / 2.0);
    let centered = scene
        .quads
        .iter()
        .map(|quad| (quad.bounds, quad.transformation))
        .chain(
            scene
                .polychrome_sprites
                .iter()
                .map(|sprite| (sprite.bounds, sprite.transformation)),
        )
        .filter(|(bounds, _)| {
            let (x, y) = (
                bounds.origin.x.as_f32() + bounds.size.width.as_f32() / 2.0,
                bounds.origin.y.as_f32() + bounds.size.height.as_f32() / 2.0,
            );
            (x - center.0).abs() <= 1.5 && (y - center.1).abs() <= 1.5
        })
        .collect::<Vec<_>>();
    let transformed = centered
        .iter()
        .map(|(_, transform)| transform.rotation_scale[0][0])
        .find(|scale| (scale - 1.0).abs() > 1e-4);
    transformed.or_else(|| {
        centered
            .iter()
            .filter_map(|(bounds, _)| {
                let x = bounds.size.width.as_f32() / card.width;
                let y = bounds.size.height.as_f32() / card.height;
                ((x - y).abs() <= 0.002 && x <= 1.001).then_some(x)
            })
            .max_by(|a, b| a.total_cmp(b))
    })
}

/// The spread of the brightest channel in `rect`, which text ink makes wide.
fn ink_span(image: &image::RgbaImage, rect: SnapshotRect) -> u8 {
    let x0 = (rect.x.max(0.0) as u32).min(image.width());
    let y0 = (rect.y.max(0.0) as u32).min(image.height());
    let x1 = (rect.right().max(0.0) as u32).min(image.width());
    let y1 = (rect.bottom().max(0.0) as u32).min(image.height());
    let (mut low, mut high) = (u8::MAX, 0);
    for y in y0..y1 {
        for x in x0..x1 {
            let p = image.get_pixel(x, y).0;
            let luma = p[0].max(p[1]).max(p[2]);
            low = low.min(luma);
            high = high.max(luma);
        }
    }
    high.saturating_sub(low)
}

mod strip {
    use super::Frame;

    /// Write the frames side by side, cut to the card and a margin, into the directory that
    /// `DESKTOP_MOTION_STRIPS` names.
    pub(super) fn save(label: &str, frames: &[(u64, Frame)]) {
        let Some(dir) = std::env::var_os("DESKTOP_MOTION_STRIPS") else {
            return;
        };
        let card = frames.last().expect("settled frame").1.card;
        let image = &frames[0].1.image;
        let margin = 24.0;
        let x0 = (card.x - margin).max(0.0) as u32;
        let y0 = (card.y - margin).max(0.0) as u32;
        let w = ((card.width + margin * 2.0) as u32).min(image.width() - x0);
        let h = ((card.height + margin * 2.0) as u32).min(image.height() - y0);
        let mut out = image::RgbaImage::new(w * frames.len() as u32, h);
        for (index, (_, frame)) in frames.iter().enumerate() {
            let tile = image::imageops::crop_imm(&frame.image, x0, y0, w, h).to_image();
            image::imageops::replace(&mut out, &tile, i64::from(w) * index as i64, 0);
        }
        let path = std::path::Path::new(&dir).join(format!("{label}-enter.png"));
        out.save(&path).expect("save strip");
    }
}

mod tests {
    use affine_client::{history::HistoryPreviewSession, remote::InviteToken};
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui_tokens::ThemeMode;

    use super::EnterProbe;
    use crate::{
        DesktopAppState, DesktopShellView, cloud::CloudDialog, cloud::HistoryModalState,
        editor_host::tests::open_test_shell,
    };

    fn origin() -> CanonicalOrigin {
        CanonicalOrigin::parse("https://example.com").expect("origin")
    }

    fn history(shell: &DesktopShellView) -> HistoryModalState {
        let workspace = shell.state.store.active_workspace().id.clone();
        HistoryModalState {
            scope: AccountScope {
                origin: origin(),
                user_id: "lin".into(),
            },
            workspace_id: "remote-ws".into(),
            shell_workspace_id: workspace,
            doc_id: "doc-sync".into(),
            doc_title: "Sync".into(),
            entries: Vec::new(),
            has_more: false,
            selected_idx: None,
            pending_select_idx: None,
            preview_session: HistoryPreviewSession::default(),
            selected_snapshot: None,
            loading_list: false,
            loading_snapshot: false,
            restoring: false,
            confirm_restore: false,
            error: None,
            generation: 1,
        }
    }

    #[test]
    fn shell_dialogs_enter_on_the_modal_curve_and_show_at_once_without_motion() {
        type Step =
            Box<dyn Fn(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>)>;
        let cases: [(&str, &str, Step, Step); 5] = [
            (
                "settings",
                "desktop.settings.modal",
                Box::new(|shell, window, cx| shell.open_settings(window, cx)),
                Box::new(|shell, window, cx| shell.dismiss_modal(window, cx)),
            ),
            (
                "import",
                "desktop.header.import",
                Box::new(|shell, window, cx| shell.show_doc_import(window, cx)),
                Box::new(|shell, window, cx| shell.close_header_overlay(window, cx)),
            ),
            (
                "collection-editor",
                "desktop.collection_editor",
                Box::new(|shell, _, _| {
                    assert!(
                        shell
                            .state
                            .open_collection_editor("col-rust-core", Some(false))
                    );
                }),
                Box::new(|shell, _, _| shell.state.collection_editor = None),
            ),
            (
                "cloud",
                "desktop.shell.cloud_dialog",
                Box::new(|shell, _, _| shell.cloud.dialog = Some(CloudDialog::AddServer)),
                Box::new(|shell, _, _| shell.cloud.dialog = None),
            ),
            (
                "invite",
                "desktop.invite.modal",
                Box::new(|shell, _, cx| {
                    shell.open_invite(origin(), InviteToken::new("invite"), cx)
                }),
                Box::new(|shell, _, cx| shell.close_invite_modal(cx)),
            ),
        ];
        for (label, card, open, close) in &cases {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            EnterProbe {
                platform: &platform,
                app: &app,
                handle: &handle,
                window: &window,
                card,
                title: None,
                open: open.as_ref(),
                close: close.as_ref(),
            }
            .check(label);
        }
    }

    #[test]
    fn history_enters_on_the_modal_curve_and_shows_at_once_without_motion() {
        use std::sync::{Arc, Mutex};

        use crate::{StoredWorkspaces, cloud::CloudBinding, doc_store::PendingUpdates};

        let (state, mut sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-10",
            1_765_000_000_000,
        )
        .expect("local state");
        let workspace = state.store.active_workspace().id.clone();
        let index = sessions
            .iter()
            .position(|(id, _)| id == &workspace)
            .expect("workspace session");
        let (_, session) = sessions.swap_remove(index);
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let scope = history(shell).scope;
                    shell.cloud.active_scope = Some(scope.clone());
                    shell.cloud.binding = Some(CloudBinding {
                        scope,
                        remote_id: "remote-ws".into(),
                        shell_id: workspace,
                        session: Arc::new(Mutex::new(session)),
                        editor_updates: PendingUpdates::default(),
                        doc_id: None,
                        collaborators: Vec::new(),
                    });
                })
                .expect("bind the cloud workspace")
        });
        EnterProbe {
            platform: &platform,
            app: &app,
            handle: &handle,
            window: &window,
            card: "desktop.history.modal",
            title: None,
            open: &|shell, _, _| shell.collab.history = Some(history(shell)),
            close: &|shell, _, cx| shell.close_doc_history(cx),
        }
        .check("history");
    }
}
