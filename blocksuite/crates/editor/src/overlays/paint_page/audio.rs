//! Interactive hit targets for embedded `audio/*` attachment blocks in Page mode and
//! Edgeless Active Notes: Play/Pause, playback rate dropdown trigger, waveform scrub track,
//! and conditional Reload button on probe/blob failure.

use ui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, SharedString, Window, prelude::*,
    px,
};

use crate::{
    block_flow::{AttachmentAudioControls, FlowBlock, FlowRect, PAGE_SURFACE_ID, PageViewport},
    overlays::transform::{OverlayScreenTransform, viewport_contains, viewport_intersects},
    theme::Palette,
};

use super::*;

const TOUCH_MIN_TARGET: f32 = 44.0;

/// Coordinate space shared by Page mode and Edgeless Active Note audio overlays and scrub math.
#[derive(Clone, Copy, Debug)]
pub enum AudioHitSpace {
    Page {
        viewport: PageViewport,
        vp_origin: (f32, f32),
        pane_origin: (f32, f32),
        scene_transform: Option<OverlayScreenTransform>,
    },
    ActiveNote {
        transform: OverlayScreenTransform,
        vp_origin: (f32, f32),
        vp_size: (f32, f32),
    },
}

/// Resolved viewport-local hit rectangles for one audio card, guaranteed pairwise disjoint
/// while preserving every control's visible body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioControlHitRects {
    pub play: FlowRect,
    pub rate: FlowRect,
    pub waveform: Option<FlowRect>,
    pub reload: Option<FlowRect>,
}

fn expand_touch(r: FlowRect) -> FlowRect {
    let pad_x = ((TOUCH_MIN_TARGET - r.w).max(0.0) * 0.5).ceil();
    let pad_y = ((TOUCH_MIN_TARGET - r.h).max(0.0) * 0.5).ceil();
    FlowRect::new(
        r.x - pad_x,
        r.y - pad_y,
        r.w + 2.0 * pad_x,
        r.h + 2.0 * pad_y,
    )
}

fn rects_overlap(a: &FlowRect, b: &FlowRect) -> bool {
    a.x < b.right() && a.right() > b.x && a.y < b.bottom() && a.bottom() > b.y
}

fn clamp_right(rect: &mut FlowRect, limit: f32) {
    if rect.right() > limit {
        let mut w = (limit - rect.x).max(0.0);
        if rect.x + w > limit {
            w = f32::from_bits(w.to_bits().saturating_sub(1));
        }
        rect.w = w.max(0.0);
    }
    if limit.fract() == 0.0 && rect.x.round() + rect.w.round() > limit {
        rect.x = rect.x.round();
        rect.w = (limit - rect.x).max(0.0);
    }
}

fn clamp_left(rect: &mut FlowRect, limit: f32) {
    if rect.x < limit {
        let right = rect.right();
        rect.x = limit;
        rect.w = (right - limit).max(0.0);
    }
}

fn clamp_bottom(rect: &mut FlowRect, limit: f32) {
    if rect.bottom() > limit {
        let mut h = (limit - rect.y).max(0.0);
        if rect.y + h > limit {
            h = f32::from_bits(h.to_bits().saturating_sub(1));
        }
        rect.h = h.max(0.0);
    }
    if limit.fract() == 0.0 && rect.y.round() + rect.h.round() > limit {
        rect.y = rect.y.round();
        rect.h = (limit - rect.y).max(0.0);
    }
}

fn clamp_top(rect: &mut FlowRect, limit: f32) {
    if rect.y < limit {
        let bottom = rect.bottom();
        rect.y = limit;
        rect.h = (bottom - limit).max(0.0);
    }
}

/// Split overlapping touch-expanded hit rectangles along the midpoint between their exact
/// flow-space visible bodies so non-integer zooms (such as `0.6x`) never flip separating-axis
/// boundaries due to screen-space `f32` rounding.
fn resolve_disjoint_touch_hits(
    space: AudioHitSpace,
    block_rect: FlowRect,
    flow_visible: &[FlowRect],
    hits: &mut [FlowRect],
) {
    let n = flow_visible.len();
    for i in 0..n {
        for j in (i + 1)..n {
            if !rects_overlap(&hits[i], &hits[j]) {
                continue;
            }
            let (fi, fj) = (flow_visible[i], flow_visible[j]);
            let sep_x = if fi.right() <= fj.x {
                Some((fj.x - fi.right(), 0.5 * (fi.right() + fj.x), true))
            } else if fj.right() <= fi.x {
                Some((fi.x - fj.right(), 0.5 * (fj.right() + fi.x), false))
            } else {
                None
            };
            let sep_y = if fi.bottom() <= fj.y {
                Some((fj.y - fi.bottom(), 0.5 * (fi.bottom() + fj.y), true))
            } else if fj.bottom() <= fi.y {
                Some((fi.y - fj.bottom(), 0.5 * (fj.bottom() + fi.y), false))
            } else {
                None
            };
            let split_x = |mid_flow_x: f32, i_left: bool, hits: &mut [FlowRect]| {
                let mid_x = space
                    .to_local(FlowRect::new(
                        block_rect.x + mid_flow_x,
                        block_rect.y,
                        0.0,
                        0.0,
                    ))
                    .x
                    .round();
                if i_left {
                    clamp_right(&mut hits[i], mid_x);
                    clamp_left(&mut hits[j], mid_x);
                } else {
                    clamp_right(&mut hits[j], mid_x);
                    clamp_left(&mut hits[i], mid_x);
                }
            };
            let split_y = |mid_flow_y: f32, i_above: bool, hits: &mut [FlowRect]| {
                let mid_y = space
                    .to_local(FlowRect::new(
                        block_rect.x,
                        block_rect.y + mid_flow_y,
                        0.0,
                        0.0,
                    ))
                    .y
                    .round();
                if i_above {
                    clamp_bottom(&mut hits[i], mid_y);
                    clamp_top(&mut hits[j], mid_y);
                } else {
                    clamp_bottom(&mut hits[j], mid_y);
                    clamp_top(&mut hits[i], mid_y);
                }
            };
            match (sep_x, sep_y) {
                (Some((dx, mid_flow_x, i_left)), Some((dy, mid_flow_y, i_above))) => {
                    if dx >= dy {
                        split_x(mid_flow_x, i_left, hits);
                    } else {
                        split_y(mid_flow_y, i_above, hits);
                    }
                }
                (Some((_, mid_flow_x, i_left)), None) => split_x(mid_flow_x, i_left, hits),
                (None, Some((_, mid_flow_y, i_above))) => split_y(mid_flow_y, i_above, hits),
                (None, None) => {}
            }
        }
    }
}

impl AudioHitSpace {
    pub fn to_local(self, world: FlowRect) -> FlowRect {
        match self {
            Self::Page { viewport, .. } => viewport.to_local(&world),
            Self::ActiveNote {
                transform,
                vp_origin,
                ..
            } => transform.rect_to_viewport(vp_origin, &world),
        }
    }

    pub fn window_to_local(self, win_x: f32, win_y: f32) -> (f32, f32) {
        let vp_origin = match self {
            Self::Page { vp_origin, .. } | Self::ActiveNote { vp_origin, .. } => vp_origin,
        };
        (win_x - vp_origin.0, win_y - vp_origin.1)
    }

    /// Map a window-space pointer position to flow-layout world X without double-subtracting
    /// `pane_origin` in Active Notes (whose `transform.origin` is already in window coordinates).
    pub fn window_to_flow_x(self, win_x: f32, win_y: f32) -> f32 {
        match self {
            Self::Page {
                viewport,
                pane_origin,
                scene_transform,
                ..
            } => match scene_transform {
                Some(t) => {
                    t.screen_to_local(win_x - pane_origin.0, win_y - pane_origin.1)
                        .0
                }
                None => win_x - pane_origin.0 - viewport.column_x,
            },
            Self::ActiveNote { transform, .. } => transform.screen_to_local(win_x, win_y).0,
        }
    }

    /// Resolve all visible controls of an audio card into viewport-local hit rectangles,
    /// applying screen-space 44 px touch expansion, card-vertical bounds clamping, and exact
    /// flow-space separating-axis midpoint splitting.
    pub fn resolve_hit_rects(
        self,
        block_rect: FlowRect,
        audio: &AttachmentAudioControls,
        rate: f32,
        audio_ready: bool,
        reload_rect: Option<FlowRect>,
        is_touch: bool,
    ) -> AudioControlHitRects {
        let map_visible = |r: FlowRect| self.to_local(r.translated(block_rect.x, block_rect.y));
        let mut flow_visible = [FlowRect::new(0.0, 0.0, 0.0, 0.0); 4];
        let mut visible = [FlowRect::new(0.0, 0.0, 0.0, 0.0); 4];
        let mut len = 0usize;
        flow_visible[len] = audio.play_btn;
        visible[len] = map_visible(audio.play_btn);
        let play_idx = len;
        len += 1;
        let rate_flow = audio.rate_btn(rate);
        flow_visible[len] = rate_flow;
        visible[len] = map_visible(rate_flow);
        let rate_idx = len;
        len += 1;
        let wf_idx = audio_ready.then(|| {
            flow_visible[len] = audio.waveform_rect;
            visible[len] = map_visible(audio.waveform_rect);
            let idx = len;
            len += 1;
            idx
        });
        let reload_idx = reload_rect.map(|r| {
            flow_visible[len] = r;
            visible[len] = map_visible(r);
            let idx = len;
            len += 1;
            idx
        });

        let card_local = map_visible(audio.card_rect);
        let mut hits = visible;
        if is_touch {
            for (hit, vis) in hits[..len].iter_mut().zip(&visible[..len]) {
                let mut expanded = expand_touch(*hit);
                // Keep 44 px touch expansion within the card's vertical bounds so low-zoom
                // cards cannot invade adjacent stacked audio cards, while preserving visible bodies.
                clamp_top(&mut expanded, card_local.y.min(vis.y));
                clamp_bottom(&mut expanded, card_local.bottom().max(vis.bottom()));
                *hit = expanded;
            }
            resolve_disjoint_touch_hits(self, block_rect, &flow_visible[..len], &mut hits[..len]);
        }

        AudioControlHitRects {
            play: hits[play_idx],
            rate: hits[rate_idx],
            waveform: wf_idx.map(|i| hits[i]),
            reload: reload_idx.map(|i| hits[i]),
        }
    }

    /// Hit-test a Ready audio waveform at window coordinates using the exact same screen-space
    /// mapping, viewport culling, 44 px touch expansion, and sibling non-overlap resolution as
    /// overlay mounting.
    pub fn hit_test_waveform(
        self,
        block_rect: FlowRect,
        audio: &AttachmentAudioControls,
        rate: f32,
        is_touch: bool,
        win_x: f32,
        win_y: f32,
    ) -> Option<f32> {
        let hits = self.resolve_hit_rects(block_rect, audio, rate, true, None, is_touch);
        let wf = hits.waveform?;
        if !self.intersects_local(&wf) {
            return None;
        }
        let (lx, ly) = self.window_to_local(win_x, win_y);
        if lx >= wf.x && lx <= wf.right() && ly >= wf.y && ly <= wf.bottom() {
            let world_x = self.window_to_flow_x(win_x, win_y);
            return Some(audio.progress_from_local_x(world_x - block_rect.x) as f32);
        }
        None
    }

    fn intersects_local(self, local: &FlowRect) -> bool {
        match self {
            Self::Page { viewport, .. } => local.bottom() > 0.0 && local.y < viewport.height,
            Self::ActiveNote { vp_size, .. } => viewport_intersects(local, vp_size.0, vp_size.1),
        }
    }

    fn fully_visible_local(self, local: &FlowRect) -> bool {
        match self {
            Self::Page { viewport, .. } => local.y >= 0.0 && local.bottom() <= viewport.height,
            Self::ActiveNote { vp_size, .. } => viewport_contains(local, vp_size.0, vp_size.1),
        }
    }

    fn scale(self) -> f32 {
        match self {
            Self::Page { .. } => 1.0,
            Self::ActiveNote { transform, .. } => transform.scale,
        }
    }

    fn id_prefix(self) -> &'static str {
        match self {
            Self::Page { .. } => "audio",
            Self::ActiveNote { .. } => "an-audio",
        }
    }
}

impl Overlays {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_audio_controls<V: OverlayHost>(
        &self,
        block: &FlowBlock,
        rect: FlowRect,
        audio: &AttachmentAudioControls,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        let is_touch = scene.is_touch || scene.form_factor.is_touch_form_factor();
        let ui_state = scene
            .audio_ui
            .as_ref()
            .and_then(|map| map.get(&block.block_id));
        let pane_origin = (
            f32::from(scene.pane_origin.x),
            f32::from(scene.pane_origin.y),
        );
        self.push_audio_controls_in_space(
            block,
            rect,
            audio,
            ui_state,
            is_touch,
            AudioHitSpace::Page {
                viewport,
                vp_origin: (pane_origin.0, pane_origin.1 + scene.topbar_height),
                pane_origin,
                scene_transform: scene.screen_transform,
            },
            palette,
            window,
            cx,
            elements,
        );
    }

    /// Push interactive audio player hit targets for an embedded `audio/*` block inside an
    /// Edgeless Active Note, sharing touch expansion, viewport culling, and seek math with Page.
    #[allow(clippy::too_many_arguments)]
    pub fn push_active_note_audio_controls<V: OverlayHost>(
        &self,
        block: &FlowBlock,
        rect: FlowRect,
        audio: &AttachmentAudioControls,
        ui_state: Option<&AudioOverlayUiState>,
        is_touch: bool,
        transform: OverlayScreenTransform,
        vp_origin: (f32, f32),
        vp_size: (f32, f32),
        palette: &Palette,
        window: &Window,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        self.push_audio_controls_in_space(
            block,
            rect,
            audio,
            ui_state,
            is_touch,
            AudioHitSpace::ActiveNote {
                transform,
                vp_origin,
                vp_size,
            },
            palette,
            window,
            cx,
            elements,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_audio_controls_in_space<V: OverlayHost>(
        &self,
        block: &FlowBlock,
        rect: FlowRect,
        audio: &AttachmentAudioControls,
        ui_state: Option<&AudioOverlayUiState>,
        is_touch: bool,
        space: AudioHitSpace,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        let audio_ready = ui_state.is_some_and(|u| u.is_ready);
        let reload_rect = ui_state
            .and_then(|u| u.reload_error.as_deref())
            .map(|error| audio.reload_btn(error, window));
        let rate = ui_state.map_or(1.0, |u| u.rate);
        let hits = space.resolve_hit_rects(rect, audio, rate, audio_ready, reload_rect, is_touch);
        let prefix = space.id_prefix();
        let hover = palette
            .theme
            .css_var("--affine-v2-layer-background-hoverOverlay")
            .unwrap_or(palette.hover);

        // 1. Play / Pause circular button.
        let play_local = hits.play;
        if space.intersects_local(&play_local) {
            let ev = OverlayEvent::Audio {
                block_id: block.block_id.clone(),
                action: AudioOverlayAction::TogglePlay,
            };
            let mut el = place(play_local)
                .id(SharedString::from(format!(
                    "{prefix}-play-{}",
                    block.block_id
                )))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
            if space.fully_visible_local(&play_local) {
                el = el.snapshot(
                    ui::snap_id!("{}.audio_play", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                );
            }
            elements.push(el.into_any_element());
        }

        // 2. Playback rate dropdown trigger (`{rate}x`).
        let rate_local = hits.rate;
        if space.intersects_local(&rate_local) {
            let ev = OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::AudioRate(
                block.block_id.clone(),
            ));
            let mut el = place(rate_local)
                .id(SharedString::from(format!(
                    "{prefix}-rate-{}",
                    block.block_id
                )))
                .cursor_pointer()
                .rounded(px((8.0 * space.scale()).max(2.0)))
                .hover(move |s| s.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
            if space.fully_visible_local(&rate_local) {
                el = el.snapshot(
                    ui::snap_id!("{}.audio_rate", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                );
            }
            elements.push(el.into_any_element());
        }

        // 3. Waveform scrub track. Mount only when Ready so non-ready cards skip scrub.
        if let Some(wf_local) = hits.waveform
            && space.intersects_local(&wf_local)
        {
            let bid = block.block_id.clone();
            let controls = *audio;
            let block_x = rect.x;
            let mut el = place(wf_local)
                .id(SharedString::from(format!(
                    "{prefix}-waveform-{}",
                    block.block_id
                )))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, ev: &MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        let win_x = f32::from(ev.position.x);
                        let win_y = f32::from(ev.position.y);
                        let world_x = space.window_to_flow_x(win_x, win_y);
                        let progress = controls.progress_from_local_x(world_x - block_x);
                        view.dispatch_overlay(
                            OverlayEvent::Audio {
                                block_id: bid.clone(),
                                action: AudioOverlayAction::SeekStart(progress as f32),
                            },
                            w,
                            cx,
                        );
                    }),
                );
            if space.fully_visible_local(&wf_local) {
                el = el.snapshot(
                    ui::snap_id!("{}.audio_waveform", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                );
            }
            elements.push(el.into_any_element());
        }

        // 4. Reload button (mounted only when failed and a real retry channel exists).
        if let Some(reload_local) = hits.reload
            && space.intersects_local(&reload_local)
        {
            let ev = OverlayEvent::Audio {
                block_id: block.block_id.clone(),
                action: AudioOverlayAction::Reload,
            };
            let mut el = place(reload_local)
                .id(SharedString::from(format!(
                    "{prefix}-reload-{}",
                    block.block_id
                )))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
            if space.fully_visible_local(&reload_local) {
                el = el.snapshot(
                    ui::snap_id!("{}.audio_reload", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                );
            }
            elements.push(el.into_any_element());
        }
    }
}

#[cfg(test)]
mod tests {
    use ui::Direction;

    use crate::block_flow::{AUDIO_CARD_HEIGHT, AUDIO_PLAYBACK_RATES, AttachmentAudioControls};

    use super::*;

    fn sample_controls(card_w: f32, direction: Direction) -> AttachmentAudioControls {
        let pad = 13.0;
        let play_size = 40.0;
        let gap = 8.0;
        let rate_w = 53.0;
        let inner_w = card_w - 2.0 * pad;
        let left_w = (inner_w - play_size - gap - rate_w - 12.0).max(40.0);
        let time_w = 48.0;
        let wf_w = (inner_w - 2.0 * (time_w + gap)).max(20.0);
        let mirror = |x: f32, w: f32| match direction {
            Direction::Ltr => x,
            Direction::Rtl => card_w - x - w,
        };
        AttachmentAudioControls {
            card_rect: FlowRect::new(0.0, 0.0, card_w, AUDIO_CARD_HEIGHT),
            play_btn: FlowRect::new(
                mirror(card_w - pad - play_size, play_size),
                pad,
                play_size,
                play_size,
            ),
            rate_slot: FlowRect::new(
                mirror(card_w - pad - play_size - gap - rate_w, rate_w),
                19.0,
                rate_w,
                28.0,
            ),
            rate_widths: [40.0; AUDIO_PLAYBACK_RATES.len()],
            waveform_rect: FlowRect::new(mirror(pad + time_w + gap, wf_w), 77.0, wf_w, 32.0),
            reload_width: 72.0,
            description_rect: FlowRect::new(mirror(pad, left_w), 41.0, left_w, 24.0),
            left_time_rect: FlowRect::new(pad, 77.0, time_w, 32.0),
            right_time_rect: FlowRect::new(card_w - pad - time_w, 77.0, time_w, 32.0),
            direction,
        }
    }

    #[test]
    fn resolve_hit_rects_keeps_all_controls_disjoint_across_non_integer_zooms_and_widths() {
        let zooms = [0.25_f32, 0.5, 0.6, 0.75, 1.0, 1.25, 1.5];
        let widths = [180.0_f32, 200.0, 220.0, 237.0, 390.0, 752.0];
        let block_rect = FlowRect::new(0.0, 0.0, 752.0, AUDIO_CARD_HEIGHT);
        for direction in [Direction::Ltr, Direction::Rtl] {
            for card_w in widths {
                let controls = sample_controls(card_w, direction);
                let failed = controls.failed_description_layout(140.0);
                // Verify flow-space layout invariants before any zoom transform.
                assert!(
                    failed.reload_rect.x >= controls.card_rect.x
                        && failed.reload_rect.right() <= controls.card_rect.right()
                        && failed.reload_rect.y >= controls.card_rect.y
                        && failed.reload_rect.bottom() <= controls.card_rect.bottom(),
                    "dir={direction:?} w={card_w}: reload outside card: {:?}",
                    failed.reload_rect
                );
                for (name, other) in [
                    ("rate_slot", controls.rate_slot),
                    ("play_btn", controls.play_btn),
                    ("waveform", controls.waveform_rect),
                    ("error", failed.error_rect),
                ] {
                    assert!(
                        !rects_overlap(&failed.reload_rect, &other),
                        "dir={direction:?} w={card_w}: reload {:?} overlaps {name} {:?}",
                        failed.reload_rect,
                        other
                    );
                }

                for zoom in zooms {
                    let space = AudioHitSpace::ActiveNote {
                        transform: OverlayScreenTransform {
                            origin: (61.2, 61.2),
                            pivot: (61.2, 61.2),
                            scale: zoom,
                            rotate_deg: 0.0,
                        },
                        vp_origin: (0.0, 0.0),
                        vp_size: (1280.0, 800.0),
                    };
                    let hits = space.resolve_hit_rects(
                        block_rect,
                        &controls,
                        1.0,
                        true,
                        Some(failed.reload_rect),
                        true,
                    );
                    let list = [
                        ("play", hits.play, controls.play_btn),
                        ("rate", hits.rate, controls.rate_btn(1.0)),
                        ("waveform", hits.waveform.unwrap(), controls.waveform_rect),
                        ("reload", hits.reload.unwrap(), failed.reload_rect),
                    ];
                    let card_local = space.to_local(controls.card_rect);
                    for (name, hit, vis_flow) in &list {
                        let vis = space.to_local(*vis_flow);
                        assert!(
                            hit.y >= card_local.y.min(vis.y) - 0.5
                                && hit.bottom() <= card_local.bottom().max(vis.bottom()) + 0.5,
                            "dir={direction:?} w={card_w} zoom={zoom} {name}: hit {hit:?} escaped card vertical bounds {card_local:?}"
                        );
                        assert!(
                            hit.x <= vis.x + 0.5
                                && hit.right() >= vis.right() - 0.5
                                && hit.y <= vis.y + 0.5
                                && hit.bottom() >= vis.bottom() - 0.5,
                            "dir={direction:?} w={card_w} zoom={zoom} {name}: hit {hit:?} clipped visible body {vis:?}"
                        );
                    }
                    for i in 0..list.len() {
                        for j in (i + 1)..list.len() {
                            assert!(
                                !rects_overlap(&list[i].1, &list[j].1),
                                "dir={direction:?} w={card_w} zoom={zoom}: {} {:?} overlaps {} {:?}",
                                list[i].0,
                                list[i].1,
                                list[j].0,
                                list[j].1
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn hit_test_waveform_rejects_off_viewport_audio_cards() {
        let controls = sample_controls(390.0, Direction::Ltr);
        let block_rect = FlowRect::new(0.0, 0.0, 390.0, AUDIO_CARD_HEIGHT);
        let space = AudioHitSpace::ActiveNote {
            transform: OverlayScreenTransform {
                origin: (100.0, -200.0),
                pivot: (100.0, -200.0),
                scale: 1.0,
                rotate_deg: 0.0,
            },
            vp_origin: (0.0, 0.0),
            vp_size: (800.0, 600.0),
        };
        let wf = space.to_local(controls.waveform_rect);
        assert!(wf.bottom() <= 0.0, "precondition: waveform off top edge");
        assert!(
            space
                .hit_test_waveform(
                    block_rect,
                    &controls,
                    1.0,
                    true,
                    wf.x + wf.w * 0.5,
                    wf.y + wf.h * 0.5,
                )
                .is_none(),
            "off-viewport waveform must not claim touch hits"
        );
    }
}
