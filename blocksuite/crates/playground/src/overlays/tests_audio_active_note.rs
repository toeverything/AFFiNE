//! Active Note and narrow-card audio touch hit-testing, low-zoom disjoint geometry,
//! RTL directionality, and failed-state Reload layout regression tests.

use std::{collections::BTreeSet, sync::Arc};

use blocksuite_editor::{
    block_flow::{AudioMetadata, AudioPlaybackHost, AudioProbeResult, FlowRect},
    i18n::Locale,
};
use blocksuite_playground_doc::schema::BlockSpec;
use ui::{
    AppContext as _, Application, Bounds, Direction, HeadlessPlatform, Hsla, Rgba, WindowBounds,
    WindowOptions, point, px, size,
};

use crate::{
    DocState, FormFactor, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
    PlaygroundView,
    overlays::{
        MockAudioPlaybackHost,
        tests_audio_block::{AudioHostGuard, AudioSession, audio_doc},
    },
    test_scene::{logical_rect, snapshot_rect as rect, with_scene},
};

const PLAY: &str = "page.block.b-audio.audio_play";
const RATE: &str = "page.block.b-audio.audio_rate";
const WAVEFORM: &str = "page.block.b-audio.audio_waveform";
const RELOAD: &str = "page.block.b-audio.audio_reload";
const CARD: &str = "page.block.b-audio.attachment_card";
const ERROR_TEXT: &str = "Unsupported or corrupted audio stream in this narrow card";
const RED: [u8; 3] = [237, 63, 63];

fn rects_overlap(a: FlowRect, b: FlowRect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

fn rgba(color: Hsla) -> ([u8; 3], u8) {
    let c = Rgba::from(color);
    (
        [c.r, c.g, c.b].map(|v| (v * 255.0).round() as u8),
        (c.a * 100.0).round() as u8,
    )
}

fn ink_of_color(session: &AudioSession, area: FlowRect, rgb: [u8; 3]) -> Option<FlowRect> {
    with_scene(&session.app, session.window, |scene, scale| {
        let mut edges = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        let mut found = false;
        for sprite in &scene.monochrome_sprites {
            if rgba(sprite.color) != (rgb, 100) {
                continue;
            }
            let b = logical_rect(&sprite.bounds, scale);
            let (x, y) = (b.x + b.w * 0.5, b.y + b.h * 0.5);
            if x >= area.x && x <= area.right() && y >= area.y && y <= area.bottom() {
                found = true;
                edges = [
                    edges[0].min(b.x),
                    edges[1].min(b.y),
                    edges[2].max(b.right()),
                    edges[3].max(b.bottom()),
                ];
            }
        }
        found.then(|| FlowRect::new(edges[0], edges[1], edges[2] - edges[0], edges[3] - edges[1]))
    })
}

fn open_session(
    doc: DocState,
    theme: PlaygroundTheme,
    form_factor: FormFactor,
    width: u32,
    height: u32,
    locale: Locale,
    direction: Direction,
) -> AudioSession {
    let platform = HeadlessPlatform::new(width, height, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let options = PlaygroundOptions {
        theme,
        form_factor,
        locale,
        hide_chrome: true,
        ..Default::default()
    };
    let bounds = Bounds::new(
        point(px(0.0), px(0.0)),
        size(px(width as f32), px(height as f32)),
    );
    let window = app
        .update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |w, cx| {
                    w.set_root_layout_direction(direction);
                    cx.new(|cx| PlaygroundView::with_options(options, cx))
                },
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

fn enter_active_note(session: &AudioSession, note_id: &str, pan_x: f32, pan_y: f32, zoom: f32) {
    session.view(|v, cx| {
        v.set_mode_immediate(PlaygroundMode::Edgeless, cx);
        v.edgeless.camera.pan_x = pan_x;
        v.edgeless.camera.pan_y = pan_y;
        v.edgeless.camera.zoom = zoom;
        v.edgeless.authoring.inline_edit =
            Some(crate::edgeless::EdgelessInlineEdit::SpatialBlock {
                block_id: note_id.into(),
                is_note: true,
                created_new: false,
            });
        cx.notify();
    });
    session.draw();
    session.draw();
}

fn click_window_point(session: &AudioSession, x: f32, y: f32) {
    let pos = point(px(x), px(y));
    session
        .headless
        .dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
            position: pos,
            button: ui::MouseButton::Left,
            click_count: 1,
            modifiers: ui::Modifiers::default(),
            first_mouse: false,
        }));
    session
        .headless
        .dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
            position: pos,
            button: ui::MouseButton::Left,
            click_count: 1,
            modifiers: ui::Modifiers::default(),
        }));
    session.draw();
}

#[test]
fn active_note_waveform_first_click_respects_nonzero_pane_origin() {
    struct OffsetHost {
        pane_origin: (f32, f32),
        pane_size: (f32, f32),
        editor: ui::Entity<PlaygroundView>,
    }
    impl ui::Render for OffsetHost {
        fn render(
            &mut self,
            _: &mut ui::Window,
            _: &mut ui::Context<Self>,
        ) -> impl ui::IntoElement {
            use ui::{ParentElement, Styled, div};
            div().relative().size_full().child(
                div()
                    .absolute()
                    .left(px(self.pane_origin.0))
                    .top(px(self.pane_origin.1))
                    .w(px(self.pane_size.0))
                    .h(px(self.pane_size.1))
                    .child(self.editor.clone()),
            )
        }
    }

    let mock = MockAudioPlaybackHost::new();
    mock.set_probe(
        "blob-audio-1",
        AudioProbeResult::Ready(AudioMetadata {
            duration_secs: 42.0,
            waveform: Arc::from(vec![0.5; 1000]),
        }),
    );
    let _guard = AudioHostGuard::with(mock.clone());
    let mut doc = audio_doc(true, false);
    doc.workspace
        .ensure_page(HOME_PAGE_ID)
        .expect("page")
        .set_block_xywh("p-note", [0.0, 0.0, 520.0, 160.0], 20)
        .expect("xywh");
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let pane_origin = (160.0_f32, 40.0_f32);
    let pane_size = (960.0_f32, 720.0_f32);
    let editor_slot: std::rc::Rc<std::cell::RefCell<Option<ui::Entity<PlaygroundView>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let slot_clone = editor_slot.clone();
    let win = app
        .update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    let editor = cx.new(|cx| {
                        PlaygroundView::with_options(
                            PlaygroundOptions {
                                theme: PlaygroundTheme::Light,
                                form_factor: FormFactor::Desktop,
                                hide_chrome: true,
                                ..Default::default()
                            },
                            cx,
                        )
                    });
                    *slot_clone.borrow_mut() = Some(editor.clone());
                    cx.new(|_| OffsetHost {
                        pane_origin,
                        pane_size,
                        editor,
                    })
                },
            )
        })
        .unwrap();
    let headless = platform.windows().into_iter().next().unwrap();
    let editor = editor_slot.borrow().clone().unwrap();
    let draw = || {
        headless.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            let _ = win.update(cx, |_, w, _| w.render_to_image());
        });
        platform.run_until_parked();
    };
    app.update(|cx| {
        editor.update(cx, |v, cx| {
            v.set_document(doc, cx);
            v.set_mode_immediate(PlaygroundMode::Edgeless, cx);
        });
    });
    draw();
    app.update(|cx| {
        editor.update(cx, |v, cx| {
            v.edgeless.authoring.inline_edit =
                Some(crate::edgeless::EdgelessInlineEdit::SpatialBlock {
                    block_id: "p-note".into(),
                    is_note: true,
                    created_new: false,
                });
            cx.notify();
        });
    });
    draw();
    let (mid_x, mid_y) = app.update(|cx| {
        let v = editor.read(cx);
        assert!(
            (f32::from(v.pane_origin().x) - pane_origin.0).abs() <= 1.0,
            "expected non-zero pane_origin.x={}, got {:?}",
            pane_origin.0,
            v.pane_origin()
        );
        let (_, layout, Some(t)) = v.active_overlay_target().expect("target") else {
            panic!("missing active note transform");
        };
        let blk = layout.block("b-audio").expect("audio block");
        let c = blk.body.audio_controls().expect("audio controls");
        let s = t.rect_to_screen(&c.waveform_rect.translated(blk.x, blk.y));
        (s.x + s.w * 0.5, s.y + s.h * 0.5)
    });
    headless.dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
        position: point(px(mid_x), px(mid_y)),
        button: ui::MouseButton::Left,
        click_count: 1,
        modifiers: ui::Modifiers::default(),
        first_mouse: false,
    }));
    draw();
    let key = app.update(|cx| editor.read(cx).audio.active_key("b-audio").unwrap());
    let pos = mock.playback_snapshot(&key).position_secs;
    assert!(
        (18.0..=24.0).contains(&pos),
        "ActiveNote first click on waveform midpoint with pane_origin.x=160 must seek ~0.5 (21s), got {pos}"
    );
}

#[test]
fn active_note_audio_hit_targets_reach_44_px_on_touch_and_keep_note_xywh() {
    let mock = MockAudioPlaybackHost::new();
    mock.set_probe(
        "blob-audio-1",
        AudioProbeResult::Ready(AudioMetadata {
            duration_secs: 42.0,
            waveform: Arc::from(vec![0.5; 1000]),
        }),
    );
    let _guard = AudioHostGuard::with(mock);
    let mut doc = audio_doc(true, false);
    doc.workspace
        .ensure_page(HOME_PAGE_ID)
        .expect("page")
        .set_block_xywh("p-note", [0.0, 0.0, 520.0, 180.0], 20)
        .expect("xywh");
    let session = open_session(
        doc,
        PlaygroundTheme::Light,
        FormFactor::Phone,
        900,
        700,
        Locale::En,
        Direction::Ltr,
    );
    let before = session.view(|v, _| {
        v.page_snapshot().unwrap().block("p-note").unwrap().props["prop:xywh"].clone()
    });
    enter_active_note(&session, "p-note", -80.0, -80.0, 1.0);
    let frame = session.draw();
    for id in [PLAY, RATE, WAVEFORM] {
        let hit = rect(&frame, id);
        assert!(
            hit.w >= 43.0 && hit.h >= 43.0,
            "{id}: expected >=44px touch target at 1.0x, got {hit:?}"
        );
    }
    let after = session.view(|v, _| {
        v.page_snapshot().unwrap().block("p-note").unwrap().props["prop:xywh"].clone()
    });
    assert_eq!(before, after, "entering active note must not rewrite xywh");
}

#[test]
fn active_note_low_zoom_audio_controls_are_disjoint_across_locales_and_directions() {
    let zooms = [0.25_f32, 0.5, 0.6, 0.75, 1.0, 1.25, 1.5];
    let cases = [
        (Locale::En, Direction::Ltr),
        (Locale::En, Direction::Rtl),
        (Locale::Ar, Direction::Rtl),
    ];
    let mock = MockAudioPlaybackHost::new();
    mock.set_probe(
        "blob-audio-1",
        AudioProbeResult::Ready(AudioMetadata {
            duration_secs: 42.0,
            waveform: Arc::from(vec![0.5; 1000]),
        }),
    );
    let _guard = AudioHostGuard::with(mock);
    for (locale, direction) in cases {
        let mut doc = audio_doc(true, false);
        doc.workspace
            .ensure_page(HOME_PAGE_ID)
            .expect("page")
            .set_block_xywh("p-note", [0.0, 0.0, 520.0, 180.0], 20)
            .expect("xywh");
        let session = open_session(
            doc,
            PlaygroundTheme::Light,
            FormFactor::Phone,
            1000,
            720,
            locale,
            direction,
        );
        for zoom in zooms {
            enter_active_note(&session, "p-note", -80.0, -80.0, zoom);
            let frame = session.draw();
            let play = rect(&frame, PLAY);
            let rate = rect(&frame, RATE);
            let wf = rect(&frame, WAVEFORM);
            let rects = [("play", play), ("rate", rate), ("waveform", wf)];
            for i in 0..rects.len() {
                for j in (i + 1)..rects.len() {
                    assert!(
                        !rects_overlap(rects[i].1, rects[j].1),
                        "locale={locale:?} dir={direction:?} zoom={zoom}: {} {:?} overlaps {} {:?}",
                        rects[i].0,
                        rects[i].1,
                        rects[j].0,
                        rects[j].1
                    );
                }
            }
            // Clicking play center must trigger playback rather than being stolen by rate/waveform.
            let play_cx = play.x + play.w * 0.5;
            let play_cy = play.y + play.h * 0.5;
            click_window_point(&session, play_cx, play_cy);
            assert!(
                session.view(|v, _| v.audio.active_key("b-audio").is_some()),
                "locale={locale:?} dir={direction:?} zoom={zoom}: play click did not activate audio"
            );
        }
    }
}

#[test]
fn audio_active_note_touch_scrub_matches_screen_space_hit_bounds_and_culls_offscreen() {
    let mock = MockAudioPlaybackHost::new();
    mock.set_probe(
        "blob-audio-1",
        AudioProbeResult::Ready(AudioMetadata {
            duration_secs: 40.0,
            waveform: Arc::from(vec![0.5; 1000]),
        }),
    );
    let _guard = AudioHostGuard::with(mock);
    let mut doc = audio_doc(true, false);
    doc.workspace
        .ensure_page(HOME_PAGE_ID)
        .expect("page")
        .set_block_xywh("p-note", [0.0, 0.0, 520.0, 180.0], 20)
        .expect("xywh");
    let session = open_session(
        doc,
        PlaygroundTheme::Light,
        FormFactor::Phone,
        900,
        700,
        Locale::En,
        Direction::Ltr,
    );
    enter_active_note(&session, "p-note", -80.0, -80.0, 0.6);
    let frame = session.draw();
    let wf = rect(&frame, WAVEFORM);
    let play = rect(&frame, PLAY);
    let hit_wf =
        session.view(|v, _| v.hits_ready_audio_waveform(wf.x + wf.w * 0.5, wf.y + wf.h * 0.5));
    assert!(
        hit_wf.is_some(),
        "touch waveform hit-test must match rendered waveform hit bounds at zoom=0.6"
    );
    let hit_play = session
        .view(|v, _| v.hits_ready_audio_waveform(play.x + play.w * 0.5, play.y + play.h * 0.5));
    assert!(
        hit_play.is_none(),
        "play center must not be stolen by waveform touch hit-test at zoom=0.6"
    );

    // Pan the note completely above the viewport: offscreen waveform must not claim touch hits.
    enter_active_note(&session, "p-note", -80.0, 400.0, 1.0);
    let offscreen_hit = session.view(|v, _| v.hits_ready_audio_waveform(200.0, -50.0));
    assert!(
        offscreen_hit.is_none(),
        "off-viewport waveform must not claim touch hits"
    );
}

#[test]
fn narrow_failed_audio_card_keeps_reload_inside_card_and_disjoint_in_page_and_active_note() {
    let widths = [180.0_f32, 200.0, 220.0, 237.0];
    let zooms = [0.25_f32, 0.5, 0.6, 0.75, 1.0, 1.25, 1.5];
    let locales_dirs = [
        (Locale::En, Direction::Ltr),
        (Locale::En, Direction::Rtl),
        (Locale::Ar, Direction::Rtl),
    ];

    let mock = MockAudioPlaybackHost::new();
    mock.set_probe("blob-audio-1", AudioProbeResult::Failed(ERROR_TEXT.into()));
    let _guard = AudioHostGuard::with(mock);

    // 1. Page mode at narrow viewport widths (180..=237 px card width), covering Desktop & Phone.
    for form_factor in [FormFactor::Desktop, FormFactor::Phone] {
        for (locale, direction) in locales_dirs {
            for card_w in widths {
                // Narrow Page side padding is 24 px each side -> viewport width = card_w + 48.
                let vp_w = (card_w + 48.0).round() as u32;
                let session = open_session(
                    audio_doc(true, false),
                    PlaygroundTheme::Light,
                    form_factor,
                    vp_w,
                    500,
                    locale,
                    direction,
                );
                let frame = session.draw();
                let card = rect(&frame, CARD);
                assert!(
                    (card.w - card_w).abs() <= 1.0,
                    "Page {form_factor:?} locale={locale:?} dir={direction:?} w={card_w}: actual card.w={} != {card_w}",
                    card.w
                );
                let play = rect(&frame, PLAY);
                let rate = rect(&frame, RATE);
                let reload = rect(&frame, RELOAD);
                let (c, reload_vis) = session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |view, w, _| {
                            let c = *view
                                .layout
                                .as_ref()
                                .unwrap()
                                .1
                                .block("b-audio")
                                .unwrap()
                                .body
                                .audio_controls()
                                .unwrap();
                            (c, c.reload_btn(ERROR_TEXT, w).translated(card.x, card.y))
                        })
                        .unwrap()
                });
                let wf = c.waveform_rect.translated(card.x, card.y);

                assert!(
                    reload_vis.x >= card.x - 0.5
                        && reload_vis.right() <= card.right() + 0.5
                        && reload_vis.y >= card.y - 0.5
                        && reload_vis.bottom() <= card.bottom() + 0.5,
                    "Page {form_factor:?} locale={locale:?} dir={direction:?} w={card_w}: reload_vis {reload_vis:?} outside card {card:?}"
                );
                assert!(
                    reload.y >= card.y - 1.0 && reload.bottom() <= card.bottom() + 1.0,
                    "Page {form_factor:?} locale={locale:?} dir={direction:?} w={card_w}: reload hit {reload:?} outside card vertical bounds {card:?}"
                );
                for (name, other) in [("rate", rate), ("play", play)] {
                    assert!(
                        !rects_overlap(reload, other),
                        "Page {form_factor:?} locale={locale:?} dir={direction:?} w={card_w}: reload hit {reload:?} overlaps {name} {other:?}"
                    );
                }
                for (name, other) in [
                    ("rate", c.rate_slot.translated(card.x, card.y)),
                    ("play", c.play_btn.translated(card.x, card.y)),
                    ("waveform", wf),
                ] {
                    assert!(
                        !rects_overlap(reload_vis, other),
                        "Page {form_factor:?} locale={locale:?} dir={direction:?} w={card_w}: reload_vis {reload_vis:?} overlaps {name} {other:?}"
                    );
                }
                let err_ink = ink_of_color(&session, card, RED).unwrap_or_else(|| {
                    panic!(
                        "Page {form_factor:?} locale={locale:?} dir={direction:?} w={card_w}: missing red error text ink in card {card:?}"
                    )
                });
                assert!(
                    !rects_overlap(reload_vis, err_ink),
                    "Page {form_factor:?} locale={locale:?} dir={direction:?} w={card_w}: reload_vis {reload_vis:?} overlaps error ink {err_ink:?}"
                );
                assert!(
                    err_ink.bottom() <= wf.y + 0.5,
                    "Page {form_factor:?} locale={locale:?} dir={direction:?} w={card_w}: error ink {err_ink:?} overlaps waveform {wf:?}"
                );
            }
        }
    }

    // 2. Active Note mode at narrow note widths across non-integer zooms on touch host.
    for (locale, direction) in locales_dirs {
        for card_w in [180.0_f32, 200.0] {
            let mut doc = audio_doc(true, false);
            // Note inner width = note_w - 2 * NOTE_CARD_PADDING (24 px each side -> +48).
            let note_w = f64::from(card_w) + 48.0;
            doc.workspace
                .ensure_page(HOME_PAGE_ID)
                .expect("page")
                .set_block_xywh("p-note", [0.0, 0.0, note_w, 180.0], 20)
                .expect("xywh");
            let session = open_session(
                doc,
                PlaygroundTheme::Light,
                FormFactor::Phone,
                1000,
                720,
                locale,
                direction,
            );
            for zoom in zooms {
                enter_active_note(&session, "p-note", -80.0, -80.0, zoom);
                let frame = session.draw();
                let card = rect(&frame, CARD);
                let play = rect(&frame, PLAY);
                let rate = rect(&frame, RATE);
                let reload = rect(&frame, RELOAD);
                assert!(
                    reload.y >= card.y - 1.0 && reload.bottom() <= card.bottom() + 1.0,
                    "ActiveNote locale={locale:?} dir={direction:?} w={card_w} zoom={zoom}: reload {reload:?} escaped card {card:?}"
                );
                let rects = [("play", play), ("rate", rate), ("reload", reload)];
                for i in 0..rects.len() {
                    for j in (i + 1)..rects.len() {
                        assert!(
                            !rects_overlap(rects[i].1, rects[j].1),
                            "ActiveNote locale={locale:?} dir={direction:?} w={card_w} zoom={zoom}: {} {:?} overlaps {} {:?}",
                            rects[i].0,
                            rects[i].1,
                            rects[j].0,
                            rects[j].1
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn active_note_stacked_audio_cards_do_not_invade_siblings_at_low_zoom() {
    let mock = MockAudioPlaybackHost::new();
    for src in ["blob-audio-1", "blob-audio-2"] {
        mock.set_probe(
            src,
            AudioProbeResult::Ready(AudioMetadata {
                duration_secs: 42.0,
                waveform: Arc::from(vec![0.5; 1000]),
            }),
        );
    }
    let _guard = AudioHostGuard::with(mock);
    let mut doc = audio_doc(true, false);
    {
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        page.add_block(
            "b-audio-2",
            BlockSpec::Attachment {
                name: "second.mp3".into(),
                size: 40_000,
                mime_type: "audio/mpeg".into(),
                source_id: "blob-audio-2".into(),
                caption: String::new(),
                embed: true,
            },
            Some("p-note"),
            None,
            25,
        )
        .expect("second audio");
        page.set_block_xywh("p-note", [0.0, 0.0, 520.0, 340.0], 26)
            .expect("xywh");
    }
    doc.blobs
        .insert("blob-audio-2".into(), Arc::new(vec![1u8; 32]));
    let session = open_session(
        doc,
        PlaygroundTheme::Light,
        FormFactor::Phone,
        1000,
        800,
        Locale::En,
        Direction::Ltr,
    );

    let first_ids = [
        "page.block.b-audio.audio_play",
        "page.block.b-audio.audio_rate",
        "page.block.b-audio.audio_waveform",
    ];
    let second_ids = [
        "page.block.b-audio-2.audio_play",
        "page.block.b-audio-2.audio_rate",
        "page.block.b-audio-2.audio_waveform",
    ];

    for zoom in [0.25_f32, 0.5, 0.6, 1.0] {
        enter_active_note(&session, "p-note", -80.0, -80.0, zoom);
        let frame = session.draw();
        let card1 = rect(&frame, "page.block.b-audio.attachment_card");
        let card2 = rect(&frame, "page.block.b-audio-2.attachment_card");
        let seen: BTreeSet<&str> = frame.elements.keys().map(String::as_str).collect();
        for id in first_ids {
            assert!(seen.contains(id), "zoom={zoom}: missing {id}");
            let r = rect(&frame, id);
            assert!(
                r.bottom() <= card1.bottom() + 1.0 && !rects_overlap(r, card2),
                "zoom={zoom}: {id} {r:?} invaded card2 {card2:?} (card1={card1:?})"
            );
            if (zoom - 1.0).abs() < 1e-3 {
                assert!(
                    r.w >= 43.0 && r.h >= 43.0,
                    "zoom=1.0: {id} must keep full 44x44 target, got {r:?}"
                );
            }
        }
        for id in second_ids {
            assert!(seen.contains(id), "zoom={zoom}: missing {id}");
            let r = rect(&frame, id);
            assert!(
                r.y >= card2.y - 1.0 && !rects_overlap(r, card1),
                "zoom={zoom}: {id} {r:?} invaded card1 {card1:?} (card2={card2:?})"
            );
            if (zoom - 1.0).abs() < 1e-3 {
                assert!(
                    r.w >= 43.0 && r.h >= 43.0,
                    "zoom=1.0: {id} must keep full 44x44 target, got {r:?}"
                );
            }
        }
    }
}
