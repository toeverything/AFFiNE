//! Painting and layout body builder for embedded `audio/*` attachment blocks.

use super::*;

/// Edge of the box that paints `PlayFillIcon` as large as the play glyph of `audio-player.tsx`,
/// and the shift of that box from the center of the button.
const PLAY_ICON: f32 = 23.3;
const PLAY_ICON_SHIFT: f32 = 1.2;
/// Each of the two bars of the pause glyph, and the space between them.
const PAUSE_BAR: (f32, f32) = (3.08, 15.38);
const PAUSE_BAR_GAP: f32 = 5.12;
const ERROR_MAX_LINES: usize = 2;

/// Clamp a multi-line error string to at most [`ERROR_MAX_LINES`] lines, always ending the
/// second line with an ellipsis (`…`) even when the overflow came from explicit newlines in a
/// wide container. Returns `None` when the error already fits within [`ERROR_MAX_LINES`] lines.
pub(crate) fn clamp_error_lines(
    error: &str,
    style: &InlineStyle,
    max_width: f32,
    align: InlineAlign,
    window: &Window,
) -> Option<(String, ui::ShapedLine)> {
    let baseline = InlineBaseline::Of(style);
    let layout = layout_inline(
        error,
        style,
        max_width,
        ERROR_WRAP_LINE_HEIGHT,
        baseline,
        align,
        window,
    );
    if layout.line_count <= ERROR_MAX_LINES {
        return None;
    }
    let mut utf16 = 0usize;
    let mut line1_byte = None;
    let mut line2_byte = None;
    for (byte_idx, ch) in error.char_indices() {
        let line = layout.caret(utf16).1;
        if line1_byte.is_none() && line >= 1 {
            line1_byte = Some(byte_idx);
        }
        if line >= ERROR_MAX_LINES {
            line2_byte = Some(byte_idx);
            break;
        }
        utf16 += ch.len_utf16();
    }
    let line1_start = line1_byte.unwrap_or(error.len());
    let line0 = error[..line1_start].trim_end().to_string();
    let line1_end = line2_byte.unwrap_or(error.len());
    let line1_raw = error[line1_start..line1_end].trim().replace('\n', " ");
    let line1_with_ellipsis = format!("{}\u{2026}", line1_raw.trim_end_matches('\u{2026}'));
    let line1 = truncate_to_width(window, &line1_with_ellipsis, style, max_width);
    Some((line0, line1))
}

/// Paint a wrapped error message clamped to at most [`ERROR_MAX_LINES`] lines so it never
/// overlaps the waveform track below.
fn paint_clamped_error(
    error: &str,
    style: &InlineStyle,
    rect: FlowRect,
    align: InlineAlign,
    origin: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let baseline = InlineBaseline::Of(style);
    let pos = point(origin.x + px(rect.x), origin.y + px(rect.y));
    let Some((line0, line1)) = clamp_error_lines(error, style, rect.w, align, window) else {
        layout_inline(
            error,
            style,
            rect.w,
            ERROR_WRAP_LINE_HEIGHT,
            baseline,
            align,
            window,
        )
        .paint(pos, window, cx);
        return;
    };
    layout_inline(
        &line0,
        style,
        rect.w,
        ERROR_WRAP_LINE_HEIGHT,
        baseline,
        align,
        window,
    )
    .paint(pos, window, cx);
    let line1_w = f32::from(line1.width());
    let line1_x = match align {
        InlineAlign::Left => 0.0,
        InlineAlign::Center => ((rect.w - line1_w) * 0.5).max(0.0),
        InlineAlign::Right => (rect.w - line1_w).max(0.0),
    };
    let _ = line1.paint(
        point(pos.x + px(line1_x), pos.y + px(ERROR_WRAP_LINE_HEIGHT)),
        px(ERROR_WRAP_LINE_HEIGHT),
        ui::TextAlign::Left,
        None,
        window,
        cx,
    );
}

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
    let start = match c.direction {
        Direction::Ltr => InlineAlign::Left,
        Direction::Rtl => InlineAlign::Right,
    };
    let text = |text: &str,
                style: &InlineStyle,
                rect: FlowRect,
                line_height: f32,
                align: InlineAlign,
                window: &mut Window,
                cx: &mut App| {
        let baseline = InlineBaseline::Of(style);
        layout_inline(text, style, rect.w, line_height, baseline, align, window).paint(
            point(origin.x + px(rect.x), origin.y + px(rect.y)),
            window,
            cx,
        );
    };

    // 1. Description row: size text normally, or error message + Reload button on failure.
    let desc = c.description_rect;
    if let AudioProbeViewState::Failed(error) = &paint.probe {
        let style = description_style(prim.status_error);
        if paint.can_reload {
            let (layout, error_text) = c.failed_description_layout_for_error(error, window);
            let err_rect = layout.error_rect;
            if err_rect.w > 0.0 {
                if layout.allow_wrap {
                    let single = truncate_to_width(window, &error_text, &style, f32::MAX);
                    let fits = f32::from(single.width()) < layout.max_error_width
                        && !error_text.contains('\n');
                    if fits {
                        let w = f32::from(single.width());
                        let x = err_rect.x + mirror_x_in_width(0.0, w, err_rect.w, c.direction);
                        let _ = single.paint(
                            point(origin.x + px(x), origin.y + px(err_rect.y)),
                            px(err_rect.h),
                            ui::TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    } else {
                        paint_clamped_error(
                            &error_text,
                            &style,
                            err_rect,
                            start,
                            origin,
                            window,
                            cx,
                        );
                    }
                } else {
                    let shaped = truncate_to_width(window, &error_text, &style, err_rect.w);
                    let w = f32::from(shaped.width());
                    let x = err_rect.x + mirror_x_in_width(0.0, w, err_rect.w, c.direction);
                    let _ = shaped.paint(
                        point(origin.x + px(x), origin.y + px(err_rect.y)),
                        px(err_rect.h),
                        ui::TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            }
            let reload = layout.reload_rect;
            let color = prim.button_primary;
            let icon_x = mirror_x_in_width(RELOAD_PADDING, RELOAD_ICON, reload.w, c.direction);
            let icon = FlowRect::new(
                reload.x + icon_x,
                reload.y + (reload.h - RELOAD_ICON) * 0.5,
                RELOAD_ICON,
                RELOAD_ICON,
            );
            IconPaint::named("ResetIcon").paint(icon.bounds(origin), color, window, cx);
            let label_w = (reload.w - RELOAD_ICON - 3.0 * RELOAD_PADDING).max(0.0);
            if label_w > 0.0 {
                let label_x = mirror_x_in_width(
                    RELOAD_ICON + 2.0 * RELOAD_PADDING,
                    label_w,
                    reload.w,
                    c.direction,
                );
                let rect = FlowRect::new(reload.x + label_x, reload.y, label_w, reload.h);
                let style = reload_style(color);
                text(
                    &prim.reload_label,
                    &style,
                    rect,
                    reload.h,
                    start,
                    window,
                    cx,
                );
            }
        } else {
            let single = truncate_to_width(window, error, &style, f32::MAX);
            let measured_w = f32::from(single.width());
            let fits = measured_w < desc.w && !error.contains('\n');
            if fits {
                let x = desc.x + mirror_x_in_width(0.0, measured_w, desc.w, c.direction);
                let _ = single.paint(
                    point(origin.x + px(x), origin.y + px(desc.y)),
                    px(desc.h),
                    ui::TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            } else {
                paint_clamped_error(error, &style, desc, start, origin, window, cx);
            }
        }
    } else {
        let style = description_style(prim.text_secondary);
        text(&prim.size_text, &style, desc, desc.h, start, window, cx);
    }

    // 2. Playback rate button (`{rate}x`).
    let rate = c.rate_btn(paint.rate);
    text(
        &format_playback_rate(paint.rate),
        &description_style(prim.text_secondary),
        rate,
        rate.h,
        InlineAlign::Center,
        window,
        cx,
    );

    // 3. Circular 40x40 Play / Pause button.
    let play = c.play_btn;
    paint_quad(
        window,
        play.bounds(origin),
        play.w * 0.5,
        Some(prim.background_secondary),
        None,
        false,
    );
    if paint.state == AudioPlayState::Playing {
        let (bar_w, bar_h) = PAUSE_BAR;
        let x = play.x + (play.w - 2.0 * bar_w - PAUSE_BAR_GAP) * 0.5;
        let y = play.y + (play.h - bar_h) * 0.5;
        for dx in [0.0, bar_w + PAUSE_BAR_GAP] {
            paint_quad(
                window,
                FlowRect::new(x + dx, y, bar_w, bar_h).bounds(origin),
                bar_w * 0.5,
                Some(prim.icon),
                None,
                false,
            );
        }
    } else {
        let inset = (play.w - PLAY_ICON) * 0.5;
        IconPaint::named("PlayFillIcon").paint(
            FlowRect::new(
                play.x + inset + PLAY_ICON_SHIFT,
                play.y + inset,
                PLAY_ICON,
                PLAY_ICON,
            )
            .bounds(origin),
            prim.icon,
            window,
            cx,
        );
    }

    // 4. Time labels (`m:ss` on left and right).
    let display_pos = display_audio_position(paint.position_secs, paint.duration_secs);
    let time_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 400.0, prim.text_secondary);
    for (secs, rect, align) in [
        (display_pos, c.left_time_rect, InlineAlign::Left),
        (paint.duration_secs, c.right_time_rect, InlineAlign::Right),
    ] {
        let time = format_audio_time(secs);
        text(&time, &time_style, rect, rect.h, align, window, cx);
    }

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
        let skel_y = wf.y + (wf.h - SKELETON_HEIGHT) * 0.5;
        paint_quad(
            window,
            FlowRect::new(wf.x, skel_y, wf.w, SKELETON_HEIGHT).bounds(origin),
            4.0,
            Some(prim.skeleton),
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
        // The border takes 1 px of the card, as in CSS, and 12 px padding follows it.
        let pad = AUDIO_CARD_PAD;
        let play_size = 40.0;
        let gap = 8.0;
        let card_w = width.max(180.0);
        let inner_w = card_w - 2.0 * pad;
        let mirror = |x: f32, w: f32| mirror_x_in_width(x, w, card_w, self.direction);
        let label_width = |label: &str, style: &InlineStyle| {
            f32::from(truncate_to_width(self.window, label, style, f32::MAX).width())
        };
        let rate_widths = AUDIO_PLAYBACK_RATES.map(|rate| {
            label_width(
                &format_playback_rate(rate),
                &description_style(Hsla::default()),
            ) + 24.0
        });
        // The name keeps clear of the widest rate, so a new rate needs no layout.
        let rate_w = rate_widths.into_iter().fold(0.0, f32::max);
        let left_w = (inner_w - play_size - gap - rate_w - 12.0).max(40.0);
        let name_x = 24.0;
        let title_w = (left_w - name_x - gap).max(20.0);
        let title_x = mirror(pad + name_x, title_w);
        let reload_label = Key::EditorCommonReload.t(self.input.locale).to_string();
        let time_w = 48.0;
        let waveform_w = (inner_w - 2.0 * (time_w + gap)).clamp(20.0, AUDIO_WAVEFORM_MAX_WIDTH);
        let progress_w = waveform_w + 2.0 * (time_w + gap);
        let progress_x = mirror(pad, progress_w);
        let progress = |x: f32, w: f32| FlowRect::new(progress_x + x, 77.0, w, 32.0);
        let token = |name: &str, fallback: Hsla| self.input.theme.css_var(name).unwrap_or(fallback);
        let controls = AttachmentAudioControls {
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
            rate_widths,
            waveform_rect: progress(time_w + gap, waveform_w),
            reload_width: label_width(&reload_label, &reload_style(Hsla::default()))
                + RELOAD_ICON
                + 3.0 * RELOAD_PADDING,
            description_rect: FlowRect::new(mirror(pad, left_w), 41.0, left_w, 24.0),
            left_time_rect: progress(0.0, time_w),
            right_time_rect: progress(progress_w - time_w, time_w),
            direction: self.direction,
        };
        let text_primary = token("--affine-v2-text-primary", self.palette.text_primary);
        // The red of the timeline is the light error text of `audio-block.css.ts`. Its dark error
        // text is almost white, so the red stays in both themes.
        let red = token(
            "--affine-v2-block-recordBlock-timelineIndeicator",
            ui::rgb(0xED3F3F).into(),
        );
        let title_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_sm_px, 600.0, text_primary);
        let title_str = truncate_to_width(self.window, title, &title_style, title_w)
            .text
            .to_string();
        let title_align = match self.direction {
            Direction::Ltr => InlineAlign::Left,
            Direction::Rtl => InlineAlign::Right,
        };
        let prims = vec![
            Prim::Quad {
                rect: controls.card_rect,
                fill: Some(self.palette.background),
                border: Some(token(
                    "--affine-v2-layer-insideBorder-border",
                    self.palette.card_border,
                )),
                radius: 6.0,
                dashed: false,
            },
            Prim::Icon {
                rect: FlowRect::new(mirror(pad, 16.0), 17.0, 16.0, 16.0),
                icon: IconPaint::named("VoiceIcon"),
                color: text_primary,
            },
            Prim::Text {
                x: title_x,
                y: pad,
                layout: self.plain_inline(&title_str, title_style, title_w, 24.0, title_align),
                clip: None,
            },
            Prim::AudioBody(Box::new(AudioBodyPrim {
                controls,
                size_text: format_audio_size(size_bytes),
                reload_label,
                text_secondary: token("--affine-v2-text-secondary", self.palette.text_secondary),
                icon: token("--affine-v2-icon-primary", self.palette.icon),
                background_secondary: token(
                    "--affine-v2-layer-background-secondary",
                    self.palette.background_secondary,
                ),
                skeleton: self.palette.placeholder.opacity(0.3),
                text_placeholder: token("--affine-v2-text-placeholder", self.palette.placeholder),
                timeline_indicator: red,
                status_error: red,
                button_primary: token("--affine-v2-button-primary", self.palette.brand),
            })),
        ];
        BlockBody {
            kind: FlowKind::Attachment,
            deleted_embed_card: false,
            width: card_w,
            height: AUDIO_CARD_HEIGHT,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: ui::SharedString::from(title),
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

#[cfg(test)]
mod tests {
    use ui::{
        AppContext as _, Application, Bounds, HeadlessPlatform, IntoElement, Render, WindowBounds,
        WindowOptions, div, size,
    };

    use super::*;

    struct EmptyView;
    impl Render for EmptyView {
        fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[test]
    fn clamp_error_lines_caps_at_two_lines_and_keeps_ellipsis_for_explicit_newlines() {
        let platform = HeadlessPlatform::new(480, 200, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::theme::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(480.0), px(200.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| EmptyView),
                )
            })
            .unwrap();
        let style = description_style(ui::hsla(0.0, 0.8, 0.5, 1.0));
        let long_error = "Unsupported or corrupted audio stream in this attachment block that exceeds two wrapped lines";

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                assert!(
                    clamp_error_lines("a\nb", &style, 400.0, InlineAlign::Left, window).is_none(),
                    "two-line error must not be clamped"
                );
                let (l0, l1) =
                    clamp_error_lines("a\nb\nc", &style, 400.0, InlineAlign::Left, window)
                        .expect("3-line explicit newline error must be clamped");
                assert_eq!(l0, "a");
                assert_eq!(
                    l1.text.as_ref(),
                    "b\u{2026}",
                    "wide 3-line explicit newline error must end line 2 with ellipsis"
                );

                for max_w in [160.0_f32, 240.0] {
                    let (w0, w1) =
                        clamp_error_lines(long_error, &style, max_w, InlineAlign::Left, window)
                            .expect("long wrapped error must be clamped");
                    assert!(!w0.is_empty());
                    assert!(
                        w1.text.ends_with('\u{2026}'),
                        "max_w={max_w}: clamped line 2 must end with ellipsis: {:?}",
                        w1.text
                    );
                    assert!(
                        !w1.text.ends_with("\u{2026}\u{2026}"),
                        "max_w={max_w}: clamped line 2 must not double ellipsis: {:?}",
                        w1.text
                    );
                    assert!(
                        f32::from(w1.width()) <= max_w + 0.5,
                        "max_w={max_w}: clamped line 2 exceeded max width: {}",
                        f32::from(w1.width())
                    );
                }
            })
            .unwrap();
        });
    }
}
