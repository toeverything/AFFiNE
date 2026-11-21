//! Look, geometry, and hit targets of the embedded audio player card. The expected values are
//! those that Chrome computes for the `0.27.5` `AudioPlayer` with a 752 px card.

use std::{collections::BTreeSet, sync::Arc};

use blocksuite_playground_doc::schema::BlockSpec;
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, Hsla, Rgba, WindowBounds,
    WindowOptions, point, px, size,
};

use crate::{
    DocState, FormFactor, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
    PlaygroundView,
    block_flow::{AttachmentAudioControls, AudioMetadata, AudioProbeResult, FlowRect},
    overlays::{
        AudioOverlayAction, MockAudioPlaybackHost, OverlayEvent,
        tests_audio_block::{AudioHostGuard, AudioSession, audio_doc},
    },
    test_scene::{has_quad_fill, logical_rect, snapshot_rect as rect, with_scene},
};

const CARD: &str = "page.block.b-audio.attachment_card";
const PLAY: &str = "page.block.b-audio.audio_play";
const RATE: &str = "page.block.b-audio.audio_rate";
const WAVEFORM: &str = "page.block.b-audio.audio_waveform";
const RELOAD: &str = "page.block.b-audio.audio_reload";
const THEMES: [PlaygroundTheme; 2] = [PlaygroundTheme::Light, PlaygroundTheme::Dark];
const ERROR: &str = "Unsupported or corrupted audio";
const RED: [u8; 3] = [237, 63, 63];
const BLUE: [u8; 3] = [30, 150, 235];

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Idle,
    Playing,
    Loading,
    Failed,
}

fn host(state: State) -> Arc<MockAudioPlaybackHost> {
    let host = MockAudioPlaybackHost::new();
    host.set_probe(
        "blob-audio-1",
        match state {
            State::Loading => AudioProbeResult::Pending,
            State::Failed => AudioProbeResult::Failed(ERROR.into()),
            State::Idle | State::Playing => AudioProbeResult::Ready(AudioMetadata {
                duration_secs: 42.0,
                waveform: Arc::from(vec![0.5; 1000]),
            }),
        },
    );
    host
}

fn open(
    doc: DocState,
    theme: PlaygroundTheme,
    form_factor: FormFactor,
    width: u32,
) -> AudioSession {
    let platform = HeadlessPlatform::new(width, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let options = PlaygroundOptions {
        theme,
        form_factor,
        ..Default::default()
    };
    let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(width as f32), px(800.0)));
    let window = app
        .update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| cx.new(|cx| PlaygroundView::with_options(options, cx)),
            )
        })
        .unwrap();
    let headless = platform.windows().into_iter().next().unwrap();
    let session = AudioSession {
        app,
        window,
        headless,
        platform,
    };
    session.view(|v, cx| v.set_document(doc, cx));
    session.draw();
    session
}

fn set_rate(session: &AudioSession, rate: f32) {
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".into(),
        action: AudioOverlayAction::SetRate(rate),
    });
}

fn controls(session: &AudioSession) -> AttachmentAudioControls {
    session.view(|v, _| {
        let layout = &v.layout.as_ref().expect("layout").1;
        *layout
            .block("b-audio")
            .unwrap()
            .body
            .audio_controls()
            .unwrap()
    })
}

/// Color with its alpha in percent.
fn rgba(color: Hsla) -> ([u8; 3], u8) {
    let c = Rgba::from(color);
    (
        [c.r, c.g, c.b].map(|v| (v * 255.0).round() as u8),
        (c.a * 100.0).round() as u8,
    )
}

/// Bounds and colors of the glyphs and icons whose center lies in `area`.
fn ink(session: &AudioSession, area: FlowRect) -> (FlowRect, BTreeSet<([u8; 3], u8)>) {
    with_scene(&session.app, session.window, |scene, scale| {
        let mut colors = BTreeSet::new();
        let mut edges = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for sprite in &scene.monochrome_sprites {
            let b = logical_rect(&sprite.bounds, scale);
            let (x, y) = (b.x + b.w * 0.5, b.y + b.h * 0.5);
            if x >= area.x && x <= area.right() && y >= area.y && y <= area.bottom() {
                colors.insert(rgba(sprite.color));
                edges = [
                    edges[0].min(b.x),
                    edges[1].min(b.y),
                    edges[2].max(b.right()),
                    edges[3].max(b.bottom()),
                ];
            }
        }
        let [x, y, right, bottom] = edges;
        (FlowRect::new(x, y, right - x, bottom - y), colors)
    })
}

/// Whether a quad at `rect` has the fill `fill`.
fn has_fill(session: &AudioSession, rect: FlowRect, fill: Hsla) -> bool {
    has_quad_fill(&session.app, session.window, rect, fill, 1.0)
}

fn gray(v: u8) -> [u8; 3] {
    [v; 3]
}

#[test]
fn audio_card_matches_js_rects_and_token_colors_in_every_state() {
    for theme in THEMES {
        // The values that `var(--affine-v2-…)` resolves to in Chrome.
        let (primary, secondary, icon) = match theme {
            PlaygroundTheme::Light => (20, 122, 122),
            PlaygroundTheme::Dark => (230, 146, 243),
        };
        for state in [State::Idle, State::Playing, State::Loading, State::Failed] {
            let label = format!("{theme:?} {state:?}");
            let _guard = AudioHostGuard::with(host(state));
            let session = open(audio_doc(true, false), theme, FormFactor::Desktop, 1280);
            if state == State::Playing {
                session.overlay(OverlayEvent::Audio {
                    block_id: "b-audio".into(),
                    action: AudioOverlayAction::TogglePlay,
                });
            }
            let frame = session.draw();
            let card = rect(&frame, CARD);
            assert_eq!((card.w, card.h), (752.0, 122.0), "{label}: card");
            let at = |x, y, w, h| FlowRect::new(card.x + x, card.y + y, w, h);
            let c = controls(&session);
            assert_eq!(
                c.play_btn,
                FlowRect::new(699.0, 13.0, 40.0, 40.0),
                "{label}"
            );
            assert_eq!(
                c.waveform_rect,
                FlowRect::new(69.0, 77.0, 614.0, 32.0),
                "{label}"
            );
            assert_eq!(
                c.left_time_rect,
                FlowRect::new(13.0, 77.0, 48.0, 32.0),
                "{label}"
            );
            assert_eq!(
                c.right_time_rect,
                FlowRect::new(691.0, 77.0, 48.0, 32.0),
                "{label}"
            );
            assert_eq!(
                (
                    c.description_rect.x,
                    c.description_rect.y,
                    c.description_rect.h
                ),
                (13.0, 41.0, 24.0),
                "{label}"
            );

            let colors = |area| ink(&session, area).1;
            let only = |rgb: [u8; 3]| BTreeSet::from([(rgb, 100)]);
            assert_eq!(
                colors(at(13.0, 17.0, 16.0, 16.0)),
                only(gray(primary)),
                "{label}: voice icon"
            );
            assert_eq!(
                colors(at(37.0, 13.0, 400.0, 24.0)),
                only(gray(primary)),
                "{label}: name"
            );
            assert_eq!(
                colors(at(650.0, 19.0, 41.0, 28.0)),
                only(gray(secondary)),
                "{label}: rate"
            );
            for x in [13.0, 691.0] {
                assert_eq!(
                    colors(at(x, 77.0, 48.0, 32.0)),
                    only(gray(secondary)),
                    "{label}: time"
                );
            }
            let description = if state == State::Failed {
                BTreeSet::from([(RED, 100), (BLUE, 100)])
            } else {
                only(gray(secondary))
            };
            assert_eq!(
                colors(at(13.0, 41.0, 600.0, 24.0)),
                description,
                "{label}: description"
            );

            // The glyph keeps its full color in every state, as in JS.
            let play = at(699.0, 13.0, 40.0, 40.0);
            let token = |name| theme.css_var(name).expect(name);
            assert!(
                has_fill(
                    &session,
                    play,
                    token("--affine-v2-layer-background-secondary")
                ),
                "{label}: play fill"
            );
            let glyph = token("--affine-v2-icon-primary");
            assert_eq!(rgba(glyph), (gray(icon), 100), "{label}");
            if state == State::Playing {
                for x in [713.4, 721.6] {
                    assert!(
                        has_fill(&session, at(x, 25.3, 3.1, 15.4), glyph),
                        "{label}: bar at {x}"
                    );
                }
            } else {
                assert_eq!(colors(play), only(gray(icon)), "{label}: play");
            }
            let skeleton = token("--affine-placeholder-color").opacity(0.3);
            assert_eq!(
                has_fill(&session, at(69.0, 84.0, 614.0, 18.0), skeleton),
                matches!(state, State::Loading | State::Failed),
                "{label}: loader"
            );
        }
    }
}

#[test]
fn audio_rate_button_fits_its_label_and_fills_under_the_pointer() {
    for (direction, theme) in [
        (ui::Direction::Ltr, PlaygroundTheme::Light),
        (ui::Direction::Rtl, PlaygroundTheme::Dark),
    ] {
        let _guard = AudioHostGuard::with(host(State::Idle));
        let session = open(audio_doc(true, false), theme, FormFactor::Desktop, 1280);
        session.app.update(|cx| {
            session
                .window
                .update(cx, |_, w, cx| {
                    w.set_root_layout_direction(direction);
                    cx.notify();
                })
                .expect("window");
        });
        // Widths of the button in Chrome: 12 px on both sides of the label.
        for (rate, width) in [(1.0, 36.31), (1.75, 53.25)] {
            set_rate(&session, rate);
            let frame = session.draw();
            let (play, button) = (rect(&frame, PLAY), rect(&frame, RATE));
            let label = format!("{direction:?} {rate}");
            assert!(
                (button.w - width).abs() < 0.6,
                "{label}: width {}",
                button.w
            );
            assert_eq!((button.y - play.y, button.h), (6.0, 28.0), "{label}");
            let gap = match direction {
                ui::Direction::Ltr => play.x - button.right(),
                ui::Direction::Rtl => button.x - play.right(),
            };
            assert!((gap - 8.0).abs() < 0.01, "{label}: gap {gap}");
            let text = ink(&session, button).0;
            let (start, end) = (text.x - button.x, button.right() - text.right());
            assert!(
                (start - end).abs() <= 2.0,
                "{label}: label off center {start} {end}"
            );

            let hover = theme
                .css_var("--affine-v2-layer-background-hoverOverlay")
                .unwrap();
            assert!(!has_fill(&session, button, hover), "{label}: fill at rest");
            for (position, filled) in [
                (point(px(button.x + 5.0), px(button.y + 5.0)), true),
                (point(px(play.x + 20.0), px(play.y + 20.0)), false),
            ] {
                session
                    .headless
                    .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                        position,
                        pressed_button: None,
                        modifiers: ui::Modifiers::default(),
                    }));
                session.draw();
                assert_eq!(has_fill(&session, button, hover), filled, "{label}: hover");
            }
        }
    }
}

#[test]
fn audio_reload_follows_the_error_and_a_wrapped_error_stays_above_the_waveform() {
    for (form_factor, width, wraps) in [
        (FormFactor::Desktop, 1280, false),
        (FormFactor::Phone, 390, true),
    ] {
        let _guard = AudioHostGuard::with(host(State::Failed));
        let session = open(
            audio_doc(true, false),
            PlaygroundTheme::Light,
            form_factor,
            width,
        );
        let frame = session.draw();
        let card = rect(&frame, CARD);
        let c = controls(&session);
        let row = c.description_rect.translated(card.x, card.y);
        let reload = rect(&frame, RELOAD);
        let reload_x = reload.x + (reload.w - c.reload_width) * 0.5;
        // The frame snapshot holds bounds on the pixel grid.
        assert!(
            reload_x + c.reload_width <= row.right() + 1.0,
            "{form_factor:?}: {reload:?} {row:?}"
        );
        let error = ink(
            &session,
            FlowRect::new(row.x, row.y, reload_x - row.x, 36.0),
        )
        .0;
        assert_eq!(error.h > 20.0, wraps, "{form_factor:?}: {error:?}");
        assert!(
            error.bottom() <= card.y + c.waveform_rect.y,
            "{form_factor:?}: {error:?}"
        );
        if !wraps {
            // The bounds of a glyph hold up to 2 px of padding around its ink.
            let gap = reload_x - error.right();
            assert!((5.5..=8.5).contains(&gap), "{form_factor:?}: gap {gap}");
        }
    }
}

#[test]
fn audio_failed_without_reload_uses_full_description_width() {
    let _guard = AudioHostGuard::with(host(State::Loading));
    let mut doc = audio_doc(true, false);
    doc.blobs = Default::default();
    let session = open(doc, PlaygroundTheme::Light, FormFactor::Phone, 320);
    session.view(|v, cx| {
        v.audio
            .on_blob_changed("blob-audio-1", super::AudioHostBlobStatus::Missing);
        cx.notify();
    });
    let frame = session.draw();
    assert!(
        frame.elements.get(RELOAD).is_none(),
        "reload hit target must be absent when can_reload is false"
    );
    let card = rect(&frame, CARD);
    let c = controls(&session);
    let row = c.description_rect.translated(card.x, card.y);
    let (error, colors) = ink(&session, FlowRect::new(row.x, row.y, row.w, 36.0));
    assert_eq!(colors, BTreeSet::from([(RED, 100)]));
    assert!(
        error.h < 20.0,
        "without a reload button, the error fits on one line across the full description width: {error:?} row={row:?}"
    );
}

#[test]
fn audio_hit_targets_follow_the_card_and_reach_44_px_on_touch() {
    for (form_factor, width) in [(FormFactor::Desktop, 1280), (FormFactor::Phone, 390)] {
        let _guard = AudioHostGuard::with(host(State::Idle));
        let session = open(
            audio_doc(true, false),
            PlaygroundTheme::Light,
            form_factor,
            width,
        );
        let frame = session.draw();
        let card = rect(&frame, CARD);
        assert_eq!(card.h, 122.0, "{form_factor:?}: selection box");
        let c = controls(&session);
        for (id, control) in [
            (PLAY, c.play_btn),
            (RATE, c.rate_btn(1.0)),
            (WAVEFORM, c.waveform_rect),
        ] {
            let (hit, control) = (rect(&frame, id), control.translated(card.x, card.y));
            let grow = |side: f32| match form_factor {
                FormFactor::Desktop => side,
                _ => side.max(44.0),
            };
            assert!((hit.w - grow(control.w)).abs() <= 1.0, "{id}: {hit:?}");
            assert!((hit.h - grow(control.h)).abs() <= 1.0, "{id}: {hit:?}");
            let center = |r: FlowRect| (r.x + r.w * 0.5, r.y + r.h * 0.5);
            let ((x, y), (cx, cy)) = (center(hit), center(control));
            // The frame snapshot holds bounds on the pixel grid.
            assert!(
                (x - cx).abs() <= 0.5 && (y - cy).abs() <= 0.5,
                "{id}: {hit:?}"
            );
        }
        assert!(
            rect(&frame, RATE).right() <= rect(&frame, PLAY).x,
            "{form_factor:?}"
        );
    }
}

#[test]
fn audio_card_on_the_canvas_shows_whole_and_keeps_the_stored_size() {
    // The default frames of JS, a frame with the former height, and a card wider than the
    // greatest waveform.
    for (frame, height) in [
        ([0.0, 0.0, 752.0, 80.0], 122.0),
        ([0.0, 0.0, 752.0, 112.0], 122.0),
        ([0.0, 0.0, 752.0, 132.0], 132.0),
        ([0.0, 0.0, 2400.0, 122.0], 122.0),
    ] {
        let mut doc = audio_doc(true, false);
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        let surface = page.ensure_surface_block(20).expect("surface");
        let spec = BlockSpec::Attachment {
            name: "sample.mp3".into(),
            size: 93_286,
            mime_type: "audio/mpeg".into(),
            source_id: "blob-audio-1".into(),
            caption: String::new(),
            embed: true,
        };
        page.add_block("canvas-audio", spec, Some(&surface), None, 21)
            .expect("audio");
        page.set_block_xywh("canvas-audio", frame, 22)
            .expect("xywh");
        let _guard = AudioHostGuard::with(host(State::Idle));
        let session = open(doc, PlaygroundTheme::Light, FormFactor::Desktop, 1280);
        let stored = |session: &AudioSession| {
            session.view(|v, _| {
                let page = v.page_snapshot().expect("page");
                let xywh = page.block("canvas-audio").unwrap().props["prop:xywh"].clone();
                (xywh, v.doc_revision(), v.local_commits())
            })
        };
        let before = stored(&session);
        session.view(|v, cx| v.set_mode_immediate(PlaygroundMode::Edgeless, cx));
        session.draw();
        session.draw();
        assert_eq!(stored(&session), before, "{frame:?}: the document changed");
        let (painted, c) = session.view(|v, _| {
            let items = &v.edgeless.authoring.painted_items;
            let item = items.iter().find(|i| i.id == "canvas-audio").expect("item");
            let layout = v
                .edgeless
                .cached_surface_block_layout("canvas-audio")
                .unwrap();
            (item.rect, *layout.blocks[0].body.audio_controls().unwrap())
        });
        assert_eq!(
            (painted.w, painted.h),
            (frame[2] as f32, height),
            "{frame:?}"
        );
        let waveform = (frame[2] as f32 - 138.0).min(2000.0);
        assert_eq!(c.waveform_rect.w, waveform, "{frame:?}");
        assert_eq!(
            c.right_time_rect.x,
            c.waveform_rect.right() + 8.0,
            "{frame:?}"
        );
    }
}
