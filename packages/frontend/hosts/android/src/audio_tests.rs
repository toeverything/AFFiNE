use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use playground::block_flow::{
    AudioMetadata, AudioPlayState, AudioPlaybackHost, AudioPlaybackKey, AudioPlaybackSnapshot,
    AudioProbeResult, AudioResourceKey, subscribe_audio_wakeup,
};

use crate::{
    audio::{AndroidAudioPlaybackHost, AudioHostCommand, AudioToken, CommandKind, PlaybackEvent},
    audio_cache::{Cache, Probe},
};

fn resource_key(key: &AudioPlaybackKey) -> AudioResourceKey {
    AudioResourceKey {
        scope_id: key.scope_id,
        source_id: key.source_id.clone(),
        content_hash: key.content_hash,
    }
}

fn resource(scope_id: u64, id: u64) -> AudioResourceKey {
    AudioResourceKey {
        scope_id,
        source_id: format!("blob-{id}"),
        content_hash: id,
    }
}

fn playback(key: &AudioResourceKey, play_seq: u64) -> AudioPlaybackKey {
    AudioPlaybackKey {
        scope_id: key.scope_id,
        block_id: "block".into(),
        source_id: key.source_id.clone(),
        content_hash: key.content_hash,
        play_seq,
    }
}

fn meta() -> AudioMetadata {
    AudioMetadata {
        duration_secs: 8.0,
        waveform: Arc::from([0.25, 1.0]),
    }
}

fn next(host: &AndroidAudioPlaybackHost, kind: CommandKind) -> AudioHostCommand {
    let command = host.next_command(true).unwrap();
    assert_eq!(command.kind, kind);
    command
}

#[test]
fn host_probes_plays_seeks_changes_rate_pauses_ends_fails_and_stops() {
    let host = AndroidAudioPlaybackHost::default();
    let key = resource(101, 1);
    let bytes = Arc::new(vec![1, 0, 2]);
    assert_eq!(
        host.probe_audio(&key, "audio/wav", &bytes),
        AudioProbeResult::Pending
    );
    assert!(!host.has_commands(false));
    let probe = next(&host, CommandKind::Probe).token;
    assert!(Arc::ptr_eq(&host.resource_bytes(probe).unwrap(), &bytes));
    assert!(host.deliver_probe(probe, Some(meta())));
    assert_eq!(
        host.probe_audio(&key, "audio/wav", &bytes),
        AudioProbeResult::Ready(meta())
    );
    assert!(host.resource_bytes(probe).is_none());

    let seek_only = playback(&key, 1);
    host.seek(&seek_only, 2.0);
    assert_eq!(
        host.playback_snapshot(&seek_only).state,
        AudioPlayState::Paused
    );
    assert_eq!(host.playback_snapshot(&seek_only).position_secs, 2.0);
    assert!(!host.has_commands(true));

    let first = playback(&key, 2);
    host.play(&first, "audio/wav", &bytes, 2.0, 1.0);
    let play = next(&host, CommandKind::Play);
    assert_eq!(play.position_secs, 2.0);
    assert!(Arc::ptr_eq(
        &host.resource_bytes(play.token).unwrap(),
        &bytes
    ));
    host.seek(&first, 10.0);
    assert_eq!(next(&host, CommandKind::Seek).position_secs, 8.0);
    host.set_rate(&first, 8.0);
    assert_eq!(next(&host, CommandKind::SetRate).rate, 3.0);
    assert!(host.deliver_playback(play.token, PlaybackEvent::Playing, 3.0, 8.0, 3.0));
    host.pause(&first);
    assert_eq!(next(&host, CommandKind::Pause).token, play.token);
    assert!(host.deliver_playback(play.token, PlaybackEvent::Paused, 3.25, 8.0, 3.0));
    assert_eq!(host.playback_snapshot(&first).position_secs, 3.25);
    assert!(!host.deliver_playback(play.token, PlaybackEvent::Paused, 0.0, 8.0, 3.0));

    for (seq, event, expected_state, expected_error) in [
        (3, PlaybackEvent::Ended, AudioPlayState::Stopped, None),
        (
            4,
            PlaybackEvent::Failed,
            AudioPlayState::Failed,
            Some("Failed to play audio"),
        ),
        (
            5,
            PlaybackEvent::Unavailable,
            AudioPlayState::Failed,
            Some("Audio playback unavailable"),
        ),
    ] {
        let key = playback(&key, seq);
        host.play(&key, "audio/wav", &bytes, 3.25, 1.5);
        let play = next(&host, CommandKind::Play).token;
        assert!(host.deliver_playback(play, event, 3.5, 8.0, 1.5));
        let snapshot = host.playback_snapshot(&key);
        assert_eq!(snapshot.state, expected_state);
        assert_eq!(snapshot.error.as_deref(), expected_error);
        if expected_state == AudioPlayState::Stopped {
            assert_eq!(snapshot.position_secs, 8.0);
        }
        host.stop(&key);
        assert_eq!(next(&host, CommandKind::Stop).token, play);
        assert_eq!(
            host.playback_snapshot(&key),
            AudioPlaybackSnapshot::default()
        );
    }
}

#[test]
fn new_scope_preempts_playback_and_rejects_old_scope_resource_and_play_callbacks() {
    let host = AndroidAudioPlaybackHost::default();
    let bytes = Arc::new(vec![3, 2, 1]);
    let a = playback(&resource(201, 1), 1);
    let b = playback(&resource(202, 2), 1);

    host.play(&a, "audio/ogg", &bytes, 0.0, 1.0);
    let old = next(&host, CommandKind::Play).token;
    assert!(host.deliver_playback(old, PlaybackEvent::Playing, 1.25, 8.0, 1.0));
    host.play(&b, "audio/ogg", &bytes, 0.0, 1.0);
    assert_eq!(next(&host, CommandKind::Pause).token, old);
    let active = next(&host, CommandKind::Play).token;
    assert_eq!(host.playback_snapshot(&a).state, AudioPlayState::Paused);
    assert_eq!(host.playback_snapshot(&a).position_secs, 1.25);
    assert_eq!(host.playback_snapshot(&b).state, AudioPlayState::Playing);
    for stale in [
        old,
        AudioToken {
            scope: old.scope,
            ..active
        },
        AudioToken {
            resource: old.resource,
            ..active
        },
        AudioToken {
            play: active.play + 1,
            ..active
        },
    ] {
        assert!(!host.deliver_playback(stale, PlaybackEvent::Playing, 5.0, 8.0, 1.0));
    }

    host.release_scope(a.scope_id);
    assert_eq!(
        next(&host, CommandKind::ReleaseScope).token.scope,
        a.scope_id
    );
    assert!(!host.deliver_playback(old, PlaybackEvent::Paused, 2.0, 8.0, 1.0));
    assert_eq!(host.playback_snapshot(&a).state, AudioPlayState::Idle);
    assert_eq!(host.playback_snapshot(&b).state, AudioPlayState::Playing);

    host.invalidate(&resource_key(&b));
    assert_eq!(
        next(&host, CommandKind::Invalidate).token.resource,
        active.resource
    );
    assert!(host.resource_bytes(active).is_none());
    assert!(!host.deliver_playback(active, PlaybackEvent::Ended, 8.0, 8.0, 1.0));
    host.play(&b, "audio/ogg", &bytes, 0.0, 1.0);
    assert!(!host.has_commands(true));
}

#[test]
fn invalidation_rotates_probe_identity_and_scope_release_drops_pending_probes() {
    let host = AndroidAudioPlaybackHost::default();
    let bytes = Arc::new(vec![1]);
    let key = resource(301, 1);
    host.probe_audio(&key, "audio/wav", &bytes);
    let old = next(&host, CommandKind::Probe).token;
    host.invalidate(&key);
    assert_eq!(next(&host, CommandKind::Invalidate).token, old);
    next(&host, CommandKind::Invalidate);
    host.probe_audio(&key, "audio/wav", &bytes);
    let retry = next(&host, CommandKind::Probe).token;
    assert_ne!(old.resource, retry.resource);
    assert!(!host.deliver_probe(old, Some(meta())));
    assert!(host.deliver_probe(retry, None));
    assert_eq!(
        host.probe_audio(&key, "audio/wav", &bytes),
        AudioProbeResult::Failed("Unsupported or corrupted audio".into())
    );

    let pending = resource(301, 2);
    host.probe_audio(&pending, "audio/wav", &bytes);
    let probe = next(&host, CommandKind::Probe).token;
    host.release_scope(key.scope_id);
    next(&host, CommandKind::ReleaseScope);
    assert!(!host.deliver_probe(probe, Some(meta())));
    assert!(host.resource_bytes(probe).is_none());
}

#[test]
fn resource_lru_enforces_count_and_byte_limits_without_evicting_active_or_pending_bytes() {
    for (item_size, capacity) in [(1, 32), (64 * 1024 * 1024, 4)] {
        let mut cache = Cache::default();
        let bytes = Arc::new(vec![0; item_size]);
        let active = cache.admit(&resource(401, 0), &bytes, None);
        let pending = resource(401, 1);
        assert!(cache.admit(&pending, &bytes, active).is_some());
        let probe = cache.new_id();
        cache.probes.push_back(Probe {
            key: pending.clone(),
            id: probe,
            result: AudioProbeResult::Pending,
        });
        for index in 2..capacity {
            assert!(cache.admit(&resource(401, index), &bytes, active).is_some());
        }
        // A hit moves the cached source behind the least recently used eligible source.
        assert!(cache.admit(&resource(401, 2), &bytes, active).is_some());
        assert!(
            cache
                .admit(&resource(401, capacity), &bytes, active)
                .is_some()
        );

        assert_eq!(cache.resources.len(), capacity as usize);
        assert_eq!(cache.resource_bytes, item_size * capacity as usize);
        for key in [resource(401, 0), pending, resource(401, 2)] {
            assert!(cache.resources.iter().any(|item| item.key == key));
        }
        assert!(
            !cache
                .resources
                .iter()
                .any(|item| item.key == resource(401, 3))
        );
    }
}

#[test]
fn full_probe_cache_evicts_oldest_completed_result_and_keeps_pending_generation() {
    let mut cache = Cache::default();
    for id in 0..256 {
        cache.probes.push_back(Probe {
            key: resource(501, id),
            id,
            result: AudioProbeResult::Pending,
        });
    }
    assert!(!cache.make_probe_room());
    assert_eq!(cache.probes.len(), 256);
    cache.probes[1].result = AudioProbeResult::Ready(meta());
    cache.probes[2].result = AudioProbeResult::Ready(meta());
    assert!(cache.make_probe_room());
    assert_eq!(cache.probes.len(), 255);
    assert_eq!(cache.probes[0].id, 0);
    assert_eq!(cache.probes[0].result, AudioProbeResult::Pending);
    assert_eq!(cache.probes[1].id, 2);
}

#[test]
fn lifecycle_pause_keeps_sampled_position_notifies_after_unlock_and_drops_pending_play() {
    let host = Arc::new(AndroidAudioPlaybackHost::default());
    let bytes = Arc::new(vec![1]);
    let key = playback(&resource(601, 0), 1);
    host.play(&key, "audio/wav", &bytes, 0.0, 1.0);
    let active = next(&host, CommandKind::Play).token;
    let updated = Arc::new(AtomicBool::new(false));
    let _wakeup = subscribe_audio_wakeup(
        key.scope_id,
        Arc::new({
            let host = host.clone();
            let key = key.clone();
            let updated = updated.clone();
            move || {
                let snap = host.playback_snapshot(&key);
                if snap.state == AudioPlayState::Paused && snap.position_secs == 2.5 {
                    updated.store(true, Ordering::Relaxed);
                }
            }
        }),
    );
    assert!(host.pause_active_for_lifecycle(Some((active, 2.5))));
    assert!(updated.load(Ordering::Relaxed));
    assert!(!host.deliver_playback(active, PlaybackEvent::Playing, 3.0, 8.0, 1.0));
    assert!(!host.pause_active_for_lifecycle(None));

    let second = playback(&resource_key(&key), 2);
    host.play(&second, "audio/wav", &bytes, 2.5, 1.0);
    assert!(host.pause_active_for_lifecycle(Some((active, 7.5))));
    assert_eq!(host.playback_snapshot(&second).position_secs, 2.5);
    assert_eq!(
        host.playback_snapshot(&second).state,
        AudioPlayState::Paused
    );
    assert!(!host.has_commands(true));
}

#[test]
fn explicit_play_displaces_pending_probes_at_byte_and_entry_limits() {
    crate::audio::install();
    for (item_size, probe_count) in [(130 * 1024 * 1024, 1), (1, 32), (64 * 1024 * 1024, 4)] {
        let host = AndroidAudioPlaybackHost::default();
        let bytes = Arc::new(vec![0; item_size]);
        let ready = resource(710, 1);
        assert_eq!(
            host.probe_audio(&ready, "audio/wav", &bytes),
            AudioProbeResult::Pending
        );
        let ready_probe = next(&host, CommandKind::Probe).token;
        assert!(host.deliver_probe(ready_probe, Some(meta())));

        let pending = resource(711, 2);
        host.probe_audio(&pending, "audio/wav", &bytes);
        let in_flight = next(&host, CommandKind::Probe).token;
        for index in 1..probe_count {
            host.probe_audio(&resource(712, index), "audio/wav", &bytes);
        }
        let key = playback(&ready, 1);
        host.play(&key, "audio/wav", &bytes, 0.0, 1.0);
        assert_eq!(next(&host, CommandKind::Invalidate).token, in_flight);
        let active = next(&host, CommandKind::Play).token;
        assert!(host.resource_bytes(active).is_some());
        assert!(host.resource_bytes(in_flight).is_none());
        assert!(!host.deliver_probe(in_flight, Some(meta())));
        assert_eq!(host.playback_snapshot(&key).state, AudioPlayState::Playing);

        let evicted_woke = Arc::new(AtomicBool::new(false));
        let unrelated_woke = Arc::new(AtomicBool::new(false));
        let subscribe = |scope, woke: Arc<AtomicBool>| {
            subscribe_audio_wakeup(scope, Arc::new(move || woke.store(true, Ordering::Relaxed)))
        };
        let _evicted = subscribe(pending.scope_id, evicted_woke.clone());
        let _unrelated = subscribe(713, unrelated_woke.clone());
        host.pause(&key);
        assert!(evicted_woke.load(Ordering::Relaxed));
        assert!(!unrelated_woke.load(Ordering::Relaxed));
        assert_eq!(next(&host, CommandKind::Pause).token, active);
        host.probe_audio(&pending, "audio/wav", &bytes);
        let retry = std::iter::from_fn(|| host.next_command(true))
            .find(|cmd| cmd.token.scope == pending.scope_id)
            .unwrap();
        assert_eq!(retry.kind, CommandKind::Probe);
        assert_ne!(retry.token, in_flight);
    }
}

#[test]
fn invalid_playback_preserves_active_player_and_valid_large_play_switches_owners() {
    let host = AndroidAudioPlaybackHost::default();
    let bytes = Arc::new(vec![0; 130 * 1024 * 1024]);
    let current = playback(&resource(721, 1), 1);
    host.play(&current, "audio/wav", &bytes, 2.0, 1.0);
    let active = next(&host, CommandKind::Play).token;

    for invalid in [
        Arc::new(Vec::new()),
        Arc::new(vec![0; 256 * 1024 * 1024 + 1]),
    ] {
        let other = playback(&resource(722, 1), if invalid.is_empty() { 1 } else { 2 });
        host.play(&other, "audio/wav", &invalid, 0.0, 1.0);
        assert_eq!(host.playback_snapshot(&other).state, AudioPlayState::Failed);
        assert_eq!(
            host.playback_snapshot(&current).state,
            AudioPlayState::Playing
        );
        assert!(host.resource_bytes(active).is_some());
        assert!(!host.has_commands(true));
    }

    let replacement = playback(&resource(723, 1), 1);
    host.play(&replacement, "audio/wav", &bytes, 0.0, 1.0);
    assert_eq!(next(&host, CommandKind::Pause).token, active);
    let next_active = next(&host, CommandKind::Play).token;
    assert!(host.resource_bytes(next_active).is_some());
    assert_eq!(
        host.playback_snapshot(&current).state,
        AudioPlayState::Paused
    );
}

#[test]
fn switching_to_smaller_audio_wakes_a_probe_blocked_by_the_previous_player() {
    crate::audio::install();
    let host = AndroidAudioPlaybackHost::default();
    let large = Arc::new(vec![0; 130 * 1024 * 1024]);
    let previous = playback(&resource(731, 1), 1);
    host.play(&previous, "audio/wav", &large, 0.0, 1.0);
    let previous_token = next(&host, CommandKind::Play).token;

    let waiting = resource(733, 1);
    let woke = Arc::new(AtomicBool::new(false));
    let _subscription = subscribe_audio_wakeup(
        waiting.scope_id,
        Arc::new({
            let woke = woke.clone();
            move || woke.store(true, Ordering::Relaxed)
        }),
    );
    assert_eq!(
        host.probe_audio(&waiting, "audio/wav", &large),
        AudioProbeResult::Pending
    );
    assert!(!host.has_commands(true));
    assert!(!woke.load(Ordering::Relaxed));

    let small = playback(&resource(732, 1), 1);
    host.play(&small, "audio/wav", &Arc::new(vec![1]), 0.0, 1.0);
    assert!(woke.load(Ordering::Relaxed));
    assert_eq!(next(&host, CommandKind::Pause).token, previous_token);
    let current_token = next(&host, CommandKind::Play).token;
    assert_eq!(current_token.scope, small.scope_id);

    assert_eq!(
        host.probe_audio(&waiting, "audio/wav", &large),
        AudioProbeResult::Pending
    );
    let probe = next(&host, CommandKind::Probe).token;
    assert_eq!(probe.scope, waiting.scope_id);
    assert!(host.resource_bytes(probe).is_some());
    assert!(host.resource_bytes(current_token).is_some());
}
