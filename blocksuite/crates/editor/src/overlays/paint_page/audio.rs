//! Interactive hit targets for embedded `audio/*` attachment blocks in Page mode and
//! Edgeless Active Notes: Play/Pause, playback rate dropdown trigger, waveform scrub track,
//! and conditional Reload button on probe/blob failure.

use ui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, SharedString, Window, prelude::*,
    px,
};

use crate::block_flow::{
    AttachmentAudioControls, FlowBlock, FlowRect, PAGE_SURFACE_ID, PageViewport,
};

use super::*;

impl Overlays {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_audio_controls<V: OverlayHost>(
        &self,
        block: &FlowBlock,
        rect: FlowRect,
        audio: &AttachmentAudioControls,
        scene: &OverlayScene<'_>,
        viewport: PageViewport,
        window: &Window,
        cx: &mut Context<V>,
        elements: &mut Vec<AnyElement>,
    ) {
        let is_touch = scene.is_touch || scene.form_factor.is_touch_form_factor();
        let expand_touch = |r: FlowRect| -> FlowRect {
            if !is_touch {
                return r;
            }
            let pad_x = ((44.0 - r.w).max(0.0) * 0.5).round();
            let pad_y = ((44.0 - r.h).max(0.0) * 0.5).round();
            FlowRect::new(
                r.x - pad_x,
                r.y - pad_y,
                r.w + 2.0 * pad_x,
                r.h + 2.0 * pad_y,
            )
        };
        let ui_state = scene
            .audio_ui
            .as_ref()
            .and_then(|map| map.get(&block.block_id));
        let audio_ready = ui_state.is_some_and(|u| u.is_ready);
        let reload_error = ui_state.and_then(|u| u.reload_error.as_deref());
        let rate = ui_state.map_or(1.0, |u| u.rate);

        // 1. Play / Pause circular button.
        let play_world = expand_touch(audio.play_btn).translated(rect.x, rect.y);
        if viewport.intersects(&play_world) {
            let ev = OverlayEvent::Audio {
                block_id: block.block_id.clone(),
                action: AudioOverlayAction::TogglePlay,
            };
            let mut el = place(viewport.to_local(&play_world))
                .id(SharedString::from(format!("audio-play-{}", block.block_id)))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
            if viewport.fully_visible(&play_world) {
                el = el.snapshot(
                    ui::snap_id!("{}.audio_play", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                );
            }
            elements.push(el.into_any_element());
        }

        // 2. Playback rate dropdown trigger (`{rate}x`).
        let rate_world = expand_touch(audio.rate_btn(rate)).translated(rect.x, rect.y);
        if viewport.intersects(&rate_world) {
            let ev = OverlayEvent::ToggleBlockSubmenu(BlockToolbarSubmenu::AudioRate(
                block.block_id.clone(),
            ));
            let hover = audio.rate_hover;
            let mut el = place(viewport.to_local(&rate_world))
                .id(SharedString::from(format!("audio-rate-{}", block.block_id)))
                .cursor_pointer()
                .rounded(px(8.0))
                .hover(move |s| s.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
            if viewport.fully_visible(&rate_world) {
                el = el.snapshot(
                    ui::snap_id!("{}.audio_rate", block.snapshot_id()),
                    Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                );
            }
            elements.push(el.into_any_element());
        }

        // 3. Waveform scrub track. Mount only when Ready so non-ready cards skip scrub.
        if audio_ready {
            let wf_world = expand_touch(audio.waveform_rect).translated(rect.x, rect.y);
            if viewport.intersects(&wf_world) {
                let bid = block.block_id.clone();
                let controls = *audio;
                let block_x = rect.x;
                let column_x = viewport.column_x;
                let pane_x = f32::from(scene.pane_origin.x);
                let pane_y = f32::from(scene.pane_origin.y);
                let screen_transform = scene.screen_transform;
                let mut el = place(viewport.to_local(&wf_world))
                    .id(SharedString::from(format!(
                        "audio-waveform-{}",
                        block.block_id
                    )))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, ev: &MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            let win_x = f32::from(ev.position.x);
                            let win_y = f32::from(ev.position.y);
                            let world_x = match screen_transform {
                                Some(t) => t.screen_to_local(win_x - pane_x, win_y - pane_y).0,
                                None => win_x - pane_x - column_x,
                            };
                            let local_x = world_x - block_x;
                            let progress = controls.progress_from_local_x(local_x);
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
                if viewport.fully_visible(&wf_world) {
                    el = el.snapshot(
                        ui::snap_id!("{}.audio_waveform", block.snapshot_id()),
                        Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                    );
                }
                elements.push(el.into_any_element());
            }
        }

        // 4. Reload button (mounted only when failed and a real retry channel exists).
        if let Some(error) = reload_error {
            let reload_world =
                expand_touch(audio.reload_btn(error, window)).translated(rect.x, rect.y);
            if viewport.intersects(&reload_world) {
                let ev = OverlayEvent::Audio {
                    block_id: block.block_id.clone(),
                    action: AudioOverlayAction::Reload,
                };
                let mut el = place(viewport.to_local(&reload_world))
                    .id(SharedString::from(format!(
                        "audio-reload-{}",
                        block.block_id
                    )))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
                if viewport.fully_visible(&reload_world) {
                    el = el.snapshot(
                        ui::snap_id!("{}.audio_reload", block.snapshot_id()),
                        Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
                    );
                }
                elements.push(el.into_any_element());
            }
        }
    }
}
