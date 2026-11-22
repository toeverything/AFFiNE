//! Painting and layout body builder for embedded `audio/*` attachment blocks.

use super::*;

/// Paint the dynamic regions of an embedded audio player card.
pub(crate) fn paint_audio_body(
    prim: &AudioBodyPrim,
    origin: Point<Pixels>,
    audio: Option<&AudioPlaybackPaint>,
    window: &mut Window,
    cx: &mut App,
) {
    let default_paint = AudioPlaybackPaint::default();
    let paint = audio.unwrap_or(&default_paint);
    let c = &prim.controls;
    let is_ready = matches!(&paint.probe, AudioProbeViewState::Ready(w) if !w.is_empty())
        && paint.duration_secs.is_finite()
        && paint.duration_secs > 0.0;
    let is_loading = matches!(&paint.probe, AudioProbeViewState::Loading) || !is_ready;

    // 1. Description row: size text normally, or error message + Reload button on failure.
    let desc_style = InlineStyle::new(
        &prim.font_family,
        TYPOGRAPHY.font_xs_px,
        400.0,
        prim.text_secondary,
    );
    match &paint.probe {
        AudioProbeViewState::Failed(err_msg) => {
            let err_style = InlineStyle::new(
                &prim.font_family,
                TYPOGRAPHY.font_xs_px,
                400.0,
                prim.status_error,
            );
            let err_w = (c.description_rect.w - c.reload_btn.w - 8.0).max(20.0);
            let err_x = match c.direction {
                Direction::Ltr => c.description_rect.x,
                Direction::Rtl => c.description_rect.right() - err_w,
            };
            let err_layout = layout_inline(
                err_msg,
                &err_style,
                err_w,
                c.description_rect.h,
                InlineBaseline::Of(&err_style),
                if c.direction == Direction::Rtl {
                    InlineAlign::Right
                } else {
                    InlineAlign::Left
                },
                window,
            );
            err_layout.paint(
                point(origin.x + px(err_x), origin.y + px(c.description_rect.y)),
                window,
                cx,
            );
            if paint.can_reload {
                let icon_x = match c.direction {
                    Direction::Ltr => c.reload_btn.x + 2.0,
                    Direction::Rtl => c.reload_btn.right() - 18.0,
                };
                IconPaint::named("ResetIcon").paint(
                    Bounds::new(
                        point(
                            origin.x + px(icon_x),
                            origin.y + px(c.reload_btn.y + (c.reload_btn.h - 16.0) * 0.5),
                        ),
                        size(px(16.0), px(16.0)),
                    ),
                    prim.button_primary,
                    window,
                    cx,
                );
                let reload_style = InlineStyle::new(
                    &prim.font_family,
                    TYPOGRAPHY.font_xs_px,
                    500.0,
                    prim.button_primary,
                );
                let label_w = (c.reload_btn.w - 22.0).max(12.0);
                let label_x = match c.direction {
                    Direction::Ltr => c.reload_btn.x + 22.0,
                    Direction::Rtl => c.reload_btn.x,
                };
                let reload_layout = layout_inline(
                    &prim.reload_label,
                    &reload_style,
                    label_w,
                    c.reload_btn.h,
                    InlineBaseline::Of(&reload_style),
                    InlineAlign::Left,
                    window,
                );
                reload_layout.paint(
                    point(origin.x + px(label_x), origin.y + px(c.reload_btn.y)),
                    window,
                    cx,
                );
            }
        }
        AudioProbeViewState::Loading | AudioProbeViewState::Ready(_) => {
            let size_layout = layout_inline(
                &prim.size_text,
                &desc_style,
                c.description_rect.w,
                c.description_rect.h,
                InlineBaseline::Of(&desc_style),
                if c.direction == Direction::Rtl {
                    InlineAlign::Right
                } else {
                    InlineAlign::Left
                },
                window,
            );
            size_layout.paint(
                point(
                    origin.x + px(c.description_rect.x),
                    origin.y + px(c.description_rect.y),
                ),
                window,
                cx,
            );
        }
    }

    // 2. Playback rate button (`{rate}x`).
    let rate_text = format_playback_rate(paint.rate);
    let rate_style = InlineStyle::new(
        &prim.font_family,
        TYPOGRAPHY.font_xs_px,
        500.0,
        prim.text_secondary,
    );
    let rate_layout = layout_inline(
        &rate_text,
        &rate_style,
        c.rate_btn.w,
        c.rate_btn.h,
        InlineBaseline::Of(&rate_style),
        InlineAlign::Center,
        window,
    );
    rate_layout.paint(
        point(origin.x + px(c.rate_btn.x), origin.y + px(c.rate_btn.y)),
        window,
        cx,
    );

    // 3. Circular 40x40 Play / Pause button.
    paint_quad(
        window,
        c.play_btn.bounds(origin),
        c.play_btn.w * 0.5,
        Some(prim.background_secondary),
        None,
        false,
    );
    let play_icon_color = if is_loading {
        prim.icon.opacity(0.4)
    } else {
        prim.icon
    };
    if paint.state == AudioPlayState::Playing {
        let bar_w = 3.5;
        let bar_h = 14.0;
        let gap = 4.0;
        let start_x = c.play_btn.x + (c.play_btn.w - (bar_w * 2.0 + gap)) * 0.5;
        let start_y = c.play_btn.y + (c.play_btn.h - bar_h) * 0.5;
        for dx in [0.0, bar_w + gap] {
            paint_quad(
                window,
                FlowRect::new(start_x + dx, start_y, bar_w, bar_h).bounds(origin),
                1.5,
                Some(play_icon_color),
                None,
                false,
            );
        }
    } else {
        IconPaint::named("PlayFillIcon").paint(
            Bounds::new(
                point(
                    origin.x + px(c.play_btn.x + (c.play_btn.w - 18.0) * 0.5 + 1.0),
                    origin.y + px(c.play_btn.y + (c.play_btn.h - 18.0) * 0.5),
                ),
                size(px(18.0), px(18.0)),
            ),
            play_icon_color,
            window,
            cx,
        );
    }

    // 4. Time labels (`m:ss` on left and right).
    let display_pos = display_audio_position(paint.position_secs, paint.duration_secs);
    let left_time = format_audio_time(display_pos);
    let right_time = format_audio_time(paint.duration_secs);
    let time_style = InlineStyle::new(
        &prim.font_family,
        TYPOGRAPHY.font_xs_px,
        400.0,
        prim.text_secondary,
    );
    let left_layout = layout_inline(
        &left_time,
        &time_style,
        c.left_time_rect.w,
        c.left_time_rect.h,
        InlineBaseline::Of(&time_style),
        InlineAlign::Left,
        window,
    );
    left_layout.paint(
        point(
            origin.x + px(c.left_time_rect.x),
            origin.y + px(c.left_time_rect.y),
        ),
        window,
        cx,
    );
    let right_layout = layout_inline(
        &right_time,
        &time_style,
        c.right_time_rect.w,
        c.right_time_rect.h,
        InlineBaseline::Of(&time_style),
        InlineAlign::Right,
        window,
    );
    right_layout.paint(
        point(
            origin.x + px(c.right_time_rect.x),
            origin.y + px(c.right_time_rect.y),
        ),
        window,
        cx,
    );

    // 5. Waveform track (skeleton while loading/failed, resampled bars + playhead when ready).
    let wf = c.waveform_rect;
    let avail_w = (wf.w - AUDIO_WAVEFORM_PAD_X * 2.0).max(0.0);
    if let AudioProbeViewState::Ready(peaks) = &paint.probe
        && !peaks.is_empty()
        && paint.duration_secs.is_finite()
        && paint.duration_secs > 0.0
        && avail_w >= 2.0
    {
        let bar_w = 1.0f32;
        let gap = 1.0f32;
        let total_bars = (avail_w / (bar_w + gap)).floor() as usize;
        let bars = resample_waveform(peaks, total_bars);
        let progress = (display_pos / paint.duration_secs).clamp(0.0, 1.0) as f32;
        let progress_idx = (progress * bars.len() as f32).floor() as usize;
        for (i, amp) in bars.iter().enumerate() {
            let x = wf.x + AUDIO_WAVEFORM_PAD_X + (i as f32) * (bar_w + gap);
            let h = (*amp * wf.h).max(1.0);
            let y = wf.y + (wf.h - h) * 0.5;
            let color = if progress > 0.0 && i <= progress_idx {
                prim.timeline_indicator
            } else {
                prim.text_placeholder
            };
            paint_quad(
                window,
                FlowRect::new(x, y, bar_w, h).bounds(origin),
                bar_w * 0.5,
                Some(color),
                None,
                false,
            );
        }
        if progress > 0.0 {
            let line_x = wf.x + AUDIO_WAVEFORM_PAD_X + progress * avail_w;
            paint_quad(
                window,
                FlowRect::new(line_x - 0.5, wf.y, 1.0, wf.h).bounds(origin),
                0.0,
                Some(prim.timeline_indicator),
                None,
                false,
            );
            let dot_r = 1.5f32;
            let dot_d = dot_r * 2.0;
            for dot_y in [wf.y, wf.bottom() - dot_d] {
                paint_quad(
                    window,
                    FlowRect::new(line_x - dot_r, dot_y, dot_d, dot_d).bounds(origin),
                    dot_r,
                    Some(prim.timeline_indicator),
                    None,
                    false,
                );
            }
        }
    } else {
        let skel_h = 12.0f32;
        let skel_y = wf.y + (wf.h - skel_h) * 0.5;
        paint_quad(
            window,
            FlowRect::new(wf.x, skel_y, wf.w, skel_h).bounds(origin),
            4.0,
            Some(prim.background_secondary),
            None,
            false,
        );
    }
}

impl FlowPass<'_> {
    pub(in crate::block_flow) fn audio_attachment_body(
        &mut self,
        title: &str,
        size_bytes: i64,
        width: f32,
    ) -> BlockBody {
        let pad = 12.0;
        let play_size = 40.0;
        let rate_w = 44.0;
        let rate_h = 28.0;
        let right_gap = 8.0;
        let card_w = width.max(180.0);
        let play_x = mirror_x_in_width(card_w - pad - play_size, play_size, card_w, self.direction);
        let rate_x = mirror_x_in_width(
            card_w - pad - play_size - right_gap - rate_w,
            rate_w,
            card_w,
            self.direction,
        );
        let upper_left_w = (card_w - 2.0 * pad - play_size - right_gap - rate_w - 12.0).max(40.0);
        let upper_left_x = mirror_x_in_width(pad, upper_left_w, card_w, self.direction);
        let voice_icon_x = mirror_x_in_width(pad, 20.0, card_w, self.direction);
        let title_w = (upper_left_w - 28.0).max(20.0);
        let title_x = mirror_x_in_width(pad + 28.0, title_w, card_w, self.direction);
        let description_rect = FlowRect::new(upper_left_x, 40.0, upper_left_w, 16.0);
        let reload_w = 68.0_f32.min(upper_left_w);
        let reload_x = match self.direction {
            Direction::Ltr => description_rect.right() - reload_w,
            Direction::Rtl => description_rect.x,
        };
        let time_w = 48.0;
        let progress_gap = 8.0;
        let waveform_x = pad + time_w + progress_gap;
        let waveform_w = (card_w - 2.0 * pad - 2.0 * time_w - 2.0 * progress_gap).max(20.0);
        let controls = AttachmentAudioControls {
            card_rect: FlowRect::new(0.0, 0.0, card_w, AUDIO_CARD_HEIGHT),
            play_btn: FlowRect::new(play_x, 14.0, play_size, play_size),
            rate_btn: FlowRect::new(rate_x, 20.0, rate_w, rate_h),
            waveform_rect: FlowRect::new(waveform_x, 68.0, waveform_w, 32.0),
            reload_btn: FlowRect::new(reload_x, 39.0, reload_w, 18.0),
            description_rect,
            left_time_rect: FlowRect::new(pad, 68.0, time_w, 32.0),
            right_time_rect: FlowRect::new((card_w - pad - time_w).max(pad), 68.0, time_w, 32.0),
            direction: self.direction,
        };
        let title_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            600.0,
            self.palette.text_primary,
        );
        let title_str = truncate_to_width(self.window, title, &title_style, title_w)
            .text
            .to_string();
        let title_align = match self.direction {
            Direction::Ltr => InlineAlign::Left,
            Direction::Rtl => InlineAlign::Right,
        };
        let border = self
            .input
            .theme
            .css_var("--affine-v2-layer-insideBorder-border")
            .unwrap_or(self.palette.card_border);
        let status_error = self
            .input
            .theme
            .css_var("--affine-error-color")
            .unwrap_or(ui::rgb(0xEB4335).into());
        let timeline_indicator = self
            .input
            .theme
            .css_var("--affine-v2-block-recordBlock-timelineIndeicator")
            .unwrap_or(status_error);
        let text_placeholder = self
            .input
            .theme
            .css_var("--affine-v2-text-placeholder")
            .unwrap_or(self.palette.placeholder);
        let button_primary = self
            .input
            .theme
            .css_var("--affine-v2-button-primary")
            .unwrap_or(self.palette.brand);
        let prims = vec![
            Prim::Quad {
                rect: controls.card_rect,
                fill: Some(self.palette.background),
                border: Some(border),
                radius: 6.0,
                dashed: false,
            },
            Prim::Icon {
                rect: FlowRect::new(voice_icon_x, 14.0, 20.0, 20.0),
                icon: IconPaint::named("VoiceIcon"),
                color: self.palette.icon,
            },
            Prim::Text {
                x: title_x,
                y: 12.0,
                layout: self.plain_inline(&title_str, title_style, title_w, 24.0, title_align),
                clip: None,
            },
            Prim::AudioBody(Box::new(AudioBodyPrim {
                controls,
                size_text: format_attachment_byte_size(size_bytes),
                reload_label: Key::EditorCommonReload.t(self.input.locale).to_string(),
                font_family: FONT_SANS.to_string(),
                text_secondary: self.palette.text_secondary,
                icon: self.palette.icon,
                background_secondary: self.palette.background_secondary,
                text_placeholder,
                timeline_indicator,
                status_error,
                button_primary,
            })),
        ];
        BlockBody {
            kind: FlowKind::Attachment,
            width: card_w,
            height: AUDIO_CARD_HEIGHT,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: title.to_string(),
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: Some(Box::new(AttachmentControls::Audio(controls))),
            table_cells: Default::default(),
            caption_slot: None,
        }
    }
}
