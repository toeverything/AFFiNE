//! Playback rate dropdown menu (`0.5x` .. `3x`) for embedded `audio/*` attachment blocks,
//! matching AFFiNE `0.27.5` `AudioPlayer` (`audio-player.tsx:50,114-133`).

use ui::{AnyElement, ClickEvent, Context, MouseButton, SharedString, prelude::*, px};
use ui_kit::menu::{
    MENU_GAP, MENU_ICON_SIZE, MENU_MIN_WIDTH, MENU_PADDING, MENU_ROW_HEIGHT, MenuRowKind,
    menu_panel, menu_row,
};

use crate::{
    block_flow::{AUDIO_PLAYBACK_RATES, format_playback_rate},
    theme::Palette,
};

use super::{
    AudioOverlayAction, BlockToolbarSubmenu, OverlayEvent, OverlayHost, OverlayScene, Overlays,
    POPOVER_EDGE_MARGIN, Placement, chrome_panel_bg, dismiss_submenu_outside, emit, icon,
    place_popover,
};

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
        let current_rate = scene
            .audio_ui
            .as_ref()
            .and_then(|map| map.get(&block_id))
            .map_or(1.0, |ui| ui.rate);
        let rate_world = controls.rate_btn(current_rate).translated(block.x, block.y);
        let anchor = scene.world_to_screen(&rate_world);

        let count = AUDIO_PLAYBACK_RATES.len() as f32;
        let menu_h = 2.0 * MENU_PADDING + count * MENU_ROW_HEIGHT + (count - 1.0) * MENU_GAP;
        let viewport = scene.popover_viewport();
        let placed = place_popover(
            anchor,
            (MENU_MIN_WIDTH, menu_h),
            viewport,
            Placement::BelowStart,
            scene.direction,
            4.0,
            POPOVER_EDGE_MARGIN,
        );

        let mut rows: Vec<AnyElement> = Vec::with_capacity(AUDIO_PLAYBACK_RATES.len());
        for (idx, &rate) in AUDIO_PLAYBACK_RATES.iter().enumerate() {
            let selected = (rate - current_rate).abs() < 1e-3;
            let label = format_playback_rate(rate);
            let bid = block_id.clone();
            let ev = OverlayEvent::Audio {
                block_id: bid,
                action: AudioOverlayAction::SetRate(rate),
            };
            let mut row = menu_row(
                SharedString::from(format!("audio-rate-item-{block_id}-{idx}")),
                label.clone(),
                None,
                MenuRowKind::Normal,
                palette,
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(emit(cx, move |_: &ClickEvent| ev.clone()));
            if selected {
                row = row.child(icon("DoneIcon", MENU_ICON_SIZE, palette.brand));
            }
            row = row
                .snapshot(
                    ui::snap_id!("overlay.audio_rate_menu.item.{idx}"),
                    Some(ui::snap_id!("overlay.audio_rate_menu")),
                )
                .snapshot_text(label);
            rows.push(row.into_any_element());
        }

        let body = menu_panel(
            "audio-rate-menu",
            chrome_panel_bg(palette),
            palette.text_primary,
            palette.theme.shadows("--affine-menu-shadow"),
        )
        .absolute()
        .left(px(placed.rect.x))
        .top(px(placed.rect.y))
        .w(px(placed.rect.w))
        .h(px(placed.rect.h))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(ui::snap_id!("overlay.audio_rate_menu"), None)
        .children(rows);
        let dismiss_anchor = if scene.is_touch || scene.form_factor.is_touch_form_factor() {
            let pad_x = ((44.0 - anchor.w).max(0.0) * 0.5).round();
            let pad_y = ((44.0 - anchor.h).max(0.0) * 0.5).round();
            crate::block_flow::FlowRect::new(
                anchor.x - pad_x,
                anchor.y - pad_y,
                anchor.w + 2.0 * pad_x,
                anchor.h + 2.0 * pad_y,
            )
        } else {
            anchor
        };
        vec![dismiss_submenu_outside(body, dismiss_anchor, cx).into_any_element()]
    }
}
