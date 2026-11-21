//! Embedded audio attachment playback runtime, waveform scrubbing, and paint sync.

mod actions;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use blocksuite_editor::{
    block_flow::{
        AudioPlayState, AudioPlaybackHost, AudioPlaybackKey, AudioPlaybackPaint, AudioProbeResult,
        AudioProbeViewState, AudioResourceKey, FlowLayout, PagePaint, PageViewport,
        audio_playback_host, fast_blob_content_hash, has_audio_playback_host,
    },
    overlays::AudioOverlayUiState,
};
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot, is_audio_attachment};
use ui::Context;

use crate::PlaygroundView;

static NEXT_AUDIO_SCOPE_ID: AtomicU64 = AtomicU64::new(1);

const AUDIO_PROGRESS_TICK_MS: u64 = 100;
const AUDIO_END_RESTART_EPSILON_SECS: f64 = 0.02;
const BLOB_GEN_MIX: u64 = 0x9e37_79b9_7f4a_7c15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioHostBlobStatus {
    Pending,
    Missing,
    Ready,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BlobRefKinds {
    pub(crate) by_image: bool,
    pub(crate) by_audio: bool,
    pub(crate) by_image_block: bool,
}

#[derive(Clone, Debug)]
pub(super) struct AudioWaveformScrub {
    pub(super) block_id: String,
}

/// Per-view embedded audio attachment runtime state.
///
/// Each view owns a unique `scope_id`. `Drop` releases that scope so closing a view stops audio.
pub(crate) struct AudioPlayerRuntime {
    pub(super) scope_id: u64,
    next_play_seq: u64,
    owning_host: Option<Arc<dyn AudioPlaybackHost>>,
    last_has_audio_host: bool,
    blob_ref_kinds: HashMap<String, BlobRefKinds>,
    has_snapshot_root: bool,
    has_audio_blocks: bool,
    pub(super) active_keys: HashMap<String, AudioPlaybackKey>,
    pub(super) rates: HashMap<String, f32>,
    pub(super) probe_cache: HashMap<(String, u64), AudioProbeResult>,
    host_blob_status: HashMap<String, AudioHostBlobStatus>,
    /// Sources the host confirmed missing, apart from the offline `Missing` marks.
    host_confirmed_missing: BTreeSet<String>,
    blob_gens: HashMap<String, u64>,
    hash_cache: HashMap<(String, usize, usize, u64), u64>,
    visible_blocks: HashSet<String>,
    pub(super) ui_state_cache: Rc<HashMap<String, AudioOverlayUiState>>,
    page_paints: HashMap<String, AudioPlaybackPaint>,
    pub(super) edgeless_paints: HashMap<String, AudioPlaybackPaint>,
    pub(super) scrub: Option<AudioWaveformScrub>,
    pub(super) tick_task: Option<ui::Task<()>>,
    tick_count: u64,
    #[cfg(test)]
    pub(super) scan_count: u64,
    ref_table_build_count: u64,
    #[cfg(test)]
    wakeup_count: u64,
}

impl Default for AudioPlayerRuntime {
    fn default() -> Self {
        Self {
            scope_id: NEXT_AUDIO_SCOPE_ID.fetch_add(1, Ordering::Relaxed),
            next_play_seq: 1,
            owning_host: None,
            last_has_audio_host: has_audio_playback_host(),
            blob_ref_kinds: HashMap::new(),
            has_snapshot_root: false,
            has_audio_blocks: false,
            active_keys: HashMap::new(),
            rates: HashMap::new(),
            probe_cache: HashMap::new(),
            host_blob_status: HashMap::new(),
            host_confirmed_missing: BTreeSet::new(),
            blob_gens: HashMap::new(),
            hash_cache: HashMap::new(),
            visible_blocks: HashSet::new(),
            ui_state_cache: Rc::new(HashMap::new()),
            page_paints: HashMap::new(),
            edgeless_paints: HashMap::new(),
            scrub: None,
            tick_task: None,
            tick_count: 0,
            #[cfg(test)]
            scan_count: 0,
            ref_table_build_count: 0,
            #[cfg(test)]
            wakeup_count: 0,
        }
    }
}

impl Drop for AudioPlayerRuntime {
    fn drop(&mut self) {
        if let Some(host) = self.owning_host.take().or_else(audio_playback_host) {
            host.release_scope(self.scope_id);
        }
    }
}

impl AudioPlayerRuntime {
    pub(crate) fn scope_id(&self) -> u64 {
        self.scope_id
    }

    #[cfg(test)]
    pub(crate) fn active_key(&self, block_id: &str) -> Option<AudioPlaybackKey> {
        self.active_keys.get(block_id).cloned()
    }

    #[cfg(test)]
    pub(crate) fn scan_count(&self) -> u64 {
        self.scan_count
    }

    pub(crate) fn ref_table_build_count(&self) -> u64 {
        self.ref_table_build_count
    }

    #[cfg(test)]
    pub(crate) fn wakeup_count(&self) -> u64 {
        self.wakeup_count
    }

    pub(crate) fn has_audio_blocks(&self) -> bool {
        self.has_audio_blocks
    }

    /// Rebuild cached blob reference kinds from the latest document snapshot.
    pub(crate) fn refresh_snapshot_refs(
        &mut self,
        snapshot: Option<&PageSnapshot>,
        directory: &dyn blocksuite_editor::WorkspaceDocDirectory,
        flow: &crate::block_flow::BlockFlow,
    ) -> &HashMap<String, BlobRefKinds> {
        self.has_snapshot_root = snapshot.and_then(|page| page.root.as_ref()).is_some();
        self.blob_ref_kinds = collect_blob_ref_kinds(snapshot);
        if let Some(snapshot) = snapshot {
            flow.for_each_page_preview_block(snapshot, Some(directory), |node| {
                if let BlockContent::Image { source_id, .. } = &node.content
                    && !source_id.is_empty()
                {
                    let kinds = self.blob_ref_kinds.entry(source_id.clone()).or_default();
                    kinds.by_image = true;
                    kinds.by_image_block = true;
                }
            });
        }
        self.has_audio_blocks = self.blob_ref_kinds.values().any(|k| k.by_audio);
        self.ref_table_build_count = self.ref_table_build_count.wrapping_add(1);
        &self.blob_ref_kinds
    }

    pub(crate) fn referenced_image_sources(&self) -> impl Iterator<Item = &str> {
        self.blob_ref_kinds
            .iter()
            .filter_map(|(source, kinds)| kinds.by_image_block.then_some(source.as_str()))
    }

    pub(crate) fn referenced_media_sources(&self) -> impl Iterator<Item = (&str, bool)> {
        self.blob_ref_kinds
            .iter()
            .map(|(source, kinds)| (source.as_str(), kinds.by_image_block))
    }

    /// Look up cached image and audio reference flags for `source_id`.
    pub(crate) fn blob_ref_kinds_for(&self, source_id: &str) -> BlobRefKinds {
        if !self.has_snapshot_root {
            return BlobRefKinds {
                by_image: true,
                ..BlobRefKinds::default()
            };
        }
        self.blob_ref_kinds
            .get(source_id)
            .copied()
            .unwrap_or_default()
    }

    /// Report whether audio host availability flipped between `Some` and `None`.
    pub(crate) fn take_host_availability_changed(&mut self) -> bool {
        let now = has_audio_playback_host();
        if self.last_has_audio_host != now {
            self.last_has_audio_host = now;
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub(crate) fn tick_count(&self) -> u64 {
        self.tick_count
    }

    #[cfg(test)]
    pub(crate) fn has_active_tick_timer(&self) -> bool {
        self.tick_task.is_some()
    }

    pub(crate) fn is_scrubbing(&self) -> bool {
        self.scrub.is_some()
    }

    pub(crate) fn cancel_scrub(&mut self) -> bool {
        self.scrub.take().is_some()
    }

    pub(crate) fn ui_state(&self) -> Option<Rc<HashMap<String, AudioOverlayUiState>>> {
        (!self.ui_state_cache.is_empty()).then(|| Rc::clone(&self.ui_state_cache))
    }

    pub(crate) fn edgeless_paints(&self) -> Option<&HashMap<String, AudioPlaybackPaint>> {
        (!self.edgeless_paints.is_empty()).then_some(&self.edgeless_paints)
    }

    pub(crate) fn set_host_blob_status(
        &mut self,
        source_id: String,
        status: AudioHostBlobStatus,
    ) -> bool {
        self.host_blob_status.insert(source_id, status) != Some(status)
    }

    /// Release the previous host scope when the global audio host swaps or clears.
    pub(crate) fn sync_host_ownership(&mut self, current: Option<&Arc<dyn AudioPlaybackHost>>) {
        let changed = match (self.owning_host.as_ref(), current) {
            (Some(old), Some(cur)) => !Arc::ptr_eq(old, cur),
            (Some(_), None) => true,
            (None, _) => false,
        };
        if changed {
            if let Some(old) = self.owning_host.take() {
                old.release_scope(self.scope_id);
            }
            self.active_keys.clear();
            self.probe_cache.clear();
            self.visible_blocks.clear();
            Rc::make_mut(&mut self.ui_state_cache).clear();
            self.page_paints.clear();
            self.edgeless_paints.clear();
            self.scrub = None;
            self.tick_task = None;
        }
        self.owning_host = current.cloned();
    }

    /// Stop active playback, clear probes, and bump generation when a blob changes.
    pub(crate) fn on_blob_changed(&mut self, source_id: &str, status: AudioHostBlobStatus) -> bool {
        let status_changed =
            self.host_blob_status.insert(source_id.to_string(), status) != Some(status);
        let gen_entry = self.blob_gens.entry(source_id.to_string()).or_insert(0);
        *gen_entry = gen_entry.wrapping_add(1);
        self.hash_cache.retain(|(src, _, _, _), _| src != source_id);

        let host = self.owning_host.clone().or_else(audio_playback_host);
        let stale_blocks: Vec<String> = self
            .active_keys
            .iter()
            .filter(|(_, k)| k.source_id == source_id)
            .map(|(bid, _)| bid.clone())
            .collect();
        let stopped_any = !stale_blocks.is_empty();
        for block_id in stale_blocks {
            if let Some(key) = self.active_keys.remove(&block_id)
                && let Some(host) = host.as_ref()
            {
                host.stop(&key);
            }
            if self.scrub.as_ref().is_some_and(|s| s.block_id == block_id) {
                self.scrub = None;
            }
        }
        let invalidated_any = self.invalidate_source_probes(source_id, host.as_deref());
        status_changed || stopped_any || invalidated_any
    }

    fn invalidate_source_probes(
        &mut self,
        source_id: &str,
        host: Option<&dyn AudioPlaybackHost>,
    ) -> bool {
        let mut invalidated = false;
        self.probe_cache.retain(|(source, hash), _| {
            if source != source_id {
                return true;
            }
            invalidated = true;
            if let Some(host) = host {
                host.invalidate(&AudioResourceKey {
                    scope_id: self.scope_id,
                    source_id: source.clone(),
                    content_hash: *hash,
                });
                // A host can drop playback for every block that uses this resource.
                self.active_keys.retain(|_, key| {
                    key.source_id != source_id
                        || key.content_hash != *hash
                        || host.playback_snapshot(key).state != AudioPlayState::Idle
                });
            }
            false
        });
        if self
            .scrub
            .as_ref()
            .is_some_and(|scrub| !self.active_keys.contains_key(&scrub.block_id))
        {
            self.scrub = None;
        }
        if self.active_keys.is_empty() {
            self.tick_task = None;
        }
        invalidated
    }

    /// Return a cached content hash mixed with the per-source replacement generation.
    pub(super) fn content_hash_for(&mut self, source_id: &str, bytes: &Arc<Vec<u8>>) -> u64 {
        let blob_gen = self.blob_gens.get(source_id).copied().unwrap_or(0);
        let cache_key = (
            source_id.to_string(),
            Arc::as_ptr(bytes) as usize,
            bytes.len(),
            blob_gen,
        );
        if let Some(&hash) = self.hash_cache.get(&cache_key) {
            return hash;
        }
        let hash = fast_blob_content_hash(bytes) ^ blob_gen.wrapping_mul(BLOB_GEN_MIX);
        self.hash_cache.retain(|(src, _, _, _), _| src != source_id);
        self.hash_cache.insert(cache_key, hash);
        hash
    }

    pub(crate) fn release_and_clear(&mut self) {
        if let Some(host) = self.owning_host.take().or_else(audio_playback_host) {
            host.release_scope(self.scope_id);
        }
        self.active_keys.clear();
        self.rates.clear();
        self.probe_cache.clear();
        self.host_blob_status.clear();
        self.host_confirmed_missing.clear();
        self.blob_gens.clear();
        self.hash_cache.clear();
        self.visible_blocks.clear();
        Rc::make_mut(&mut self.ui_state_cache).clear();
        self.page_paints.clear();
        self.edgeless_paints.clear();
        self.scrub = None;
        self.tick_task = None;
    }

    pub(super) fn alloc_play_seq(&mut self) -> u64 {
        let seq = self.next_play_seq;
        self.next_play_seq = self.next_play_seq.wrapping_add(1).max(1);
        seq
    }

    pub(super) fn rate_for(&self, block_id: &str) -> f32 {
        self.rates.get(block_id).copied().unwrap_or(1.0)
    }
}

/// Map each referenced blob ID in `snapshot` to image and audio usage flags.
pub(crate) fn collect_blob_ref_kinds(
    snapshot: Option<&PageSnapshot>,
) -> HashMap<String, BlobRefKinds> {
    let mut map: HashMap<String, BlobRefKinds> = HashMap::new();
    let Some(root) = snapshot.and_then(|page| page.root.as_ref()) else {
        return map;
    };
    for node in root.walk() {
        match &node.content {
            BlockContent::Image { source_id, .. } if !source_id.is_empty() => {
                let kinds = map.entry(source_id.clone()).or_default();
                kinds.by_image = true;
                kinds.by_image_block = true;
            }
            BlockContent::Attachment {
                name,
                mime_type,
                source_id,
                ..
            } if !source_id.is_empty() => {
                let entry = map.entry(source_id.clone()).or_default();
                if is_audio_attachment(name, mime_type) {
                    entry.by_audio = true;
                } else {
                    entry.by_image = true;
                }
            }
            _ => {}
        }
    }
    map
}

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
        if self.audio.take_host_availability_changed() {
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
                            AudioProbeViewState::Failed(msg),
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
                                        .unwrap_or("Failed to play audio")
                                        .to_string();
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
                        AudioProbeViewState::Failed("Failed to load audio".to_string()),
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
                    Some(error.clone().into())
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

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::BlockSpec;

    use super::*;
    use crate::{
        HOME_PAGE_ID, PlaygroundTheme,
        overlays::{
            AudioOverlayAction, MockAudioPlaybackHost, OverlayEvent,
            tests_audio_block::{AudioHostGuard, AudioSession, audio_doc},
        },
    };

    #[test]
    fn reload_shared_audio_allows_a_sibling_to_scrub() {
        let host = MockAudioPlaybackHost::new();
        let _guard = AudioHostGuard::with(host.clone());
        for slot_removed in [true, false] {
            let mut doc = audio_doc(true, false);
            doc.workspace
                .ensure_page(HOME_PAGE_ID)
                .unwrap()
                .add_block(
                    "b-sibling",
                    BlockSpec::Attachment {
                        name: "Audio.wav".into(),
                        size: 93_286,
                        mime_type: "audio/wav".into(),
                        source_id: "blob-audio-1".into(),
                        caption: String::new(),
                        embed: true,
                    },
                    Some("p-note"),
                    None,
                    4,
                )
                .unwrap();
            let session = AudioSession::open(doc, PlaygroundTheme::Light);
            let audio = |block_id: &str, action| {
                session.overlay(OverlayEvent::Audio {
                    block_id: block_id.into(),
                    action,
                });
            };
            audio("b-sibling", AudioOverlayAction::TogglePlay);
            let before = session
                .view(|view, _| view.audio.active_key("b-sibling"))
                .unwrap();
            let snapshot = host.playback_snapshot(&before);
            assert_eq!(snapshot.state, AudioPlayState::Playing);
            assert!(snapshot.duration_secs > 0.0);
            // Model the two host outcomes of resource invalidation.
            if slot_removed {
                host.stop(&before);
            } else {
                host.pause(&before);
            }
            audio("b-audio", AudioOverlayAction::Reload);
            assert!(host.invalidate_calls().iter().any(|key| {
                key.scope_id == before.scope_id
                    && key.source_id == before.source_id
                    && key.content_hash == before.content_hash
            }));

            audio("b-sibling", AudioOverlayAction::SeekStart(0.5));
            let after = session
                .view(|view, _| view.audio.active_key("b-sibling"))
                .unwrap();
            if slot_removed {
                assert!(after.play_seq > before.play_seq);
            } else {
                assert_eq!(after, before);
            }
            let seek = host.playback_snapshot(&after);
            assert_eq!(seek.state, AudioPlayState::Paused);
            assert_eq!(seek.position_secs, snapshot.duration_secs * 0.5);
        }
    }

    struct InvalidateSwitchingHost {
        inner: Arc<MockAudioPlaybackHost>,
        on_invalidate:
            std::sync::Mutex<Option<Box<dyn Fn(&MockAudioPlaybackHost, &AudioResourceKey) + Send>>>,
    }

    impl AudioPlaybackHost for InvalidateSwitchingHost {
        fn probe_audio(
            &self,
            key: &AudioResourceKey,
            mime_type: &str,
            bytes: &Arc<Vec<u8>>,
        ) -> AudioProbeResult {
            self.inner.probe_audio(key, mime_type, bytes)
        }

        fn play(
            &self,
            key: &AudioPlaybackKey,
            mime_type: &str,
            bytes: &Arc<Vec<u8>>,
            start_secs: f64,
            rate: f32,
        ) {
            self.inner.play(key, mime_type, bytes, start_secs, rate);
        }

        fn pause(&self, key: &AudioPlaybackKey) {
            self.inner.pause(key);
        }

        fn stop(&self, key: &AudioPlaybackKey) {
            self.inner.stop(key);
        }

        fn seek(&self, key: &AudioPlaybackKey, position_secs: f64) {
            self.inner.seek(key, position_secs);
        }

        fn set_rate(&self, key: &AudioPlaybackKey, rate: f32) {
            self.inner.set_rate(key, rate);
        }

        fn playback_snapshot(
            &self,
            key: &AudioPlaybackKey,
        ) -> blocksuite_editor::block_flow::AudioPlaybackSnapshot {
            self.inner.playback_snapshot(key)
        }

        fn invalidate(&self, key: &AudioResourceKey) {
            self.inner.invalidate(key);
            let cb = self.on_invalidate.lock().unwrap().take();
            if let Some(cb) = cb {
                cb(&self.inner, key);
            }
        }

        fn release_scope(&self, scope_id: u64) {
            self.inner.release_scope(scope_id);
        }
    }

    fn setup_invalidate_switching_scene(
        second_probe: Option<AudioProbeResult>,
    ) -> (
        AudioHostGuard,
        Arc<MockAudioPlaybackHost>,
        Arc<InvalidateSwitchingHost>,
        AudioSession,
    ) {
        let inner = MockAudioPlaybackHost::new();
        if let Some(probe) = second_probe {
            inner.set_probe("blob-audio-2", probe);
        }
        let host = Arc::new(InvalidateSwitchingHost {
            inner: inner.clone(),
            on_invalidate: std::sync::Mutex::new(None),
        });
        let guard = AudioHostGuard::none();
        blocksuite_editor::block_flow::register_audio_playback_host(Some(host.clone()));

        let mut doc = audio_doc(true, false);
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "b-sibling",
            BlockSpec::Attachment {
                name: "Audio-sibling.wav".into(),
                size: 93_286,
                mime_type: "audio/wav".into(),
                source_id: "blob-audio-1".into(),
                caption: String::new(),
                embed: true,
            },
            Some("p-note"),
            None,
            4,
        )
        .unwrap();
        page.add_block(
            "b-other",
            BlockSpec::Attachment {
                name: "Audio-other.wav".into(),
                size: 93_286,
                mime_type: "audio/wav".into(),
                source_id: "blob-audio-2".into(),
                caption: String::new(),
                embed: true,
            },
            Some("p-note"),
            None,
            5,
        )
        .unwrap();
        doc.blobs
            .insert("blob-audio-2".into(), Arc::new(vec![1, 2, 3, 4]));

        let session = AudioSession::open(doc, PlaygroundTheme::Light);
        (guard, inner, host, session)
    }

    #[test]
    fn invalidate_callback_switching_other_audio_state_keeps_sync_and_scrub_clean() {
        let (_guard, inner, host, session) = setup_invalidate_switching_scene(None);
        let audio = |block_id: &str, action| {
            session.overlay(OverlayEvent::Audio {
                block_id: block_id.into(),
                action,
            });
        };

        audio("b-sibling", AudioOverlayAction::TogglePlay);
        let sibling_before = session
            .view(|view, _| view.audio.active_key("b-sibling"))
            .expect("sibling active key");
        let duration = inner.playback_snapshot(&sibling_before).duration_secs;
        assert!(duration > 0.0);

        let sibling_key_for_cb = sibling_before.clone();
        *host.on_invalidate.lock().unwrap() = Some(Box::new(move |mock, res_key| {
            // Synchronously drop the shared sibling's playback, switch the other source's
            // probe state, and emit a wakeup while inside `invalidate`.
            mock.stop(&sibling_key_for_cb);
            mock.set_probe(
                "blob-audio-2",
                AudioProbeResult::Ready(MockAudioPlaybackHost::demo_metadata()),
            );
            blocksuite_editor::block_flow::notify_audio_wakeup(Some(res_key.scope_id));
        }));

        audio("b-sibling", AudioOverlayAction::SeekStart(0.25));
        assert!(session.view(|view, _| view.audio.is_scrubbing()));

        audio("b-audio", AudioOverlayAction::Reload);
        assert!(inner.invalidate_calls().iter().any(|k| {
            k.scope_id == sibling_before.scope_id
                && k.source_id == "blob-audio-1"
                && k.content_hash == sibling_before.content_hash
        }));
        assert!(
            session.view(|view, _| view.audio.active_key("b-sibling").is_none()),
            "stale sibling active_key must be cleared after host drops it inside invalidate"
        );
        assert!(
            session.view(|view, _| !view.audio.is_scrubbing()),
            "active scrub on invalidated sibling must be cleared"
        );

        session.draw();
        audio("b-sibling", AudioOverlayAction::SeekStart(0.6));
        let sibling_after = session
            .view(|view, _| view.audio.active_key("b-sibling"))
            .expect("sibling re-created active key on seek");
        assert!(sibling_after.play_seq > sibling_before.play_seq);
        assert!(
            (inner.playback_snapshot(&sibling_after).position_secs - duration * 0.6).abs() < 1e-4,
            "unexpected seek position: {}",
            inner.playback_snapshot(&sibling_after).position_secs
        );

        audio("b-other", AudioOverlayAction::TogglePlay);
        let other_key = session
            .view(|view, _| view.audio.active_key("b-other"))
            .expect("other active key");
        assert_eq!(
            inner.playback_snapshot(&other_key).state,
            AudioPlayState::Playing
        );
        assert_eq!(
            inner.playback_snapshot(&sibling_after).state,
            AudioPlayState::Paused
        );
    }

    #[test]
    fn invalidate_callback_pending_probe_transitions_loading_to_ready_with_wakeup() {
        let (_guard, inner, host, session) =
            setup_invalidate_switching_scene(Some(AudioProbeResult::Pending));
        let audio = |block_id: &str, action| {
            session.overlay(OverlayEvent::Audio {
                block_id: block_id.into(),
                action,
            });
        };

        audio("b-sibling", AudioOverlayAction::TogglePlay);
        let sibling_before = session
            .view(|view, _| view.audio.active_key("b-sibling"))
            .expect("sibling active key");
        let duration = inner.playback_snapshot(&sibling_before).duration_secs;
        assert!(duration > 0.0);

        let sibling_key_for_cb = sibling_before.clone();
        *host.on_invalidate.lock().unwrap() = Some(Box::new(move |mock, res_key| {
            mock.stop(&sibling_key_for_cb);
            blocksuite_editor::block_flow::notify_audio_wakeup(Some(res_key.scope_id));
        }));

        audio("b-sibling", AudioOverlayAction::SeekStart(0.25));
        assert!(session.view(|view, _| view.audio.is_scrubbing()));

        audio("b-audio", AudioOverlayAction::Reload);
        assert!(inner.invalidate_calls().iter().any(|k| {
            k.scope_id == sibling_before.scope_id
                && k.source_id == "blob-audio-1"
                && k.content_hash == sibling_before.content_hash
        }));
        assert!(
            session.view(|view, _| view.audio.active_key("b-sibling").is_none()),
            "stale sibling active_key must be cleared after host drops it inside invalidate"
        );
        assert!(
            session.view(|view, _| !view.audio.is_scrubbing()),
            "active scrub on invalidated sibling must be cleared"
        );

        // Drain the invalidate wakeup BEFORE reading the baseline so a missing resolve wakeup
        // cannot be masked by the earlier queued notification.
        session.platform.run_until_parked();
        session.draw();
        let other_probe_before = session.view(|view, _| {
            view.audio
                .page_paints
                .get("b-other")
                .map(|p| p.probe.clone())
        });
        assert!(
            matches!(other_probe_before, Some(AudioProbeViewState::Loading)),
            "expected b-other to render Loading while blob-audio-2 probe is Pending, got {other_probe_before:?}"
        );
        let wakeup_before = session.view(|view, _| view.audio.wakeup_count());
        assert!(
            wakeup_before >= 1,
            "expected invalidate wakeup to be drained before resolve baseline"
        );

        inner.resolve_probe(
            "blob-audio-2",
            AudioProbeResult::Ready(MockAudioPlaybackHost::demo_metadata()),
        );
        session.platform.run_until_parked();
        session.draw();

        let wakeup_after = session.view(|view, _| view.audio.wakeup_count());
        assert_eq!(
            wakeup_after,
            wakeup_before + 1,
            "wakeup_count must increment exactly once after resolve_probe"
        );
        let other_probe_after = session.view(|view, _| {
            view.audio
                .page_paints
                .get("b-other")
                .map(|p| p.probe.clone())
        });
        assert!(
            matches!(other_probe_after, Some(AudioProbeViewState::Ready(_))),
            "expected b-other to transition Loading -> Ready after resolve wakeup, got {other_probe_after:?}"
        );

        audio("b-sibling", AudioOverlayAction::SeekStart(0.6));
        let sibling_after = session
            .view(|view, _| view.audio.active_key("b-sibling"))
            .expect("sibling re-created active key on seek");
        assert!(sibling_after.play_seq > sibling_before.play_seq);
        assert!(
            (inner.playback_snapshot(&sibling_after).position_secs - duration * 0.6).abs() < 1e-4,
            "unexpected seek position: {}",
            inner.playback_snapshot(&sibling_after).position_secs
        );

        audio("b-other", AudioOverlayAction::TogglePlay);
        let other_key = session
            .view(|view, _| view.audio.active_key("b-other"))
            .expect("other active key");
        assert_eq!(
            inner.playback_snapshot(&other_key).state,
            AudioPlayState::Playing
        );
        assert_eq!(
            inner.playback_snapshot(&sibling_after).state,
            AudioPlayState::Paused
        );
    }
}
