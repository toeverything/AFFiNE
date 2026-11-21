//! Overlay actions, waveform scrubbing, and touch hit-testing for embedded audio blocks.

use std::{collections::BTreeSet, sync::Arc};

use blocksuite_editor::{
    block_flow::{
        AudioMetadata, AudioPlayState, AudioPlaybackKey, AudioProbeResult, AudioResourceKey,
        audio_playback_host, has_audio_playback_host,
    },
    edgeless::{SpatialItemKind, WorldRect},
    overlays::AudioOverlayAction,
};
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot, is_audio_attachment};
use ui::{Context, Window, px, size};

use crate::{PlaygroundMode, PlaygroundView};

use super::{
    AUDIO_END_RESTART_EPSILON_SECS, AudioHostBlobStatus, AudioPlayerRuntime, AudioWaveformScrub,
};

impl AudioPlayerRuntime {
    #[cfg(test)]
    pub(crate) fn page_probe(
        &self,
        block_id: &str,
    ) -> Option<blocksuite_editor::block_flow::AudioProbeViewState> {
        self.page_paints
            .get(block_id)
            .map(|paint| paint.probe.clone())
    }

    pub(crate) fn has_host_confirmed_missing(&self) -> bool {
        !self.host_confirmed_missing.is_empty()
    }

    /// Records whether the host confirmed `source_id` missing.
    pub(crate) fn set_host_confirmed_missing(&mut self, source_id: &str, missing: bool) {
        if missing {
            self.host_confirmed_missing.insert(source_id.to_string());
        } else {
            self.host_confirmed_missing.remove(source_id);
        }
    }

    /// Drops the offline `Missing` marks when a host takes over the blobs, and keeps the
    /// sources that the host confirmed missing.
    pub(crate) fn clear_auto_missing(&mut self) -> bool {
        let confirmed = &self.host_confirmed_missing;
        let before = self.host_blob_status.len();
        self.host_blob_status.retain(|source_id, status| {
            *status != AudioHostBlobStatus::Missing || confirmed.contains(source_id)
        });
        self.host_blob_status.len() != before
    }

    /// Reconciles the failed cloud blobs of the active page. A source that left `active_failed`
    /// goes back to its default state, and a new failed source fails its players once. The
    /// same set again changes nothing.
    pub(crate) fn reconcile_host_missing(
        &mut self,
        active_failed: &BTreeSet<String>,
        blobs: &crate::room_client::BlobMap,
    ) -> bool {
        let revoked: Vec<String> = self
            .host_confirmed_missing
            .difference(active_failed)
            .cloned()
            .collect();
        let mut changed = false;
        for key in revoked {
            self.host_confirmed_missing.remove(&key);
            if self.host_blob_status.get(&key) == Some(&AudioHostBlobStatus::Missing) {
                self.host_blob_status.remove(&key);
                changed |= blobs.get(key.as_str()).is_none();
            }
        }
        for key in active_failed {
            self.host_confirmed_missing.insert(key.clone());
            if self.host_blob_status.get(key) != Some(&AudioHostBlobStatus::Missing) {
                self.on_blob_changed(key, AudioHostBlobStatus::Missing);
                changed = true;
            }
        }
        changed
    }
}

impl PlaygroundView {
    /// Handle an interactive action from an embedded audio attachment block.
    pub(crate) fn handle_audio_overlay_action(
        &mut self,
        block_id: &str,
        action: AudioOverlayAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = audio_playback_host() else {
            return;
        };
        match action {
            AudioOverlayAction::Reload => {
                self.reload_audio_block(block_id, cx);
            }
            AudioOverlayAction::SetRate(rate) => {
                let rate = rate.clamp(0.5, 3.0);
                self.audio.rates.insert(block_id.to_string(), rate);
                if let Some(key) = self.audio.active_keys.get(block_id) {
                    host.set_rate(key, rate);
                }
                cx.notify();
            }
            AudioOverlayAction::TogglePlay => {
                let Some((source_id, mime_type, bytes, content_hash, meta)) =
                    self.ready_audio_for_block(block_id, &host)
                else {
                    return;
                };
                let mut start_secs = 0.0;
                if let Some(prev_key) = self.audio.active_keys.get(block_id)
                    && prev_key.source_id == source_id
                    && prev_key.content_hash == content_hash
                {
                    let snap = host.playback_snapshot(prev_key);
                    if snap.state == AudioPlayState::Playing {
                        host.pause(prev_key);
                        self.audio.tick_task = None;
                        cx.notify();
                        return;
                    }
                    start_secs = if meta.duration_secs > 0.0
                        && (meta.duration_secs - snap.position_secs)
                            <= AUDIO_END_RESTART_EPSILON_SECS
                    {
                        0.0
                    } else {
                        snap.position_secs.clamp(0.0, meta.duration_secs.max(0.0))
                    };
                }
                // Allocate a fresh play_seq on every play start/resume/restart/reclaim.
                let key = AudioPlaybackKey {
                    scope_id: self.audio.scope_id,
                    block_id: block_id.to_string(),
                    source_id,
                    content_hash,
                    play_seq: self.audio.alloc_play_seq(),
                };
                let rate = self.audio.rate_for(block_id);
                host.play(&key, &mime_type, &bytes, start_secs, rate);
                self.audio.active_keys.insert(block_id.to_string(), key);
                self.ensure_audio_tick_timer(cx);
                cx.notify();
            }
            AudioOverlayAction::SeekStart(progress) => {
                if !self
                    .audio
                    .ui_state_cache
                    .get(block_id)
                    .is_some_and(|u| u.is_ready)
                {
                    return;
                }
                self.audio.scrub = Some(AudioWaveformScrub {
                    block_id: block_id.to_string(),
                });
                self.seek_audio_progress(block_id, progress, &host);
                cx.notify();
            }
        }
    }

    /// Continue or finish window-level waveform scrubbing on pointer move.
    pub(crate) fn handle_audio_scrub_move(
        &mut self,
        window_x: f32,
        window_y: f32,
        pressed: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(scrub) = self.audio.scrub.clone() else {
            return false;
        };
        if !pressed {
            self.audio.scrub = None;
            cx.notify();
            return true;
        }
        let Some(host) = audio_playback_host() else {
            self.audio.scrub = None;
            return true;
        };
        if let Some(progress) =
            self.audio_scrub_progress_from_window_pos(&scrub.block_id, window_x, window_y)
        {
            self.seek_audio_progress(&scrub.block_id, progress, &host);
            cx.notify();
        }
        true
    }

    pub(crate) fn handle_audio_scrub_up(&mut self, cx: &mut Context<Self>) -> bool {
        if self.audio.scrub.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    /// Hit-test a Ready audio waveform in Page or Active Note mode for touch scrub claiming.
    pub(crate) fn hits_ready_audio_waveform(
        &self,
        window_x: f32,
        window_y: f32,
    ) -> Option<(String, f32)> {
        if self.mode == PlaygroundMode::Page {
            let (_, layout) = self.layout.as_ref()?;
            let indices = layout.audio_block_indices();
            if indices.is_empty() {
                return None;
            }
            let pane_x: f32 = self.pane_origin().x.into();
            let pane_y: f32 = self.pane_origin().y.into();
            let col_x = self.current_page_geometry(self.window_size.0).column_x;
            let world_x = window_x - pane_x - col_x;
            let world_y = window_y - pane_y - self.topbar_height() + self.scroll_y;
            for &idx in indices {
                let block = layout.blocks.get(idx)?;
                if !self
                    .audio
                    .ui_state_cache
                    .get(&block.block_id)
                    .is_some_and(|u| u.is_ready)
                {
                    continue;
                }
                let controls = block.body.audio_controls()?;
                let pad_y = ((44.0 - controls.waveform_rect.h).max(0.0) * 0.5).round();
                let wf = controls.waveform_rect.translated(block.x, block.y);
                if world_x >= wf.x
                    && world_x <= wf.right()
                    && world_y >= wf.y - pad_y
                    && world_y <= wf.bottom() + pad_y
                {
                    let progress = controls.progress_from_local_x(world_x - block.x) as f32;
                    return Some((block.block_id.clone(), progress));
                }
            }
            return None;
        }
        let (note_id, true) = self.edgeless.authoring.editing_spatial_block()? else {
            return None;
        };
        let layout = self.edgeless.cached_block_layout(note_id, true)?;
        let indices = layout.audio_block_indices();
        if indices.is_empty() {
            return None;
        }
        let item = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|it| it.id == note_id)?;
        let vp_origin = ui::point(
            self.pane_origin().x,
            self.pane_origin().y + ui::px(self.topbar_height()),
        );
        let world_pt = self
            .edgeless
            .camera
            .screen_to_world(ui::point(ui::px(window_x), ui::px(window_y)), vp_origin);
        let scale = item.scale.max(0.01);
        let local_x =
            (f32::from(world_pt.x) - item.rect.x) / scale - crate::edgeless::NOTE_CARD_PADDING;
        let local_y =
            (f32::from(world_pt.y) - item.rect.y) / scale - crate::edgeless::NOTE_CARD_PADDING;
        for &idx in indices {
            let block = layout.blocks.get(idx)?;
            if !self
                .audio
                .ui_state_cache
                .get(&block.block_id)
                .is_some_and(|u| u.is_ready)
            {
                continue;
            }
            let controls = block.body.audio_controls()?;
            let pad_y = ((44.0 - controls.waveform_rect.h).max(0.0) * 0.5).round();
            let wf = controls.waveform_rect.translated(block.x, block.y);
            if local_x >= wf.x
                && local_x <= wf.right()
                && local_y >= wf.y - pad_y
                && local_y <= wf.bottom() + pad_y
            {
                let progress = controls.progress_from_local_x(local_x - block.x) as f32;
                return Some((block.block_id.clone(), progress));
            }
        }
        None
    }

    /// Start a touch waveform scrub when a touch pan or tap lands on a Ready waveform.
    pub(crate) fn try_start_touch_audio_scrub(
        &mut self,
        window_x: f32,
        window_y: f32,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((block_id, progress)) = self.hits_ready_audio_waveform(window_x, window_y) else {
            return false;
        };
        let Some(host) = audio_playback_host() else {
            return false;
        };
        self.audio.scrub = Some(AudioWaveformScrub {
            block_id: block_id.clone(),
        });
        self.seek_audio_progress(&block_id, progress, &host);
        cx.notify();
        true
    }

    fn seek_audio_progress(
        &mut self,
        block_id: &str,
        progress: f32,
        host: &Arc<dyn blocksuite_editor::block_flow::AudioPlaybackHost>,
    ) {
        let Some((source_id, _mime_type, _bytes, content_hash, meta)) =
            self.ready_audio_for_block(block_id, host)
        else {
            return;
        };
        if !meta.duration_secs.is_finite() || meta.duration_secs <= 0.0 {
            return;
        }
        let target = (progress.clamp(0.0, 1.0) as f64) * meta.duration_secs;
        let need_new = self
            .audio
            .active_keys
            .get(block_id)
            .is_none_or(|k| k.source_id != source_id || k.content_hash != content_hash);
        if need_new {
            if let Some(old) = self.audio.active_keys.remove(block_id) {
                host.stop(&old);
            }
            let seq = self.audio.alloc_play_seq();
            self.audio.active_keys.insert(
                block_id.to_string(),
                AudioPlaybackKey {
                    scope_id: self.audio.scope_id,
                    block_id: block_id.to_string(),
                    source_id,
                    content_hash,
                    play_seq: seq,
                },
            );
        }
        if let Some(key) = self.audio.active_keys.get(block_id) {
            host.seek(key, target);
            if need_new {
                host.set_rate(key, self.audio.rate_for(block_id));
            }
        }
    }

    fn audio_scrub_progress_from_window_pos(
        &self,
        block_id: &str,
        window_x: f32,
        window_y: f32,
    ) -> Option<f32> {
        let pane_x: f32 = self.pane_origin().x.into();
        let local_pane_x = window_x - pane_x;
        if self.mode == PlaygroundMode::Page {
            let (_, layout) = self.layout.as_ref()?;
            let block = layout.block(block_id)?;
            let controls = block.body.audio_controls()?;
            let card_left = self.current_page_geometry(self.window_size.0).column_x + block.x;
            return Some(controls.progress_from_local_x(local_pane_x - card_left) as f32);
        }
        if let Some((note_id, true)) = self.edgeless.authoring.editing_spatial_block()
            && let Some(layout) = self.edgeless.cached_block_layout(note_id, true)
            && let Some(block) = layout.block(block_id)
            && let Some(controls) = block.body.audio_controls()
            && let Some(item) = self
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|it| it.id == note_id)
        {
            let vp_origin = ui::point(
                self.pane_origin().x,
                self.pane_origin().y + ui::px(self.topbar_height()),
            );
            let world_pt = self
                .edgeless
                .camera
                .screen_to_world(ui::point(ui::px(window_x), ui::px(window_y)), vp_origin);
            let world_x = (f32::from(world_pt.x) - item.rect.x) / item.scale.max(0.01)
                - crate::edgeless::NOTE_CARD_PADDING;
            return Some(controls.progress_from_local_x(world_x - block.x) as f32);
        }
        None
    }

    fn audio_source_and_mime_for_block(&self, block_id: &str) -> Option<(String, String)> {
        self.page_snapshot()
            .and_then(|page| page.block(block_id))
            .and_then(|node| match &node.content {
                BlockContent::Attachment {
                    name,
                    mime_type,
                    source_id,
                    embed: true,
                    ..
                } if !source_id.is_empty() && is_audio_attachment(name, mime_type) => {
                    Some((source_id.clone(), mime_type.clone()))
                }
                _ => None,
            })
    }

    pub(super) fn audio_source_id_for_block(&self, block_id: &str) -> Option<String> {
        self.audio_source_and_mime_for_block(block_id)
            .map(|(src, _)| src)
    }

    fn ready_audio_for_block(
        &mut self,
        block_id: &str,
        host: &Arc<dyn blocksuite_editor::block_flow::AudioPlaybackHost>,
    ) -> Option<(String, String, Arc<Vec<u8>>, u64, AudioMetadata)> {
        let (source_id, mime_type) = self.audio_source_and_mime_for_block(block_id)?;
        let bytes = self.state.blobs.get(&source_id)?.clone();
        let content_hash = self.audio.content_hash_for(&source_id, &bytes);
        let cache_key = (source_id.clone(), content_hash);
        let probe = match self.audio.probe_cache.get(&cache_key) {
            Some(res @ AudioProbeResult::Ready(_)) => res.clone(),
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
            AudioProbeResult::Ready(meta) => {
                Some((source_id, mime_type, bytes, content_hash, meta))
            }
            _ => None,
        }
    }

    /// Sync Edgeless-mode embedded audio blocks using `painted_items` and cached note layouts.
    pub(crate) fn sync_edgeless_audio(
        &mut self,
        snapshot: &PageSnapshot,
        viewport_width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) {
        self.sync_audio_host_env();
        let host = audio_playback_host();
        self.audio.sync_host_ownership(host.as_ref());
        let Some(host) = host else {
            return;
        };
        if !self.audio.has_audio_blocks()
            && self.audio.active_keys.is_empty()
            && self.audio.edgeless_paints.is_empty()
            && self.audio.tick_task.is_none()
        {
            return;
        }
        let visible_world = self
            .edgeless
            .camera
            .visible_world_bounds(size(px(viewport_width), px(viewport_height)));
        let pad = crate::edgeless::NOTE_CARD_PADDING;
        let mut items = Vec::new();
        for item in self.edgeless.authoring.painted_items.iter() {
            #[cfg(test)]
            {
                self.audio.scan_count = self.audio.scan_count.saturating_add(1);
            }
            let note_visible = item.rect.intersects(visible_world);
            match item.kind {
                SpatialItemKind::Note => {
                    let Some(layout) = self.edgeless.cached_block_layout(&item.id, true) else {
                        continue;
                    };
                    let scale = item.scale.max(0.01);
                    let clip_x = item.rect.x + pad * scale;
                    let clip_y = item.rect.y + pad * scale;
                    let clip_r = (item.rect.x + item.rect.w - pad * scale).max(clip_x);
                    let clip_b = (item.rect.y + item.rect.h - pad * scale).max(clip_y);
                    for &idx in layout.audio_block_indices() {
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
                            let in_viewport = if note_visible {
                                let r = block.rect();
                                let bx = item.rect.x + (pad + r.x) * scale;
                                let by = item.rect.y + (pad + r.y) * scale;
                                let ix0 = bx.max(clip_x);
                                let iy0 = by.max(clip_y);
                                let ix1 = (bx + r.w * scale).min(clip_r);
                                let iy1 = (by + r.h * scale).min(clip_b);
                                ix1 > ix0
                                    && iy1 > iy0
                                    && WorldRect {
                                        x: ix0,
                                        y: iy0,
                                        w: ix1 - ix0,
                                        h: iy1 - iy0,
                                    }
                                    .intersects(visible_world)
                            } else {
                                false
                            };
                            items.push((
                                block.block_id.clone(),
                                source_id.clone(),
                                mime_type.clone(),
                                in_viewport,
                            ));
                        }
                    }
                }
                SpatialItemKind::SurfaceBlock => {
                    if let Some(node) = snapshot.block(&item.id)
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
                        items.push((
                            node.id.clone(),
                            source_id.clone(),
                            mime_type.clone(),
                            note_visible,
                        ));
                    }
                }
                _ => {}
            }
        }
        let paints = self.sync_audio_items(&host, items, cx);
        self.audio.edgeless_paints = paints;
    }

    /// Report whether `block_id` is an embedded audio attachment.
    pub(crate) fn is_embedded_audio_attachment(&self, block_id: &str) -> bool {
        has_audio_playback_host() && self.audio_source_id_for_block(block_id).is_some()
    }
}
