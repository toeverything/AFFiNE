//! Serial cancellable probe worker thread for streaming waveform and duration extraction.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
};

use blocksuite_editor::block_flow::{AudioProbeResult, AudioResourceKey, notify_audio_wakeup};
use parking_lot::Mutex;

use crate::decode_stream::probe_audio_bytes;

use super::{
    ERR_PLAYBACK_UNAVAILABLE, ERR_UNSUPPORTED_OR_CORRUPT, EngineInner, IdleNotifier,
    playback_matches_resource, probe_cache::AudioContentDigest,
};

pub(super) struct ProbeJob {
    pub(super) key: AudioResourceKey,
    pub(super) mime_type: String,
    pub(super) bytes: Arc<Vec<u8>>,
    pub(super) cancel: Arc<AtomicBool>,
}

pub(super) fn spawn_probe_worker_if_needed(
    state: &Arc<Mutex<EngineInner>>,
    counter: &Arc<AtomicUsize>,
    idle_notify: &Arc<IdleNotifier>,
) {
    {
        let mut inner = state.lock();
        if inner.probe_worker_running || inner.probe_queue.is_empty() {
            return;
        }
        inner.probe_worker_running = true;
    }

    let state_arc = Arc::clone(state);
    let counter_arc = Arc::clone(counter);
    let idle_arc = Arc::clone(idle_notify);
    counter.fetch_add(1, Ordering::AcqRel);

    let spawn_res = thread::Builder::new()
        .name("affine-audio-probe".to_string())
        .spawn(move || {
            struct ProbeWorkerGuard {
                state: Arc<Mutex<EngineInner>>,
                counter: Arc<AtomicUsize>,
                idle_notify: Arc<IdleNotifier>,
                cleared_running: bool,
            }
            impl Drop for ProbeWorkerGuard {
                fn drop(&mut self) {
                    if !self.cleared_running {
                        let mut inner = self.state.lock();
                        inner.probe_worker_running = false;
                    }
                    self.counter.fetch_sub(1, Ordering::AcqRel);
                    self.idle_notify.notify_all();
                }
            }

            let mut guard = ProbeWorkerGuard {
                state: Arc::clone(&state_arc),
                counter: counter_arc,
                idle_notify: idle_arc,
                cleared_running: false,
            };

            loop {
                let job = {
                    let mut inner = state_arc.lock();
                    match inner.probe_queue.pop_front() {
                        Some(job) => job,
                        None => {
                            inner.probe_worker_running = false;
                            guard.cleared_running = true;
                            break;
                        }
                    }
                };

                if job.cancel.load(Ordering::Acquire) {
                    continue;
                }
                if let Some(wake_scopes) = probe_job(&state_arc, &job) {
                    for scope_id in wake_scopes {
                        notify_audio_wakeup(Some(scope_id));
                    }
                }
            }
        });

    if let Err(err) = spawn_res {
        log::warn!("failed to spawn audio probe thread: {err}");
        counter.fetch_sub(1, Ordering::AcqRel);
        let wake_scopes: Vec<u64> = {
            let mut inner = state.lock();
            inner.probe_worker_running = false;
            let mut scopes = inner.drain_retry_scopes();
            while let Some(job) = inner.probe_queue.pop_front() {
                inner.inflight_probes.remove(&job.key);
                inner.remember_scope_probe(
                    &job.key,
                    &job.mime_type,
                    None,
                    AudioProbeResult::Failed(ERR_PLAYBACK_UNAVAILABLE.to_string()),
                );
                if !scopes.contains(&job.key.scope_id) {
                    scopes.push(job.key.scope_id);
                }
            }
            scopes
        };
        idle_notify.notify_all();
        for scope_id in wake_scopes {
            notify_audio_wakeup(Some(scope_id));
        }
    }
}

fn probe_job(state: &Mutex<EngineInner>, job: &ProbeJob) -> Option<Vec<u64>> {
    let digest = AudioContentDigest::compute(&job.mime_type, &job.bytes);
    let mut inner = state.lock();
    if !job.is_current(&inner) {
        return None;
    }
    let result = if let Some(entry) = inner.settled_by_digest.get(&digest) {
        entry.result.clone()
    } else {
        #[cfg(test)]
        {
            inner.probe_decode_count += 1;
        }
        drop(inner);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            probe_audio_bytes(Arc::clone(&job.bytes), &job.mime_type, &job.cancel)
        }));
        let decoded = match outcome {
            Ok(Ok(probed)) => AudioProbeResult::Ready(probed.metadata),
            Ok(Err(err)) => {
                log::warn!("audio probe failed for {}: {err}", job.key.source_id);
                AudioProbeResult::Failed(ERR_UNSUPPORTED_OR_CORRUPT.to_string())
            }
            Err(_) => {
                log::warn!("audio probe worker panicked for {}", job.key.source_id);
                AudioProbeResult::Failed(ERR_UNSUPPORTED_OR_CORRUPT.to_string())
            }
        };
        inner = state.lock();
        if !job.is_current(&inner) {
            return None;
        }
        decoded
    };

    inner.inflight_probes.remove(&job.key);
    let digest = if let AudioProbeResult::Ready(ref meta) = result {
        for entry in inner.snapshots.values_mut() {
            if playback_matches_resource(&entry.key, &job.key)
                && entry.snapshot.duration_secs <= 0.0
            {
                entry.snapshot.duration_secs = meta.duration_secs;
            }
        }
        inner.remember_shared_probe(&job.key, digest.clone(), &job.bytes, result.clone());
        Some(digest)
    } else {
        None
    };
    inner.remember_scope_probe(&job.key, &job.mime_type, digest, result);
    let mut scopes = inner.drain_retry_scopes();
    if !scopes.contains(&job.key.scope_id) {
        scopes.push(job.key.scope_id);
    }
    Some(scopes)
}

impl ProbeJob {
    fn is_current(&self, inner: &EngineInner) -> bool {
        inner
            .inflight_probes
            .get(&self.key)
            .is_some_and(|cancel| Arc::ptr_eq(cancel, &self.cancel))
    }
}
