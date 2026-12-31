//! Tests for embedded `audio/*` attachment blocks.

use std::{
    path::PathBuf,
    rc::Rc,
    sync::{Arc, MutexGuard},
    task::Poll,
};

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{
    AppContext as _, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    PlatformInput, TouchEvent, TouchId, TouchPhase, WindowBounds, WindowHandle, WindowOptions,
    audit_frame_snapshot, point, px, size,
};

use crate::{
    DocState, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    block_flow::{
        AUDIO_CARD_HEIGHT, AudioMetadata, AudioPlayState, AudioPlaybackHost, AudioProbeResult,
        AudioProbeViewState, register_audio_playback_host,
    },
    overlays::{AttachmentToolbarAction, AudioOverlayAction, MockAudioPlaybackHost, OverlayEvent},
};

pub(super) struct AudioHostGuard {
    _lock: MutexGuard<'static, ()>,
}

impl AudioHostGuard {
    pub(super) fn none() -> Self {
        let lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        register_audio_playback_host(None);
        Self { _lock: lock }
    }

    pub(super) fn with(host: Arc<MockAudioPlaybackHost>) -> Self {
        let lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        register_audio_playback_host(Some(host));
        Self { _lock: lock }
    }
}

impl Drop for AudioHostGuard {
    fn drop(&mut self) {
        register_audio_playback_host(None);
    }
}

pub(super) struct AudioSession {
    pub(super) app: ApplicationHandle,
    pub(super) window: WindowHandle<PlaygroundView>,
    pub(super) headless: HeadlessWindow,
    pub(super) platform: Rc<HeadlessPlatform>,
}

impl AudioSession {
    pub(super) fn open(doc: DocState, theme: PlaygroundTheme) -> Self {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let options = PlaygroundOptions {
            theme,
            ..Default::default()
        };
        let window = app
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|cx| PlaygroundView::with_options(options, cx)),
                )
            })
            .unwrap();
        let headless = platform.windows().into_iter().next().unwrap();
        let session = Self {
            app,
            window,
            headless,
            platform,
        };
        session.app.update(|cx| {
            let _ = session.window.update(cx, |v, _, cx| {
                v.set_document(doc, cx);
            });
        });
        session.draw();
        session
    }

    pub(super) fn draw(&self) -> ui::FrameSnapshot {
        self.headless.request_frame();
        self.app
            .update(|cx| self.window.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .expect("frame snapshot")
    }

    pub(super) fn view<R>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        self.app.update(|cx| {
            self.window
                .update(cx, |v, _, cx| f(v, cx))
                .expect("window alive")
        })
    }

    pub(super) fn overlay(&self, event: OverlayEvent) {
        self.app.update(|cx| {
            let _ = self
                .window
                .update(cx, |v, w, cx| v.dispatch_overlay(event, w, cx));
        });
        self.draw();
    }
}

pub(super) fn audio_doc_named(
    name: &str,
    mime: &str,
    embed: bool,
    with_transcript: bool,
) -> DocState {
    let mut state = DocState::new("audio-block-test", 77).expect("doc state");
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Japanese Song Snippet", 1)
        .expect("create page");
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Japanese Song Snippet".into(),
            },
            None,
            None,
            1,
        )
        .expect("root");
        page.add_block(
            "p-note",
            BlockSpec::Note { xywh: None },
            Some("p-root"),
            None,
            2,
        )
        .expect("note");
        page.add_block(
            "b-audio",
            BlockSpec::Attachment {
                name: name.to_string(),
                size: 93_286,
                mime_type: mime.to_string(),
                source_id: "blob-audio-1".to_string(),
                caption: String::new(),
                embed,
            },
            Some("p-note"),
            None,
            3,
        )
        .expect("audio");
        if with_transcript {
            page.add_raw_block(
                "b-tr",
                "affine:transcription",
                1,
                vec![],
                Some("b-audio"),
                None,
                4,
            )
            .expect("transcription");
            page.add_block(
                "b-callout-tr",
                BlockSpec::Callout {
                    icon: "💡".to_string(),
                    background_color: None,
                },
                Some("b-tr"),
                None,
                5,
            )
            .expect("callout tr");
            page.add_block(
                "b-tr-h6",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H6,
                    text: "Transcript".to_string(),
                },
                Some("b-callout-tr"),
                None,
                6,
            )
            .expect("h6");
            page.add_block(
                "b-tr-seg1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "00:00:07 Speaker 1: 根を下ろして手を繋げた。".to_string(),
                },
                Some("b-callout-tr"),
                None,
                7,
            )
            .expect("seg1");
            page.add_block(
                "b-callout-sum",
                BlockSpec::Callout {
                    icon: "💡".to_string(),
                    background_color: None,
                },
                Some("b-tr"),
                None,
                8,
            )
            .expect("callout sum");
            page.add_block(
                "b-sum-h6",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H6,
                    text: "Summary".to_string(),
                },
                Some("b-callout-sum"),
                None,
                9,
            )
            .expect("sum h6");
            page.add_block(
                "b-sum-body",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "The provided audio contains a snippet of a Japanese song.".to_string(),
                },
                Some("b-callout-sum"),
                None,
                10,
            )
            .expect("sum body");
        }
    }
    state.blobs.extend_synced([(
        "blob-audio-1".to_string(),
        Arc::new(b"OggS-fake-opus-payload".to_vec()),
    )]);
    state
}

pub(super) fn audio_doc(embed: bool, with_transcript: bool) -> DocState {
    audio_doc_named(
        "System Audio Feb 24, 9:14 PM.opus",
        "audio/opus",
        embed,
        with_transcript,
    )
}

#[test]
fn audio_without_host_degrades_honestly_to_card_and_preserves_transcription() {
    let _guard = AudioHostGuard::none();
    let session = AudioSession::open(audio_doc(true, true), PlaygroundTheme::Light);

    let (height, has_audio_controls, has_transcription_block) = session.view(|v, _| {
        let (_, layout) = v.layout.as_ref().expect("layout");
        let b = layout.block("b-audio").expect("audio block");
        let has_tr = layout
            .blocks
            .iter()
            .any(|blk| matches!(blk.body.kind, crate::block_flow::FlowKind::Callout));
        (b.body.height, b.body.audio_controls().is_some(), has_tr)
    });

    assert!(!has_audio_controls);
    assert!(height < AUDIO_CARD_HEIGHT);
    assert!(has_transcription_block);

    let session_card = AudioSession::open(audio_doc(false, false), PlaygroundTheme::Light);
    session_card.overlay(OverlayEvent::AttachmentToolbarAction {
        block_id: "b-audio".to_string(),
        action: AttachmentToolbarAction::EmbedView,
    });
    let embed_after = session_card.view(|v, _| {
        v.page_snapshot()
            .and_then(|s| s.block("b-audio"))
            .is_some_and(|n| {
                matches!(
                    n.content,
                    blocksuite_playground_doc::read::BlockContent::Attachment { embed: true, .. }
                )
            })
    });
    assert!(!embed_after);
}

#[test]
fn audio_play_seq_generation_and_zero_tick_when_paused() {
    let host = MockAudioPlaybackHost::new();
    host.set_probe(
        "blob-audio-1",
        AudioProbeResult::Ready(AudioMetadata {
            duration_secs: 42.0,
            waveform: vec![0.2, 0.6, 0.9, 0.4, 0.7].into(),
        }),
    );
    let _guard = AudioHostGuard::with(host.clone());
    let session = AudioSession::open(audio_doc(true, true), PlaygroundTheme::Light);

    assert!(!session.view(|v, _| v.audio.has_active_tick_timer()));
    assert_eq!(session.view(|v, _| v.audio.tick_count()), 0);

    let (doc_rev_0, env_rev_0) = session.view(|v, _| (v.doc_rev, v.env_rev));

    // Generation 1 play.
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    let key1 = session.view(|v, _| v.audio.active_key("b-audio")).unwrap();
    assert!(session.view(|v, _| v.audio.has_active_tick_timer()));
    assert_eq!(
        session.view(|v, _| (v.doc_rev, v.env_rev)),
        (doc_rev_0, env_rev_0)
    );

    // Rate 1.5x + seek to 50% (21.0s) + pause.
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::SetRate(1.5),
    });
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::SeekStart(0.5),
    });
    assert!(session.view(|v, _| v.audio.is_scrubbing()));
    session.view(|v, cx| assert!(v.handle_audio_scrub_up(cx)));
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    assert!(!session.view(|v, _| v.audio.has_active_tick_timer()));

    // Resume allocates generation 2 play_seq. The host rejects stale key1 stop and completion.
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    let key2 = session.view(|v, _| v.audio.active_key("b-audio")).unwrap();
    assert!(key2.play_seq > key1.play_seq);
    host.stop(&key1);
    host.complete_play(&key1);
    assert_eq!(host.rejected_stale_calls(), 2);
    assert_eq!(host.playback_snapshot(&key2).state, AudioPlayState::Playing);
    assert!((host.playback_snapshot(&key2).position_secs - 21.0).abs() < 0.01);

    // Advance to natural end -> Paused at 42.0s -> restart allocates generation 3 at 0.0s.
    host.advance_playing(20.0);
    session.view(|v, cx| v.on_audio_wakeup(cx));
    session.draw();
    assert!(!session.view(|v, _| v.audio.has_active_tick_timer()));

    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    let key3 = session.view(|v, _| v.audio.active_key("b-audio")).unwrap();
    assert!(key3.play_seq > key2.play_seq);
    let snap3 = host.playback_snapshot(&key3);
    assert_eq!(snap3.state, AudioPlayState::Playing);
    assert!(snap3.position_secs < 0.01);
    assert_eq!(snap3.rate, 1.5);
}

#[test]
fn audio_same_source_preemption_source_replace_pending_and_lifecycle_stops() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());
    let s1 = AudioSession::open(audio_doc(true, false), PlaygroundTheme::Light);
    let s2 = AudioSession::open(audio_doc(true, false), PlaygroundTheme::Light);

    s1.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    let k1 = s1.view(|v, _| v.audio.active_key("b-audio")).unwrap();
    assert_eq!(host.playback_snapshot(&k1).state, AudioPlayState::Playing);

    // Dual-view same-source preemption.
    s2.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    assert_eq!(host.playback_snapshot(&k1).state, AudioPlayState::Paused);

    // Replace source A -> B while B has no bytes yet (Pending) stops old A immediately.
    let k2 = s2.view(|v, _| v.audio.active_key("b-audio")).unwrap();
    s2.view(|v, cx| {
        let page = v.state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        let _ = page.set_block_prop(
            "b-audio",
            "prop:sourceId",
            y_octo::SessionValue::Any(y_octo::Any::String("blob-audio-pending".into())),
            2000,
        );
        v.refresh_document();
        cx.notify();
    });
    s2.draw();
    assert!(host.stop_calls().contains(&k2));

    // Delete via toolbar stops active playback immediately.
    s1.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    let k1_resumed = s1.view(|v, _| v.audio.active_key("b-audio")).unwrap();
    s1.overlay(OverlayEvent::AttachmentToolbarAction {
        block_id: "b-audio".to_string(),
        action: AttachmentToolbarAction::Delete,
    });
    assert!(host.stop_calls().contains(&k1_resumed));

    // Mode switch to Edgeless and switch_active_page release scope.
    let s3 = AudioSession::open(audio_doc(true, false), PlaygroundTheme::Light);
    let scope3 = s3.view(|v, _| v.audio.scope_id());
    s3.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    s3.view(|v, cx| v.set_mode_immediate(PlaygroundMode::Edgeless, cx));
    assert!(host.release_scope_calls().contains(&scope3));

    // Drop releases scope.
    let before_drop = host.release_scope_calls().len();
    drop(s3);
    assert!(host.release_scope_calls().len() > before_drop);
}

#[test]
fn audio_blob_isolation_same_frame_reload_no_fake_reload_and_zero_audio_zero_scan() {
    let host = MockAudioPlaybackHost::new();
    host.set_probe(
        "blob-audio-1",
        AudioProbeResult::Failed("decode error".to_string()),
    );
    let _guard = AudioHostGuard::with(host.clone());

    // Zero-audio document executes zero audio scans.
    let blank = DocState::new("zero-audio", 79).expect("blank");
    let zero_session = AudioSession::open(blank, PlaygroundTheme::Light);
    zero_session.draw();
    assert_eq!(zero_session.view(|v, _| v.audio.scan_count()), 0);

    // First Failed frame mounts Reload when local bytes exist and hides waveform scrub.
    let session = AudioSession::open(audio_doc(true, false), PlaygroundTheme::Light);
    let snap = session.draw();
    assert!(
        snap.elements
            .contains_key("page.block.b-audio.audio_reload")
    );
    assert!(
        !snap
            .elements
            .contains_key("page.block.b-audio.audio_waveform")
    );
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::SeekStart(0.5),
    });
    assert!(!session.view(|v, _| v.audio.is_scrubbing()));

    // Reload invalidates and recovers to Ready.
    host.set_probe(
        "blob-audio-1",
        AudioProbeResult::Ready(MockAudioPlaybackHost::demo_metadata()),
    );
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::Reload,
    });
    assert!(!host.invalidate_calls().is_empty());

    // Audio-only source skips ImageStore. Missing blob without a room hides Reload.
    session.view(|v, cx| {
        v.set_embedded_image_blobs(vec![("blob-audio-1".to_string(), Poll::Ready(None))], cx);
    });
    let snap_missing = session.draw();
    assert!(session.view(|v, _| v.images.get("blob-audio-1").is_none()));
    assert!(
        !snap_missing
            .elements
            .contains_key("page.block.b-audio.audio_reload")
    );
}

#[test]
fn audio_touch_scrub_suppresses_scroll_and_mime_beats_pdf_extension_and_edgeless_ready() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());

    // audio/opus named clip.pdf stays audio (never PDF).
    let session = AudioSession::open(
        audio_doc_named("clip.pdf", "audio/opus", true, false),
        PlaygroundTheme::Light,
    );
    let (is_audio, is_pdf) = session.view(|v, _| {
        let b = v.layout.as_ref().unwrap().1.block("b-audio").unwrap();
        (
            b.body.audio_controls().is_some(),
            b.body.pdf_controls().is_some(),
        )
    });
    assert!(is_audio && !is_pdf);

    // Real TouchEvent horizontal scrub with vertical drift seeks without scrolling page.
    let (wf_x0, wf_x1, wf_y) = session.view(|v, _| {
        let (_, layout) = v.layout.as_ref().unwrap();
        let b = layout.block("b-audio").unwrap();
        let c = b.body.audio_controls().unwrap();
        let col_x = v.current_page_geometry(v.window_size.0).column_x;
        let top = v.topbar_height();
        let x0 = col_x + b.x + c.waveform_rect.x + 20.0;
        let x1 = col_x + b.x + c.waveform_rect.x + c.waveform_rect.w * 0.7;
        let y = top + b.y + c.waveform_rect.y + c.waveform_rect.h * 0.5;
        (x0, x1, y)
    });
    let tid = TouchId(1);
    for (phase, pos) in [
        (TouchPhase::Started, point(px(wf_x0), px(wf_y))),
        (TouchPhase::Moved, point(px(wf_x1), px(wf_y + 24.0))),
        (TouchPhase::Ended, point(px(wf_x1), px(wf_y + 24.0))),
    ] {
        session
            .headless
            .dispatch_input(PlatformInput::Touch(TouchEvent {
                id: tid,
                phase,
                position: pos,
                predicted_position: None,
                force: None,
                timestamp_ms: Some(0),
            }));
        session.draw();
    }
    let (scroll_y, scrubbing, pos_secs) = session.view(|v, _| {
        let k = v.audio.active_key("b-audio").unwrap();
        (
            v.scroll_y,
            v.audio.is_scrubbing(),
            host.playback_snapshot(&k).position_secs,
        )
    });
    assert_eq!(scroll_y, 0.0);
    assert!(!scrubbing);
    assert!(pos_secs > 15.0);

    // Edgeless mode populates Ready audio_paints (no permanent Loading skeleton).
    session.view(|v, cx| v.set_mode_immediate(PlaygroundMode::Edgeless, cx));
    session.draw();
    let edgeless_ready = session.view(|v, _| {
        v.audio
            .edgeless_paints()
            .and_then(|m| m.get("b-audio"))
            .is_some_and(|p| matches!(p.probe, AudioProbeViewState::Ready(_)))
    });
    assert!(edgeless_ready);
}

#[test]
#[ignore = "offscreen visual evidence capture invoked via AUDIO_EVIDENCE_OUT_DIR"]
fn capture_audio_block_before_after_screenshots() {
    let out_dir = PathBuf::from(
        std::env::var("AUDIO_EVIDENCE_OUT_DIR").expect("AUDIO_EVIDENCE_OUT_DIR env var"),
    );
    std::fs::create_dir_all(&out_dir).expect("create out dir");

    let save = |session: &AudioSession, name: &str| {
        let frame = session.draw();
        let violations = audit_frame_snapshot(&frame);
        assert!(
            violations.is_empty(),
            "audit violations in {name}: {violations:#?}"
        );
        let img = session
            .app
            .update(|cx| session.window.update(cx, |_, w, _| w.render_to_image()))
            .expect("window")
            .expect("render image");
        img.save(out_dir.join(name)).expect("save png");
    };

    for (theme, suffix) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        {
            let _guard = AudioHostGuard::none();
            let session = AudioSession::open(audio_doc(true, true), theme);
            save(&session, &format!("before-{suffix}.png"));
        }
        {
            let host = MockAudioPlaybackHost::new();
            let _guard = AudioHostGuard::with(host.clone());
            let session = AudioSession::open(audio_doc(true, true), theme);
            session.overlay(OverlayEvent::Audio {
                block_id: "b-audio".to_string(),
                action: AudioOverlayAction::TogglePlay,
            });
            session.overlay(OverlayEvent::Audio {
                block_id: "b-audio".to_string(),
                action: AudioOverlayAction::SeekStart(0.34),
            });
            session.view(|v, cx| {
                let _ = v.handle_audio_scrub_up(cx);
            });
            session.draw();
            save(&session, &format!("after-{suffix}.png"));
        }
    }
}
