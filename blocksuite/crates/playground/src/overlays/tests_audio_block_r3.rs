//! Host-confirmed missing blobs of embedded audio attachments: the cloud failed-blob set and
//! the switch to host-managed blobs.

use std::{collections::BTreeSet, sync::Arc, task::Poll};

use blocksuite_playground_doc::schema::BlockSpec;

use crate::{
    DocState, HOME_PAGE_ID, PlaygroundTheme,
    block_flow::{AudioProbeViewState, ImageSlot},
    overlays::{
        MockAudioPlaybackHost,
        tests_audio_block::{AudioHostGuard, AudioSession, audio_doc},
    },
};

const SRC: &str = "blob-audio-1";

fn failed(sources: &[&str]) -> BTreeSet<String> {
    sources.iter().map(|s| s.to_string()).collect()
}

/// The audio document without the bytes of `blob-audio-1`, plus the blocks of `extra`.
fn doc_without_bytes(extra: impl FnOnce(&mut DocState)) -> DocState {
    let mut state = audio_doc(true, false);
    state.blobs.remove(SRC);
    extra(&mut state);
    state
}

fn add_block(state: &mut DocState, id: &str, spec: BlockSpec, now_ms: u64) {
    let page = state.workspace.ensure_page(HOME_PAGE_ID).expect("page");
    page.add_block(id, spec, Some("p-note"), None, now_ms)
        .expect("block");
}

fn probe(session: &AudioSession, block_id: &str) -> Option<AudioProbeViewState> {
    session.draw();
    session.view(|v, _| v.audio.page_probe(block_id))
}

fn is_failed(state: Option<AudioProbeViewState>) -> bool {
    matches!(state, Some(AudioProbeViewState::Failed(_)))
}

fn reconcile(session: &AudioSession, sources: &[&str]) -> bool {
    session.view(|v, cx| v.reconcile_host_failed_image_blobs(&failed(sources), cx))
}

fn host_managed_session(doc: DocState) -> AudioSession {
    let session = AudioSession::open(doc, PlaygroundTheme::Light);
    session.view(|v, cx| v.set_host_manages_blobs(true, cx));
    session
}

#[test]
fn audio_r3_failed_cloud_blob_fails_an_audio_only_source_once() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());
    let session = host_managed_session(doc_without_bytes(|_| {}));
    assert_eq!(
        probe(&session, "b-audio"),
        Some(AudioProbeViewState::Loading)
    );

    assert!(reconcile(&session, &[SRC]));
    assert!(is_failed(probe(&session, "b-audio")));
    assert!(
        session.view(|v, _| v.images.get(SRC).is_none()),
        "audio takes no image slot"
    );
    assert!(session.view(|v, _| v.audio.has_host_confirmed_missing()));

    let (stops, invalidates) = (host.stop_calls().len(), host.invalidate_calls().len());
    assert!(!reconcile(&session, &[SRC]), "the same set changes nothing");
    assert_eq!(
        (host.stop_calls().len(), host.invalidate_calls().len()),
        (stops, invalidates)
    );
    assert!(is_failed(probe(&session, "b-audio")));
}

#[test]
fn audio_r3_shared_source_keeps_its_player_across_image_relayout_fails_revokes_and_recovers() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());
    let doc = doc_without_bytes(|state| {
        add_block(
            state,
            "b-image",
            BlockSpec::Image {
                source_id: SRC.into(),
                caption: String::new(),
                width: 320.0,
                height: 200.0,
                xywh: None,
            },
            20,
        );
    });
    let session = host_managed_session(doc);
    let image_unavailable =
        |s: &AudioSession| s.view(|v, _| matches!(v.images.get(SRC), Some(ImageSlot::Unavailable)));

    // An image state change lays the page out again and keeps the audio player.
    assert_eq!(
        probe(&session, "b-audio"),
        Some(AudioProbeViewState::Loading)
    );
    assert!(reconcile(&session, &[SRC]));
    assert!(is_failed(probe(&session, "b-audio")));
    assert!(image_unavailable(&session));

    // Another session reports no failure: both go back to Loading.
    assert!(reconcile(&session, &[]));
    assert_eq!(
        probe(&session, "b-audio"),
        Some(AudioProbeViewState::Loading)
    );
    assert!(!image_unavailable(&session));
    assert!(!session.view(|v, _| v.audio.has_host_confirmed_missing()));

    // A new failure, then the bytes arrive: the audio is ready again.
    assert!(reconcile(&session, &[SRC]));
    assert!(is_failed(probe(&session, "b-audio")));
    session.view(|v, cx| {
        v.state.blobs.extend_synced([(
            SRC.to_string(),
            Arc::new(b"OggS-fake-opus-payload".to_vec()),
        )]);
        v.reconcile_host_failed_image_blobs(&failed(&[SRC]), cx);
        cx.notify();
    });
    assert!(matches!(
        probe(&session, "b-audio"),
        Some(AudioProbeViewState::Ready(_))
    ));
    assert!(!session.view(|v, _| v.audio.has_host_confirmed_missing()));
}

#[test]
fn audio_r3_host_managed_blobs_clear_offline_missing_and_keep_host_confirmed_missing() {
    let host = MockAudioPlaybackHost::new();
    let _guard = AudioHostGuard::with(host.clone());
    let doc = doc_without_bytes(|state| {
        add_block(
            state,
            "b-audio-2",
            BlockSpec::Attachment {
                name: "second.opus".to_string(),
                size: 1024,
                mime_type: "audio/opus".to_string(),
                source_id: "blob-audio-2".to_string(),
                caption: String::new(),
                embed: true,
            },
            20,
        );
    });
    // Without a room or a host, the view marks both sources missing itself.
    let session = AudioSession::open(doc, PlaygroundTheme::Light);
    assert!(is_failed(probe(&session, "b-audio")));
    assert!(is_failed(probe(&session, "b-audio-2")));

    session.view(|v, cx| v.set_host_manages_blobs(true, cx));
    assert_eq!(
        probe(&session, "b-audio"),
        Some(AudioProbeViewState::Loading)
    );
    assert_eq!(
        probe(&session, "b-audio-2"),
        Some(AudioProbeViewState::Loading)
    );

    // The host confirms one source missing. That one stays failed across a host switch.
    session.view(|v, cx| {
        v.set_embedded_image_blobs([("blob-audio-2".to_string(), Poll::Ready(None))], cx)
    });
    assert!(is_failed(probe(&session, "b-audio-2")));
    session.view(|v, cx| v.set_host_manages_blobs(false, cx));
    assert!(is_failed(probe(&session, "b-audio")));
    session.view(|v, cx| v.set_host_manages_blobs(true, cx));
    assert_eq!(
        probe(&session, "b-audio"),
        Some(AudioProbeViewState::Loading)
    );
    assert!(is_failed(probe(&session, "b-audio-2")));
}
