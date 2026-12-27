//! Host port (`AudioPlaybackHost`), layout geometry, and painter for embedded
//! `audio/*` attachments, matching AFFiNE `0.27.5` `AudioPlayer` and `AudioWaveform`.

mod paint;
pub(crate) use paint::paint_audio_body;

use std::sync::{
    Arc, Mutex, OnceLock, RwLock,
    atomic::{AtomicU64, Ordering},
};

use ui::{App, Direction, Hsla, Pixels, Point, SharedString, Window, point, px};

use crate::{
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    AttachmentControls, BlockBody, CARD_BLOCK_MARGIN, FlowKind, FlowPass, FlowRect, InlineAlign,
    InlineBaseline, InlineStyle, Prim, layout_inline, mirror_x_in_width, paint_quad,
    pdf_preview::fast_pdf_content_hash, truncate_to_width,
};

/// Fixed height of an embedded audio player card: 1 px border, 12 px padding, 52 px name and
/// description, 12 px gap, 32 px waveform, 12 px padding, and 1 px border.
pub const AUDIO_CARD_HEIGHT: f32 = 122.0;
/// Playback rate menu choices matching `audio-player.tsx:50`.
pub const AUDIO_PLAYBACK_RATES: [f32; 7] = [0.5, 0.75, 1.0, 1.5, 1.75, 2.0, 3.0];
/// Snap threshold near track end so `m:ss` displays `duration` at natural completion.
pub const AUDIO_END_SNAP_SECS: f64 = 0.02;
/// Horizontal inset inside the waveform track (`audio-waveform.tsx:25`).
pub const AUDIO_WAVEFORM_PAD_X: f32 = 2.0;
/// Greatest width of the waveform track (`audio-waveform.tsx`).
const AUDIO_WAVEFORM_MAX_WIDTH: f32 = 2000.0;
/// Height of the bar that takes the place of a waveform without points.
const SKELETON_HEIGHT: f32 = 18.0;
/// Card border (1 px) plus inner padding (12 px), matching `audio-player.css.ts`.
pub(super) const AUDIO_CARD_PAD: f32 = 13.0;
/// Reload button of a failed player (`audio-block.css.ts`): its icon, and the space around the
/// icon and the label.
const RELOAD_ICON: f32 = 16.0;
const RELOAD_PADDING: f32 = 4.0;
/// Space between the error text and the Reload button.
const RELOAD_GAP: f32 = 8.0;
/// Smallest error width kept inline beside the rate and play buttons before dropping to the
/// full-width band below `play_btn`.
const MIN_INLINE_ERROR_WIDTH: f32 = 20.0;
/// Vertical clearance above and below the narrow-card failed description row.
const NARROW_DESC_GAP_Y: f32 = 2.0;
/// Line height of an error text that wraps, so two lines end above the waveform.
const ERROR_WRAP_LINE_HEIGHT: f32 = 16.0;

/// Playback state of an audio attachment block (`audio-player.tsx:29`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AudioPlayState {
    #[default]
    Idle,
    Playing,
    Paused,
    Stopped,
    Failed,
}

/// Decoded audio duration and normalized waveform amplitudes (`[0.0, 1.0]`, up to 1000 points).
#[derive(Clone, Debug, PartialEq)]
pub struct AudioMetadata {
    pub duration_secs: f64,
    pub waveform: Arc<[f32]>,
}

/// Result of reading duration and waveform peaks from an audio blob.
#[derive(Clone, Debug, PartialEq)]
pub enum AudioProbeResult {
    Pending,
    Ready(AudioMetadata),
    Failed(String),
}

/// View-side probe state painted on the card.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum AudioProbeViewState {
    #[default]
    Loading,
    Ready(Arc<[f32]>),
    Failed(SharedString),
}

/// Current playback state polled from the host for one audio block.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioPlaybackSnapshot {
    pub state: AudioPlayState,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub rate: f32,
    pub error: Option<Arc<str>>,
}

impl Default for AudioPlaybackSnapshot {
    fn default() -> Self {
        Self {
            state: AudioPlayState::Idle,
            position_secs: 0.0,
            duration_secs: 0.0,
            rate: 1.0,
            error: None,
        }
    }
}

/// Per-frame dynamic paint state for an embedded audio block (carried in [`super::BlockPaint`],
/// avoiding `FlowLayout` relayouts during playback ticks, seeks, or rate changes).
#[derive(Clone, Debug, PartialEq)]
pub struct AudioPlaybackPaint {
    pub probe: AudioProbeViewState,
    pub state: AudioPlayState,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub rate: f32,
    pub can_reload: bool,
}

impl Default for AudioPlaybackPaint {
    fn default() -> Self {
        Self {
            probe: AudioProbeViewState::Loading,
            state: AudioPlayState::Idle,
            position_secs: 0.0,
            duration_secs: 0.0,
            rate: 1.0,
            can_reload: false,
        }
    }
}

/// Resource identity separating decoded metadata/waveform caching from block playback state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AudioResourceKey {
    pub scope_id: u64,
    pub source_id: String,
    pub content_hash: u64,
}

/// Playback identity distinguishing separate blocks sharing the same source blob and rejecting
/// stale async callbacks via monotonic `play_seq`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AudioPlaybackKey {
    pub scope_id: u64,
    pub block_id: String,
    pub source_id: String,
    pub content_hash: u64,
    pub play_seq: u64,
}

/// Fast sampled content fingerprint for audio blobs (guards against same-`source_id` replacement).
pub fn fast_blob_content_hash(bytes: &[u8]) -> u64 {
    fast_pdf_content_hash(bytes)
}

/// Platform port that probes audio metadata and drives playback.
///
/// Hosts enforce single-active-player exclusivity inside [`Self::play`], reject stale
/// `play_seq` calls, and emit a preview wakeup when async state changes.
pub trait AudioPlaybackHost: Send + Sync {
    fn probe_audio(
        &self,
        key: &AudioResourceKey,
        mime_type: &str,
        bytes: &Arc<Vec<u8>>,
    ) -> AudioProbeResult;

    fn play(
        &self,
        key: &AudioPlaybackKey,
        mime_type: &str,
        bytes: &Arc<Vec<u8>>,
        position_secs: f64,
        rate: f32,
    );

    fn pause(&self, key: &AudioPlaybackKey);
    fn stop(&self, key: &AudioPlaybackKey);
    fn seek(&self, key: &AudioPlaybackKey, position_secs: f64);
    fn set_rate(&self, key: &AudioPlaybackKey, rate: f32);
    fn playback_snapshot(&self, key: &AudioPlaybackKey) -> AudioPlaybackSnapshot;
    fn invalidate(&self, key: &AudioResourceKey);
    fn release_scope(&self, scope_id: u64);
}

fn audio_host_slot() -> &'static RwLock<Option<Arc<dyn AudioPlaybackHost>>> {
    static SLOT: OnceLock<RwLock<Option<Arc<dyn AudioPlaybackHost>>>> = OnceLock::new();
    SLOT.get_or_init(|| RwLock::new(None))
}

/// Register or clear the process-wide [`AudioPlaybackHost`].
pub fn register_audio_playback_host(host: Option<Arc<dyn AudioPlaybackHost>>) {
    if let Ok(mut guard) = audio_host_slot().write() {
        *guard = host;
    }
    notify_audio_wakeup(None);
}

type AudioWakeupSlot = (u64, u64, Arc<dyn Fn() + Send + Sync>);

fn audio_wakeup_registry() -> &'static Mutex<Vec<AudioWakeupSlot>> {
    static REG: OnceLock<Mutex<Vec<AudioWakeupSlot>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Vec::new()))
}

/// Guard that unregisters a directed audio wakeup callback on `Drop`.
pub struct AudioWakeupSubscription {
    token: u64,
}

impl Drop for AudioWakeupSubscription {
    fn drop(&mut self) {
        if let Ok(mut list) = audio_wakeup_registry().lock() {
            list.retain(|(_, tok, _)| *tok != self.token);
        }
    }
}

/// Subscribe a directed wakeup callback for `scope_id` (independent of preview workers).
pub fn subscribe_audio_wakeup(
    scope_id: u64,
    cb: Arc<dyn Fn() + Send + Sync>,
) -> AudioWakeupSubscription {
    static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
    let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut list) = audio_wakeup_registry().lock() {
        list.push((scope_id, token, cb));
    }
    AudioWakeupSubscription { token }
}

/// Wake one view (`Some(scope_id)`) or all views (`None`) after async audio state changes.
pub fn notify_audio_wakeup(scope_id: Option<u64>) {
    let targets: Vec<Arc<dyn Fn() + Send + Sync>> = audio_wakeup_registry()
        .lock()
        .map(|list| {
            list.iter()
                .filter(|(sid, _, _)| scope_id.is_none_or(|t| t == *sid))
                .map(|(_, _, cb)| Arc::clone(cb))
                .collect()
        })
        .unwrap_or_default();
    for cb in targets {
        cb();
    }
}

/// Return the currently registered [`AudioPlaybackHost`], if any.
pub fn audio_playback_host() -> Option<Arc<dyn AudioPlaybackHost>> {
    audio_host_slot()
        .read()
        .ok()
        .and_then(|guard| guard.clone())
}

/// Whether a host registered an [`AudioPlaybackHost`]. When `false`, audio attachments stay
/// honest normal file cards instead of rendering non-functional player controls.
pub fn has_audio_playback_host() -> bool {
    audio_host_slot()
        .read()
        .ok()
        .is_some_and(|guard| guard.is_some())
}

/// Interactive sub-regions of an embedded audio player card, in block-local coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttachmentAudioControls {
    pub card_rect: FlowRect,
    pub play_btn: FlowRect,
    /// Place of the rate button at its widest label.
    pub rate_slot: FlowRect,
    /// Width of the rate button at each of [`AUDIO_PLAYBACK_RATES`].
    pub rate_widths: [f32; AUDIO_PLAYBACK_RATES.len()],
    pub waveform_rect: FlowRect,
    pub reload_width: f32,
    pub description_rect: FlowRect,
    pub left_time_rect: FlowRect,
    pub right_time_rect: FlowRect,
    pub direction: Direction,
}

/// Resolved block-local layout of the failed-state error text and Reload button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FailedDescriptionLayout {
    pub error_rect: FlowRect,
    pub reload_rect: FlowRect,
    pub max_error_width: f32,
    pub allow_wrap: bool,
}

impl AttachmentAudioControls {
    pub(crate) fn translated(self, dx: f32, dy: f32) -> Self {
        Self {
            card_rect: self.card_rect.translated(dx, dy),
            play_btn: self.play_btn.translated(dx, dy),
            rate_slot: self.rate_slot.translated(dx, dy),
            waveform_rect: self.waveform_rect.translated(dx, dy),
            description_rect: self.description_rect.translated(dx, dy),
            left_time_rect: self.left_time_rect.translated(dx, dy),
            right_time_rect: self.right_time_rect.translated(dx, dy),
            ..self
        }
    }

    /// Rate button around the label of `rate`, with its end at the end of the slot.
    pub fn rate_btn(&self, rate: f32) -> FlowRect {
        let slot = self.rate_slot;
        let w = AUDIO_PLAYBACK_RATES
            .iter()
            .position(|r| (r - rate).abs() < 1e-3)
            .map_or(slot.w, |i| self.rate_widths[i]);
        let x = mirror_x_in_width(slot.w - w, w, slot.w, self.direction);
        FlowRect::new(slot.x + x, slot.y, w, slot.h)
    }

    fn uses_narrow_failed_layout(&self) -> bool {
        self.description_rect.w < self.reload_width + RELOAD_GAP + MIN_INLINE_ERROR_WIDTH
    }

    /// Resolve the failed-state error and Reload rectangles in block-local coordinates.
    ///
    /// At normal card widths, the error text and Reload button share `description_rect` beside
    /// the rate and play controls (matching JS `0.27.5` `styles.description`). On narrow cards
    /// where `description_rect` cannot fit both without colliding with `rate_slot` or `play_btn`,
    /// the failed row drops into the full-width band strictly between `play_btn` and
    /// `waveform_rect` as a single-line row.
    pub fn failed_description_layout(&self, error_width: f32) -> FailedDescriptionLayout {
        if !self.uses_narrow_failed_layout() {
            let row = self.description_rect;
            let max_error_w = row.w - self.reload_width - RELOAD_GAP;
            let error_w = error_width.min(max_error_w);
            let error_x = row.x + mirror_x_in_width(0.0, error_w, row.w, self.direction);
            let reload_x = row.x
                + mirror_x_in_width(
                    error_w + RELOAD_GAP,
                    self.reload_width,
                    row.w,
                    self.direction,
                );
            return FailedDescriptionLayout {
                error_rect: FlowRect::new(error_x, row.y, error_w, row.h),
                reload_rect: FlowRect::new(reload_x, row.y, self.reload_width, row.h),
                max_error_width: max_error_w,
                allow_wrap: true,
            };
        }

        let inner_x = self.card_rect.x + AUDIO_CARD_PAD;
        let inner_w = (self.card_rect.w - 2.0 * AUDIO_CARD_PAD).max(0.0);
        let top = self.play_btn.bottom().max(self.rate_slot.bottom()) + NARROW_DESC_GAP_Y;
        let bottom = self.waveform_rect.y - NARROW_DESC_GAP_Y;
        let row_h = (bottom - top).max(0.0);
        let reload_w = self.reload_width.min(inner_w);
        let max_error_w = (inner_w - reload_w - RELOAD_GAP).max(0.0);
        let error_w = error_width.min(max_error_w);
        let error_x = inner_x + mirror_x_in_width(0.0, error_w, inner_w, self.direction);
        let reload_offset = if max_error_w > 0.0 {
            error_w + RELOAD_GAP
        } else {
            0.0
        };
        let reload_x =
            inner_x + mirror_x_in_width(reload_offset, reload_w, inner_w, self.direction);
        FailedDescriptionLayout {
            error_rect: FlowRect::new(error_x, top, error_w, row_h),
            reload_rect: FlowRect::new(reload_x, top, reload_w, row_h),
            max_error_width: max_error_w,
            allow_wrap: false,
        }
    }

    /// Reload button right after `error` in the failed description row.
    pub fn reload_btn(&self, error: &str, window: &Window) -> FlowRect {
        self.failed_description_layout_for_error(error, window)
            .0
            .reload_rect
    }

    pub(super) fn failed_description_layout_for_error<'a>(
        &self,
        error: &'a str,
        window: &Window,
    ) -> (FailedDescriptionLayout, std::borrow::Cow<'a, str>) {
        let text = if self.uses_narrow_failed_layout() && error.contains('\n') {
            std::borrow::Cow::Owned(error.replace('\n', " "))
        } else {
            std::borrow::Cow::Borrowed(error)
        };
        let style = description_style(Hsla::default());
        let measured_w = f32::from(truncate_to_width(window, &text, &style, f32::MAX).width());
        (self.failed_description_layout(measured_w), text)
    }

    /// Map a block-local horizontal pointer coordinate inside `waveform_rect` to `[0.0, 1.0]`.
    pub fn progress_from_local_x(&self, local_x: f32) -> f64 {
        let avail = (self.waveform_rect.w - AUDIO_WAVEFORM_PAD_X * 2.0).max(1.0);
        let rel = (local_x - self.waveform_rect.x - AUDIO_WAVEFORM_PAD_X) / avail;
        f64::from(rel.clamp(0.0, 1.0))
    }
}

/// Theme and static metadata stored on `Prim::AudioBody` so dynamic playback ticks repaint
/// without triggering a `FlowLayout` pass.
#[derive(Clone)]
pub(crate) struct AudioBodyPrim {
    pub controls: AttachmentAudioControls,
    pub size_text: String,
    pub reload_label: String,
    pub text_secondary: Hsla,
    pub icon: Hsla,
    pub background_secondary: Hsla,
    pub skeleton: Hsla,
    pub text_placeholder: Hsla,
    pub timeline_indicator: Hsla,
    pub status_error: Hsla,
    pub button_primary: Hsla,
}

/// Text of the description row and the rate button.
fn description_style(color: Hsla) -> InlineStyle {
    InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, color)
}

fn reload_style(color: Hsla) -> InlineStyle {
    InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_sm_px, 500.0, color)
}

/// Format a file size as the `bytes` package does for `audio-block.tsx`: up to two decimals and
/// no space.
fn format_audio_size(bytes: i64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes.max(0) as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{}{}", (value * 100.0).round() / 100.0, UNITS[unit])
}

/// Format seconds as `m:ss` (`audio-player.tsx:17-21`), clamping negative or non-finite values.
pub fn format_audio_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0:00".to_string();
    }
    let total = seconds.floor() as u64;
    let mins = total / 60;
    let secs = total % 60;
    format!("{mins}:{secs:02}")
}

/// Format playback rate (`0.5x`, `0.75x`, `1x`, `1.5x`, `1.75x`, `2x`, `3x`) without trailing `.0`.
pub fn format_playback_rate(rate: f32) -> String {
    if !rate.is_finite() || rate <= 0.0 {
        return "1x".to_string();
    }
    let rounded = (rate * 100.0).round() / 100.0;
    if (rounded.fract()).abs() < 1e-4 {
        format!("{}x", rounded as i32)
    } else if ((rounded * 10.0).fract()).abs() < 1e-3 {
        format!("{:.1}x", rounded)
    } else {
        format!("{:.2}x", rounded)
    }
}

/// Snap playback position to `duration_secs` when within [`AUDIO_END_SNAP_SECS`] of the end.
pub fn display_audio_position(position_secs: f64, duration_secs: f64) -> f64 {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return 0.0;
    }
    if !position_secs.is_finite() || position_secs <= 0.0 {
        return 0.0;
    }
    if position_secs >= duration_secs || (duration_secs - position_secs).abs() < AUDIO_END_SNAP_SECS
    {
        duration_secs
    } else {
        position_secs
    }
}

/// Resample normalized waveform amplitudes (`0.0..=1.0`) into `bar_count` bars with floor `0.1`,
/// matching `audio-waveform.tsx:55-61` while guarding against short/silent/NaN inputs.
pub fn resample_waveform(peaks: &[f32], bar_count: usize) -> Vec<f32> {
    if peaks.is_empty() || bar_count == 0 {
        return Vec::new();
    }
    let len = peaks.len();
    let step = len as f64 / bar_count as f64;
    let mut out = Vec::with_capacity(bar_count);
    for i in 0..bar_count {
        let start = ((i as f64) * step).floor() as usize;
        let end = (((i + 1) as f64) * step).floor() as usize;
        let start = start.min(len - 1);
        let end = end.max(start + 1).min(len);
        let mut sum = 0.0f32;
        let mut count = 0usize;
        for &v in &peaks[start..end] {
            if v.is_finite() {
                sum += v.clamp(0.0, 1.0);
                count += 1;
            }
        }
        let mean = if count > 0 { sum / count as f32 } else { 0.0 };
        out.push(mean.max(0.1).clamp(0.1, 1.0));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_audio_time_and_rate_match_js_specs() {
        for (secs, want) in [
            (-5.0, "0:00"),
            (f64::NAN, "0:00"),
            (f64::INFINITY, "0:00"),
            (0.0, "0:00"),
            (7.9, "0:07"),
            (60.0, "1:00"),
            (125.4, "2:05"),
            (3661.0, "61:01"),
        ] {
            assert_eq!(format_audio_time(secs), want, "secs={secs}");
        }
        for (rate, want) in [
            (0.5, "0.5x"),
            (0.75, "0.75x"),
            (1.0, "1x"),
            (1.5, "1.5x"),
            (1.75, "1.75x"),
            (2.0, "2x"),
            (3.0, "3x"),
            (0.0, "1x"),
            (f32::NAN, "1x"),
        ] {
            assert_eq!(format_playback_rate(rate), want, "rate={rate}");
        }
    }

    #[test]
    fn display_audio_position_snaps_within_threshold_at_end() {
        assert_eq!(display_audio_position(9.99, 10.0), 10.0);
        assert_eq!(display_audio_position(9.95, 10.0), 9.95);
        assert_eq!(display_audio_position(12.0, 10.0), 10.0);
        assert_eq!(display_audio_position(-1.0, 10.0), 0.0);
        assert_eq!(display_audio_position(3.0, 0.0), 0.0);
    }

    #[test]
    fn resample_waveform_handles_empty_short_silent_and_nan_inputs() {
        assert!(resample_waveform(&[], 10).is_empty());
        assert!(resample_waveform(&[0.5], 0).is_empty());
        let silent = resample_waveform(&[0.0, 0.0, 0.0], 5);
        assert_eq!(silent, vec![0.1; 5]);
        let mixed = resample_waveform(&[f32::NAN, 0.8, 0.4, 2.0], 2);
        assert_eq!(mixed.len(), 2);
        assert!((mixed[0] - 0.8).abs() < 1e-5);
        assert!((mixed[1] - 0.7).abs() < 1e-5);
    }

    #[test]
    fn format_audio_size_matches_the_bytes_package() {
        for (bytes, text) in [
            (-1, "0B"),
            (0, "0B"),
            (1023, "1023B"),
            (1024, "1KB"),
            (1536, "1.5KB"),
            (93_286, "91.1KB"),
            (93_300, "91.11KB"),
            (1_048_575, "1024KB"),
            (1_100_000, "1.05MB"),
            (5 * 1024 * 1024 * 1024, "5GB"),
        ] {
            assert_eq!(format_audio_size(bytes), text, "{bytes}");
        }
    }
}
