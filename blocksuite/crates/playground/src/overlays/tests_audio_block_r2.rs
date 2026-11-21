//! R2 and R3 regression tests for embedded audio attachment blocks.

use std::{rc::Rc, sync::Arc, time::Duration};

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

use crate::{
    DocState, HOME_PAGE_ID, PlaygroundMode, PlaygroundTheme,
    block_flow::{
        AUDIO_CARD_HEIGHT, AudioPlayState, AudioPlaybackHost, AudioProbeResult, AudioProbeViewState,
    },
    overlays::{
        AttachmentToolbarAction, AudioOverlayAction, MockAudioPlaybackHost, OverlayEvent,
        tests_audio_block::{AudioHostGuard, AudioSession, audio_doc, audio_doc_named},
    },
};

#[test]
fn audio_r2_no_host_audio_opus_clip_pdf_never_opens_pdf_or_counts_as_pdf() {
    let _guard = AudioHostGuard::none();
    let mut state = audio_doc_named("clip.pdf", "audio/opus", true, false);
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        page.add_block(
            "b-real-pdf",
            BlockSpec::Attachment {
                name: "clip.pdf".to_string(),
                size: 2048,
                mime_type: "application/pdf".to_string(),
                source_id: "blob-real-pdf".to_string(),
                caption: String::new(),
                embed: true,
            },
            Some("p-note"),
            None,
            10,
        )
        .expect("real pdf");
        page.add_block(
            "b-surface-audio-pdf",
            BlockSpec::Attachment {
                name: "clip.pdf".to_string(),
                size: 1024,
                mime_type: "audio/opus".to_string(),
                source_id: "blob-surface-audio".to_string(),
                caption: String::new(),
                embed: true,
            },
            Some("p-root"),
            None,
            11,
        )
        .expect("surface audio pdf");
    }
    state
        .blobs
        .insert("blob-audio-1".to_string(), Arc::new(b"%PDF-fake".to_vec()));
    state
        .blobs
        .insert("blob-real-pdf".to_string(), Arc::new(b"%PDF-1.4".to_vec()));
    state.blobs.insert(
        "blob-surface-audio".to_string(),
        Arc::new(b"%PDF-fake".to_vec()),
    );
    let session = AudioSession::open(state, PlaygroundTheme::Light);
    let pdf_ids: Vec<String> = session.view(|v, _| {
        v.active_pdf_attachments()
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    });
    assert_eq!(pdf_ids, vec!["b-real-pdf".to_string()]);
    session.overlay(OverlayEvent::AttachmentToolbarAction {
        block_id: "b-audio".to_string(),
        action: AttachmentToolbarAction::OpenViewer,
    });
    assert!(!session.view(|v, _| v.pdf_viewer.is_open()));
    session.overlay(OverlayEvent::AttachmentToolbarAction {
        block_id: "b-surface-audio-pdf".to_string(),
        action: AttachmentToolbarAction::OpenViewer,
    });
    assert!(!session.view(|v, _| v.pdf_viewer.is_open()));
}

#[test]
fn audio_r2_empty_edgeless_zero_scan_and_off_viewport_stops_tick_timer() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());

    let mut canvas_doc = DocState::new("empty-edgeless-test", 42).expect("doc");
    canvas_doc
        .workspace
        .create_page(HOME_PAGE_ID, "Empty", 1)
        .expect("page");
    {
        let page = canvas_doc
            .workspace
            .ensure_page(HOME_PAGE_ID)
            .expect("page");
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Empty".into(),
            },
            None,
            None,
            1,
        )
        .expect("root");
        for i in 0..256 {
            let note_id = format!("p-note-{i}");
            let x = ((i % 16) * 320) as f32;
            let y = ((i / 16) * 160) as f32;
            page.add_block(
                &note_id,
                BlockSpec::Note {
                    xywh: Some(format!("[{x},{y},280,120]")),
                },
                Some("p-root"),
                None,
                (10 + i * 2) as u64,
            )
            .expect("note");
            page.add_block(
                &format!("p-para-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Note {i}"),
                },
                Some(&note_id),
                None,
                (11 + i * 2) as u64,
            )
            .expect("p");
        }
    }
    let empty_session = AudioSession::open(canvas_doc, PlaygroundTheme::Light);
    empty_session.view(|v, cx| v.set_mode_immediate(PlaygroundMode::Edgeless, cx));
    empty_session.draw();
    assert_eq!(empty_session.view(|v, _| v.audio.scan_count()), 0);

    let mut tall_doc = audio_doc(true, true);
    {
        let page = tall_doc.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        for i in 0..80 {
            page.add_block(
                &format!("p-pad-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Spacer paragraph {i}"),
                },
                Some("p-note"),
                None,
                100 + i as u64,
            )
            .expect("spacer");
        }
    }
    let session = AudioSession::open(tall_doc, PlaygroundTheme::Light);
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    session.draw();
    assert!(session.view(|v, _| v.audio.has_active_tick_timer()));
    session.view(|v, cx| {
        v.scroll_y = 1800.0;
        cx.notify();
    });
    session.draw();
    assert!(session.view(|v, _| v.scroll_y >= 1000.0));
    assert!(!session.view(|v, _| v.audio.has_active_tick_timer()));
}

#[test]
fn audio_r2_same_id_pending_and_byte_replace_stop_and_invalidate_even_off_viewport() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());
    let mut tall_doc = audio_doc(true, true);
    {
        let page = tall_doc.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        for i in 0..80 {
            page.add_block(
                &format!("p-pad2-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Spacer paragraph {i}"),
                },
                Some("p-note"),
                None,
                100 + i as u64,
            )
            .expect("spacer");
        }
    }
    let session = AudioSession::open(tall_doc, PlaygroundTheme::Light);
    let builds_before = session.view(|v, _| v.audio.ref_table_build_count());
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    session.draw();
    let k1 = session.view(|v, _| v.audio.active_key("b-audio").unwrap());

    session.view(|v, cx| {
        v.scroll_y = 1800.0;
        cx.notify();
    });
    session.draw();
    assert!(session.view(|v, _| v.scroll_y >= 1000.0));
    session.view(|v, cx| {
        v.set_embedded_image_blobs([("blob-audio-1".to_string(), std::task::Poll::Pending)], cx);
    });
    assert!(host.stop_calls().contains(&k1));
    assert!(!host.invalidate_calls().is_empty());

    session.view(|v, cx| {
        v.scroll_y = 0.0;
        let bytes = vec![0xABu8; 64];
        v.set_embedded_image_blobs(
            [(
                "blob-audio-1".to_string(),
                std::task::Poll::Ready(Some(bytes)),
            )],
            cx,
        );
    });
    session.draw();
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    let k2 = session.view(|v, _| v.audio.active_key("b-audio").unwrap());

    session.view(|v, cx| {
        let mut replaced = vec![0xABu8; 64];
        replaced[31] = 0xCD;
        v.set_embedded_image_blobs(
            [(
                "blob-audio-1".to_string(),
                std::task::Poll::Ready(Some(replaced)),
            )],
            cx,
        );
    });
    session.draw();
    assert!(host.stop_calls().contains(&k2));
    assert_eq!(
        session.view(|v, _| v.audio.ref_table_build_count()),
        builds_before
    );
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    let k3 = session.view(|v, _| v.audio.active_key("b-audio").unwrap());
    assert_ne!(k2.content_hash, k3.content_hash);
}

#[test]
fn audio_r2_auto_wakeup_preemption_host_swap_and_async_play_failure() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());
    let s1 = AudioSession::open(audio_doc(true, true), PlaygroundTheme::Light);
    let s2 = AudioSession::open(audio_doc(true, true), PlaygroundTheme::Light);

    s1.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    s1.draw();
    let old_k1 = s1.view(|v, _| v.audio.active_key("b-audio").unwrap());
    assert!(s1.view(|v, _| v.audio.has_active_tick_timer()));

    s2.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    s1._platform.run_until_parked();
    assert!(!s1.view(|v, _| v.audio.has_active_tick_timer()));

    let k2 = s2.view(|v, _| v.audio.active_key("b-audio").unwrap());
    host.fail_play(&old_k1, "stale error");
    assert_eq!(host.rejected_stale_calls(), 0);
    s1.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    host.fail_play(&old_k1, "stale error after replay");
    assert!(host.rejected_stale_calls() >= 1);

    host.fail_play(&k2, "decode error");
    s2._platform.run_until_parked();
    s2.draw();
    let (is_ready, can_reload) = s2.view(|v, _| {
        let ui = v.audio.ui_state().unwrap();
        let entry = ui.get("b-audio").unwrap();
        (entry.is_ready, entry.can_reload)
    });
    assert!(!is_ready);
    assert!(can_reload);

    let sid1 = s1.view(|v, _| v.audio.scope_id());
    let sid2 = s2.view(|v, _| v.audio.scope_id());
    blocksuite_editor::block_flow::register_audio_playback_host(None);
    s1._platform.run_until_parked();
    s2._platform.run_until_parked();
    let released = host.release_scope_calls();
    assert!(released.contains(&sid1));
    assert!(released.contains(&sid2));
}

#[test]
fn audio_r2_active_note_touch_scrub_and_first_seek_preserves_rate() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());
    let session = AudioSession::open(audio_doc(true, true), PlaygroundTheme::Light);

    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::SetRate(2.0),
    });
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::SeekStart(0.5),
    });
    session.view(|v, cx| {
        let _ = v.handle_audio_scrub_up(cx);
    });
    let key = session.view(|v, _| v.audio.active_key("b-audio").unwrap());
    assert!((host.playback_snapshot(&key).rate - 2.0).abs() < 0.01);

    let note_id = session.view(|v, cx| {
        v.set_mode_immediate(PlaygroundMode::Edgeless, cx);
        v.page_snapshot()
            .and_then(|s| s.root.as_ref())
            .and_then(|r| r.children.first())
            .map(|n| n.id.clone())
            .expect("note id")
    });
    session.draw();
    session.view(|v, cx| {
        v.edgeless.authoring.inline_edit =
            Some(crate::edgeless::EdgelessInlineEdit::SpatialBlock {
                block_id: note_id,
                is_note: true,
                created_new: false,
            });
        cx.notify();
    });
    session.draw();

    let (wf_x0, wf_x1, wf_y, pan_before) = session.view(|v, _| {
        let (nid, true) = v.edgeless.authoring.editing_spatial_block().unwrap() else {
            panic!("not editing note");
        };
        let item = v
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|it| it.id == nid)
            .unwrap();
        let layout = v.edgeless.cached_block_layout(nid, true).unwrap();
        let blk = layout.block("b-audio").unwrap();
        let ctrl = blk.body.audio_controls().unwrap();
        let wf = ctrl.waveform_rect.translated(blk.x, blk.y);
        let vp_origin = ui::point(
            v.pane_origin().x,
            v.pane_origin().y + ui::px(v.topbar_height()),
        );
        let to_screen = |lx: f32, ly: f32| {
            let wx = item.rect.x + (lx + crate::edgeless::NOTE_CARD_PADDING) * item.scale;
            let wy = item.rect.y + (ly + crate::edgeless::NOTE_CARD_PADDING) * item.scale;
            v.edgeless
                .camera
                .world_to_screen(ui::point(ui::px(wx), ui::px(wy)), vp_origin)
        };
        let p0 = to_screen(wf.x + wf.w * 0.25, wf.y + wf.h * 0.5);
        let p1 = to_screen(wf.x + wf.w * 0.75, wf.y + wf.h * 0.5);
        (
            f32::from(p0.x),
            f32::from(p1.x),
            f32::from(p0.y),
            (v.edgeless.camera.pan_x, v.edgeless.camera.pan_y),
        )
    });
    let tid = ui::TouchId(9);
    for (phase, pos) in [
        (
            ui::TouchPhase::Started,
            ui::point(ui::px(wf_x0), ui::px(wf_y)),
        ),
        (
            ui::TouchPhase::Moved,
            ui::point(ui::px(wf_x1), ui::px(wf_y)),
        ),
        (
            ui::TouchPhase::Ended,
            ui::point(ui::px(wf_x1), ui::px(wf_y)),
        ),
    ] {
        session
            .headless
            .dispatch_input(ui::PlatformInput::Touch(ui::TouchEvent {
                id: tid,
                phase,
                position: pos,
                predicted_position: None,
                force: None,
                timestamp_ms: Some(0),
            }));
        session.draw();
    }
    let (pan_after, pos_after) = session.view(|v, _| {
        let k = v.audio.active_key("b-audio").unwrap();
        (
            (v.edgeless.camera.pan_x, v.edgeless.camera.pan_y),
            host.playback_snapshot(&k).position_secs,
        )
    });
    assert_eq!(pan_before, pan_after);
    assert!(pos_after > 25.0);
}

#[test]
fn audio_r3_tall_edgeless_note_skips_offscreen_audio_and_recovers_on_pan() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());
    let mut state = DocState::new("tall-note-edgeless", 51).expect("doc");
    state
        .workspace
        .create_page(HOME_PAGE_ID, "Tall Note", 1)
        .expect("page");
    {
        let page = state.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        page.add_block(
            "p-root",
            BlockSpec::Page {
                title: "Tall Note".into(),
            },
            None,
            None,
            1,
        )
        .expect("root");
        page.add_block(
            "p-tall-note",
            BlockSpec::Note {
                xywh: Some("[0,0,640,2400]".to_string()),
            },
            Some("p-root"),
            None,
            2,
        )
        .expect("note");
        for i in 0..60 {
            page.add_block(
                &format!("p-top-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Top line {i}"),
                },
                Some("p-tall-note"),
                None,
                10 + i as u64,
            )
            .expect("para");
        }
        page.add_block(
            "b-bottom-audio",
            BlockSpec::Attachment {
                name: "bottom.opus".to_string(),
                size: 4096,
                mime_type: "audio/opus".to_string(),
                source_id: "blob-bottom".to_string(),
                caption: String::new(),
                embed: true,
            },
            Some("p-tall-note"),
            None,
            200,
        )
        .expect("audio");
    }
    state
        .blobs
        .insert("blob-bottom".to_string(), Arc::new(vec![1u8; 64]));
    let session = AudioSession::open(state, PlaygroundTheme::Light);
    session.view(|v, cx| {
        v.set_mode_immediate(PlaygroundMode::Edgeless, cx);
        v.edgeless.camera.zoom = 1.0;
        v.edgeless.camera.pan_x = -100.0;
        v.edgeless.camera.pan_y = 0.0;
        v.edgeless.camera_initialized = true;
    });
    session.draw();
    assert!(
        host.probe_calls()
            .iter()
            .all(|k| k.source_id != "blob-bottom")
    );
    assert!(!session.view(|v, _| v.audio.has_active_tick_timer()));

    session.view(|v, cx| {
        v.edgeless.camera.pan_y = 1800.0;
        cx.notify();
    });
    session.draw();
    assert!(
        host.probe_calls()
            .iter()
            .any(|k| k.source_id == "blob-bottom")
    );
    let ready = session.view(|v, _| {
        v.audio
            .edgeless_paints()
            .and_then(|m| m.get("b-bottom-audio"))
            .is_some_and(|p| matches!(p.probe, AudioProbeViewState::Ready(_)))
    });
    assert!(ready);
}

#[test]
fn audio_r3_host_toggle_invalidates_layout_and_directed_probe_wakeup() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());
    let session = AudioSession::open(audio_doc(true, false), PlaygroundTheme::Light);
    let height = |s: &AudioSession| -> f32 {
        s.view(|v, _| {
            v.layout
                .as_ref()
                .unwrap()
                .1
                .block("b-audio")
                .unwrap()
                .body
                .height
        })
    };
    assert_eq!(height(&session), AUDIO_CARD_HEIGHT);

    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    let (env_before_tick, layout_before_tick) =
        session.view(|v, _| (v.env_rev, Rc::clone(&v.layout.as_ref().unwrap().1)));
    session._platform.advance_clock(Duration::from_millis(250));
    session._platform.run_until_parked();
    session.draw();
    let (env_after_tick, layout_after_tick) =
        session.view(|v, _| (v.env_rev, Rc::clone(&v.layout.as_ref().unwrap().1)));
    assert_eq!(env_before_tick, env_after_tick);
    assert!(Rc::ptr_eq(&layout_before_tick, &layout_after_tick));

    blocksuite_editor::block_flow::register_audio_playback_host(None);
    session._platform.run_until_parked();
    session.draw();
    assert_eq!(height(&session), 64.0);

    blocksuite_editor::block_flow::register_audio_playback_host(Some(host.clone()));
    session._platform.run_until_parked();
    session.draw();
    assert_eq!(height(&session), AUDIO_CARD_HEIGHT);

    // Directed resolve_probe wakes only the waiting view and skips unrelated views.
    host.set_probe("blob-pending", AudioProbeResult::Pending);
    let mut waiting_doc = audio_doc_named("wait.opus", "audio/opus", true, false);
    {
        let page = waiting_doc
            .workspace
            .ensure_page(HOME_PAGE_ID)
            .expect("page");
        page.add_block(
            "b-wait",
            BlockSpec::Attachment {
                name: "wait.opus".to_string(),
                size: 512,
                mime_type: "audio/opus".to_string(),
                source_id: "blob-pending".to_string(),
                caption: String::new(),
                embed: true,
            },
            Some("p-note"),
            None,
            20,
        )
        .expect("wait");
    }
    waiting_doc
        .blobs
        .insert("blob-pending".to_string(), Arc::new(vec![2u8; 32]));
    let waiting = AudioSession::open(waiting_doc, PlaygroundTheme::Light);
    let unrelated = AudioSession::open(audio_doc(true, false), PlaygroundTheme::Light);
    let waiting_before = waiting.view(|v, _| v.audio.wakeup_count());
    let unrelated_before = unrelated.view(|v, _| v.audio.wakeup_count());
    host.resolve_probe(
        "blob-pending",
        AudioProbeResult::Ready(MockAudioPlaybackHost::demo_metadata()),
    );
    waiting._platform.run_until_parked();
    unrelated._platform.run_until_parked();
    assert!(waiting.view(|v, _| v.audio.wakeup_count()) > waiting_before);
    assert_eq!(
        unrelated.view(|v, _| v.audio.wakeup_count()),
        unrelated_before
    );
}

#[test]
fn audio_r3_host_detach_reattach_preserves_snapshot_refs_and_recovers_without_set_document() {
    let host_a = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host_a.clone());
    let session = AudioSession::open(audio_doc(true, false), PlaygroundTheme::Light);
    let height = |s: &AudioSession| -> f32 {
        s.view(|v, _| {
            v.layout
                .as_ref()
                .unwrap()
                .1
                .block("b-audio")
                .unwrap()
                .body
                .height
        })
    };
    let scope_id = session.view(|v, _| v.audio.scope_id());
    assert_eq!(height(&session), AUDIO_CARD_HEIGHT);
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    session.draw();
    assert!(session.view(|v, _| v.audio.active_key("b-audio").is_some()));

    // Some(A) -> None: release old scope, fall back to 64px card, keep snapshot ref table intact.
    blocksuite_editor::block_flow::register_audio_playback_host(None);
    session._platform.run_until_parked();
    session.draw();
    assert!(host_a.release_scope_calls().contains(&scope_id));
    assert_eq!(height(&session), 64.0);
    assert!(session.view(|v, _| v.audio.has_audio_blocks()));
    assert!(session.view(|v, _| v.audio.blob_ref_kinds_for("blob-audio-1").by_audio));

    // None -> Some(A) without calling set_document: restore 112px card, playback, and blob invalidation.
    blocksuite_editor::block_flow::register_audio_playback_host(Some(host_a.clone()));
    session._platform.run_until_parked();
    session.draw();
    assert_eq!(height(&session), AUDIO_CARD_HEIGHT);
    assert!(session.view(|v, _| {
        v.audio
            .ui_state()
            .and_then(|m| m.get("b-audio").map(|u| u.is_ready))
            .unwrap_or(false)
    }));
    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    session.draw();
    let key = session.view(|v, _| v.audio.active_key("b-audio").unwrap());
    assert_eq!(
        host_a.playback_snapshot(&key).state,
        AudioPlayState::Playing
    );

    session.view(|v, cx| {
        v.set_embedded_image_blobs(
            [(
                "blob-audio-1".to_string(),
                std::task::Poll::Ready(Some(vec![0x55u8; 64])),
            )],
            cx,
        );
    });
    assert!(host_a.stop_calls().contains(&key));
    assert!(
        host_a
            .invalidate_calls()
            .iter()
            .any(|k| k.source_id == "blob-audio-1")
    );

    // Edgeless sync must also still recognize audio blocks after detach/reattach.
    session.view(|v, cx| v.set_mode_immediate(PlaygroundMode::Edgeless, cx));
    session.draw();
    assert!(session.view(|v, _| {
        v.audio
            .edgeless_paints()
            .and_then(|m| m.get("b-audio"))
            .is_some_and(|p| matches!(p.probe, AudioProbeViewState::Ready(_)))
    }));
}

#[test]
fn audio_r3_host_direct_swap_transfers_ownership_and_preserves_snapshot_refs() {
    let host_a = MockAudioPlaybackHost::new();
    let host_b = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host_a.clone());
    let session = AudioSession::open(audio_doc(true, false), PlaygroundTheme::Light);
    let scope_id = session.view(|v, _| v.audio.scope_id());

    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    session.draw();
    assert!(session.view(|v, _| v.audio.active_key("b-audio").is_some()));

    // Some(A) -> Some(B) without set_document: release A, probe and play on B, keep ref table.
    blocksuite_editor::block_flow::register_audio_playback_host(Some(host_b.clone()));
    session._platform.run_until_parked();
    session.draw();
    assert!(host_a.release_scope_calls().contains(&scope_id));
    assert!(session.view(|v, _| v.audio.has_audio_blocks()));
    assert!(session.view(|v, _| v.audio.blob_ref_kinds_for("blob-audio-1").by_audio));
    assert!(
        host_b
            .probe_calls()
            .iter()
            .any(|k| k.source_id == "blob-audio-1")
    );
    assert!(session.view(|v, _| {
        v.audio
            .ui_state()
            .and_then(|m| m.get("b-audio").map(|u| u.is_ready))
            .unwrap_or(false)
    }));

    session.overlay(OverlayEvent::Audio {
        block_id: "b-audio".to_string(),
        action: AudioOverlayAction::TogglePlay,
    });
    session.draw();
    let key_b = session.view(|v, _| v.audio.active_key("b-audio").unwrap());
    assert_eq!(
        host_b.playback_snapshot(&key_b).state,
        AudioPlayState::Playing
    );

    session.view(|v, cx| {
        v.set_embedded_image_blobs(
            [(
                "blob-audio-1".to_string(),
                std::task::Poll::Ready(Some(vec![0x77u8; 64])),
            )],
            cx,
        );
    });
    assert!(host_b.stop_calls().contains(&key_b));
    assert!(
        host_b
            .invalidate_calls()
            .iter()
            .any(|k| k.source_id == "blob-audio-1")
    );
}
