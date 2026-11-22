//! Playback rate dropdown menu (`0.5x` .. `3x`) for embedded `audio/*` attachment blocks,
//! matching AFFiNE `0.27.5` `AudioPlayer` (`audio-player.tsx:50,114-133`).

use ui::{AnyElement, ClickEvent, Context, MouseButton, SharedString, div, prelude::*, px};

use crate::{
    block_flow::{AUDIO_PLAYBACK_RATES, format_playback_rate},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    AudioOverlayAction, BlockToolbarSubmenu, OverlayEvent, OverlayHost, OverlayScene, Overlays,
    POPOVER_EDGE_MARGIN, Placement, TOOLBAR_MENU_ROW_H, dismiss_submenu_outside, emit, icon, place,
    place_popover,
};

const RATE_MENU_W: f32 = 104.0;

impl Overlays {
    pub(super) fn render_audio_rate_menu<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        let Some(BlockToolbarSubmenu::AudioRate(block_id)) = self.block_submenu.as_ref() else {
            return Vec::new();
        };
        let block_id = block_id.clone();
        let Some(block) = scene.layout.block(&block_id) else {
            return Vec::new();
        };
        let Some(controls) = block.body.audio_controls() else {
            return Vec::new();
        };
        let rate_world = controls.rate_btn.translated(block.x, block.y);
        let anchor = scene.world_to_screen(&rate_world);
        let current_rate = scene
            .audio_ui
            .as_ref()
            .and_then(|map| map.get(&block_id))
            .map_or(1.0, |ui| ui.rate);

        let est_h = AUDIO_PLAYBACK_RATES.len() as f32 * TOOLBAR_MENU_ROW_H + 16.0;
        let viewport = scene.popover_viewport();
        let placed = place_popover(
            anchor,
            (RATE_MENU_W, est_h),
            viewport,
            Placement::BelowStart,
            4.0,
            POPOVER_EDGE_MARGIN,
        );

        let mut rows: Vec<AnyElement> = Vec::with_capacity(AUDIO_PLAYBACK_RATES.len());
        let hover_bg = palette.hover;
        for (idx, &rate) in AUDIO_PLAYBACK_RATES.iter().enumerate() {
            let selected = (rate - current_rate).abs() < 1e-3;
            let label = format_playback_rate(rate);
            let bid = block_id.clone();
            let ev = OverlayEvent::Audio {
                block_id: bid,
                action: AudioOverlayAction::SetRate(rate),
            };
            let mut row = div()
                .id(SharedString::from(format!(
                    "audio-rate-item-{block_id}-{idx}"
                )))
                .h(px(TOOLBAR_MENU_ROW_H))
                .px(px(10.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(TYPOGRAPHY.font_sm_px))
                .text_color(if selected {
                    palette.brand
                } else {
                    palette.text_primary
                })
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit(cx, move |_: &ClickEvent| ev.clone()))
                .child(label.clone())
                .child(div().flex_1());
            if selected {
                row = row.child(icon("DoneIcon", 16.0, palette.brand));
            }
            row = row
                .snapshot(
                    ui::snap_id!("overlay.audio_rate_menu.item.{idx}"),
                    Some(ui::snap_id!("overlay.audio_rate_menu")),
                )
                .snapshot_text(label);
            rows.push(row.into_any_element());
        }

        let body = place(placed.rect)
            .id("audio-rate-menu")
            .p(px(6.0))
            .rounded(px(8.0))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .snapshot(ui::snap_id!("overlay.audio_rate_menu"), None)
            .children(rows);
        vec![dismiss_submenu_outside(body, anchor, cx).into_any_element()]
    }
}
