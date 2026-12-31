//! Per-frame audio playback sync, timer lifecycle, reload, and wakeup handling for `PlaygroundView`.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use blocksuite_editor::{
    block_flow::{
        AudioPlayState, AudioPlaybackHost, AudioPlaybackPaint, AudioProbeResult,
        AudioProbeViewState, AudioResourceKey, FlowLayout, PagePaint, PageViewport,
        audio_playback_host,
    },
    overlays::AudioOverlayUiState,
};
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot, is_audio_attachment};
use ui::Context;

use crate::PlaygroundView;

use super::{AUDIO_PROGRESS_TICK_MS, AudioHostBlobStatus};

impl PlaygroundView {
    /// Stop playback for one audio attachment block.
    pub(crate) fn stop_audio_block(&mut self, block_id: &str) {
        if let Some(key) = self.audio.active_keys.remove(block_id)
            && let Some(host) = self.audio.owning_host.clone().or_else(audio_playback_host)
        {
            host.stop(&key);
        }
        if self
            .audio
            .scrub
            .as_ref()
            .is_some_and(|s| s.block_id == block_id)
        {
            self.audio.scrub = None;
        }
        if self.audio.active_keys.is_empty() {
            self.audio.tick_task = None;
        }
    }

    /// Re-probe and reload an embedded audio attachment block after a failure.
    pub(crate) fn reload_audio_block(&mut self, block_id: &str, cx: &mut Context<Self>) {
        let Some(source_id) = self.audio_source_id_for_block(block_id) else {
            return;
        };
        let has_local = self.has_blob_bytes(&source_id);
        if !has_local && self.room.is_none() {
            return;
        }
        self.stop_audio_block(block_id);
        self.audio.host_blob_status.remove(&source_id);
        self.audio.host_confirmed_missing.remove(&source_id);
        let host = self.audio.owning_host.clone().or_else(audio_playback_host);
        self.audio
            .invalidate_source_probes(&source_id, host.as_deref());
        if !has_local && let Some(room) = self.room.as_ref() {
            let now = self.now_ms(cx) as u64;
            let fetch = self.blob_fetches.entry(source_id.clone()).or_default();
            fetch.misses = 0;
            fetch.next_retry_ms = now;
            if !fetch.in_flight {
                fetch.in_flight = true;
                room.link
                    .send(crate::room_client::RoomCommand::FetchBlob(source_id));
            }
        }
        cx.notify();
    }

    /// Sync Page-mode embedded audio blocks before `OverlayScene` so hit targets match `PagePaint`.
    pub(crate) fn sync_audio_for_page(
        &mut self,
        snapshot: &PageSnapshot,
        layout: &FlowLayout,
        viewport: PageViewport,
        cx: &mut Context<Self>,
    ) {
        let host = audio_playback_host();
        self.audio.sync_host_ownership(host.as_ref());
        let Some(host) = host else {
            return;
        };

        let indices = layout.audio_block_indices();
        if indices.is_empty()
            && self.audio.active_keys.is_empty()
            && self.audio.ui_state_cache.is_empty()
            && self.audio.page_paints.is_empty()
            && self.audio.tick_task.is_none()
        {
            return;
        }
        #[cfg(test)]
        {
            self.audio.scan_count = self.audio.scan_count.saturating_add(1);
        }

        let mut items: Vec<(String, String, String, bool)> = Vec::with_capacity(indices.len());
        for &idx in indices {
            let Some(block) = layout.blocks.get(idx) else {
                continue;
            };
            if let Some(node) = snapshot.block(&block.block_id)
                && let BlockContent::Attachment {
                    name,
                    mime_type,
                    source_id,
                    embed: true,
                    ..
                } = &node.content
                && !source_id.is_empty()
                && is_audio_attachment(name, mime_type)
            {
                let in_viewport = viewport.intersects(&block.rect());
                items.push((
                    block.block_id.clone(),
                    source_id.clone(),
                    mime_type.clone(),
                    in_viewport,
                ));
            }
        }
        let paints = self.sync_audio_items(&host, items, cx);
        self.audio.page_paints = paints;
    }

    /// Increment `env_rev` when audio host availability flips between `Some` and `None`.
    pub(crate) fn sync_audio_host_env(&mut self) {
        if self.audio.take_host_availability_changed() && self.audio.has_audio_blocks() {
            self.env_rev = self.env_rev.wrapping_add(1);
        }
    }

    /// Copy the synced audio paint states for this frame into `PagePaint`.
    pub(crate) fn apply_audio_page_paint(&self, paint: &mut PagePaint) {
        for (block_id, audio) in &self.audio.page_paints {
            paint.blocks.entry(block_id.clone()).or_default().audio = Some(audio.clone());
        }
    }

    pub(super) fn sync_audio_items(
        &mut self,
        host: &Arc<dyn AudioPlaybackHost>,
        items: Vec<(String, String, String, bool)>,
        cx: &mut Context<Self>,
    ) -> HashMap<String, AudioPlaybackPaint> {
        let live_blocks: HashSet<&str> = items.iter().map(|(id, _, _, _)| id.as_str()).collect();
        let removed: Vec<String> = self
            .audio
            .active_keys
            .keys()
            .filter(|id| !live_blocks.contains(id.as_str()))
            .cloned()
            .collect();
        for block_id in removed {
            if let Some(key) = self.audio.active_keys.remove(&block_id) {
                host.stop(&key);
            }
        }

        self.audio.visible_blocks.clear();
        let ui_cache = Rc::make_mut(&mut self.audio.ui_state_cache);
        ui_cache.clear();
        let mut paints = HashMap::with_capacity(items.len());
        let mut any_visible_playing = false;

        for (block_id, source_id, mime_type, in_viewport) in items {
            // Stop stale playback immediately when `source_id` changes, even before new bytes arrive.
            if let Some(existing) = self.audio.active_keys.get(&block_id)
                && existing.source_id != source_id
            {
                let old = self.audio.active_keys.remove(&block_id).unwrap();
                host.stop(&old);
            }

            if !in_viewport {
                continue;
            }
            self.audio.visible_blocks.insert(block_id.clone());

            let rate = self.audio.rate_for(&block_id);
            let bytes = self.state.blobs.get(&source_id).cloned();
            let has_local_bytes = bytes.is_some();

            let (probe_view, duration_secs, state, position_secs, active_rate) =
                if let Some(bytes) = bytes {
                    let content_hash = self.audio.content_hash_for(&source_id, &bytes);
                    if let Some(existing) = self.audio.active_keys.get(&block_id)
                        && existing.content_hash != content_hash
                    {
                        let old = self.audio.active_keys.remove(&block_id).unwrap();
                        host.stop(&old);
                    }

                    let cache_key = (source_id.clone(), content_hash);
                    let probe = match self.audio.probe_cache.get(&cache_key) {
                        Some(res @ (AudioProbeResult::Ready(_) | AudioProbeResult::Failed(_))) => {
                            res.clone()
                        }
                        _ => {
                            let res = host.probe_audio(
                                &AudioResourceKey {
                                    scope_id: self.audio.scope_id,
                                    source_id: source_id.clone(),
                                    content_hash,
                                },
                                &mime_type,
                                &bytes,
                            );
                            self.audio.probe_cache.insert(cache_key, res.clone());
                            res
                        }
                    };

                    match probe {
                        AudioProbeResult::Pending => (
                            AudioProbeViewState::Loading,
                            0.0,
                            AudioPlayState::Idle,
                            0.0,
                            rate,
                        ),
                        AudioProbeResult::Failed(msg) => (
                            AudioProbeViewState::Failed(msg.into()),
                            0.0,
                            AudioPlayState::Idle,
                            0.0,
                            rate,
                        ),
                        AudioProbeResult::Ready(meta) => {
                            let snap = self
                                .audio
                                .active_keys
                                .get(&block_id)
                                .map(|key| host.playback_snapshot(key));
                            if let Some(s) = snap {
                                if s.state == AudioPlayState::Failed {
                                    let msg = s
                                        .error
                                        .as_deref()
                                        .filter(|e| !e.is_empty())
                                        .map(ui::SharedString::new)
                                        .unwrap_or_else(|| {
                                            ui::SharedString::from("Failed to play audio")
                                        });
                                    (
                                        AudioProbeViewState::Failed(msg),
                                        0.0,
                                        AudioPlayState::Failed,
                                        0.0,
                                        s.rate,
                                    )
                                } else {
                                    let d = if s.duration_secs > 0.0 {
                                        s.duration_secs
                                    } else {
                                        meta.duration_secs
                                    };
                                    if s.state == AudioPlayState::Playing {
                                        any_visible_playing = true;
                                    }
                                    (
                                        AudioProbeViewState::Ready(meta.waveform),
                                        d,
                                        s.state,
                                        s.position_secs,
                                        s.rate,
                                    )
                                }
                            } else {
                                (
                                    AudioProbeViewState::Ready(meta.waveform),
                                    meta.duration_secs,
                                    AudioPlayState::Idle,
                                    0.0,
                                    rate,
                                )
                            }
                        }
                    }
                } else if self.audio.host_blob_status.get(&source_id)
                    == Some(&AudioHostBlobStatus::Missing)
                {
                    if let Some(old) = self.audio.active_keys.remove(&block_id) {
                        host.stop(&old);
                    }
                    (
                        AudioProbeViewState::Failed(ui::SharedString::from("Failed to load audio")),
                        0.0,
                        AudioPlayState::Idle,
                        0.0,
                        rate,
                    )
                } else {
                    (
                        AudioProbeViewState::Loading,
                        0.0,
                        AudioPlayState::Idle,
                        0.0,
                        rate,
                    )
                };

            let is_ready = matches!(&probe_view, AudioProbeViewState::Ready(w) if !w.is_empty())
                && duration_secs.is_finite()
                && duration_secs > 0.0;
            let reload_error = match &probe_view {
                AudioProbeViewState::Failed(error) if has_local_bytes || self.room.is_some() => {
                    Some(error.clone())
                }
                _ => None,
            };
            let can_reload = reload_error.is_some();
            Rc::make_mut(&mut self.audio.ui_state_cache).insert(
                block_id.clone(),
                AudioOverlayUiState {
                    rate: active_rate,
                    is_ready,
                    reload_error,
                },
            );
            paints.insert(
                block_id,
                AudioPlaybackPaint {
                    probe: probe_view,
                    state,
                    position_secs,
                    duration_secs,
                    rate: active_rate,
                    can_reload,
                },
            );
        }

        if any_visible_playing {
            self.ensure_audio_tick_timer(cx);
        } else {
            self.audio.tick_task = None;
        }
        paints
    }

    pub(super) fn ensure_audio_tick_timer(&mut self, cx: &mut Context<Self>) {
        if self.audio.tick_task.is_some() {
            return;
        }
        self.audio.tick_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(AUDIO_PROGRESS_TICK_MS))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        let playing = view.has_any_visible_playing_audio();
                        if playing {
                            view.audio.tick_count = view.audio.tick_count.wrapping_add(1);
                            cx.notify();
                        } else {
                            view.audio.tick_task = None;
                        }
                        playing
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn has_any_visible_playing_audio(&self) -> bool {
        let Some(host) = audio_playback_host() else {
            return false;
        };
        self.audio.active_keys.iter().any(|(block_id, key)| {
            self.audio.visible_blocks.contains(block_id)
                && host.playback_snapshot(key).state == AudioPlayState::Playing
        })
    }

    /// Re-sync host ownership, layout env, timer state, and repaint when an audio wakeup arrives.
    pub(crate) fn on_audio_wakeup(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.audio.wakeup_count = self.audio.wakeup_count.saturating_add(1);
        }
        self.sync_audio_host_env();
        let host = audio_playback_host();
        self.audio.sync_host_ownership(host.as_ref());
        if self.has_any_visible_playing_audio() {
            self.ensure_audio_tick_timer(cx);
        } else {
            self.audio.tick_task = None;
        }
        cx.notify();
    }
}
