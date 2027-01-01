use ui::{
    AnyElement, ClickEvent, Context, FontWeight, Hsla, MouseButton, MouseDownEvent, ShapedLine,
    SharedString, TextRun, Window, canvas, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::Key,
    inline_input::utf16_len,
    theme::{FONT_CODE, FONT_SANS, IconPaint, Palette, TYPOGRAPHY},
};

use super::*;

/// One shaped visual row of the equation buffer.
#[derive(Clone, Debug)]
pub(super) struct WrappedLatexLine {
    pub(super) shaped: ShapedLine,
    pub(super) start_u16: usize,
    pub(super) end_u16: usize,
    pub(super) text: String,
}

fn shape_latex_segment(
    segment: &str,
    font: &ui::Font,
    theme_mode: crate::theme::ThemeMode,
    default_color: Hsla,
    window: &Window,
) -> ShapedLine {
    let shown = SharedString::from(segment.to_string());
    let hl = crate::highlight::highlight_line(
        crate::highlight::LanguageId::Latex,
        segment,
        crate::highlight::LineState::Normal,
    );
    let runs: Vec<TextRun> = if hl.spans.is_empty() {
        vec![TextRun {
            len: shown.len(),
            font: font.clone(),
            color: default_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }]
    } else {
        hl.spans
            .iter()
            .filter(|s| s.bytes.end > s.bytes.start)
            .map(|s| TextRun {
                len: s.bytes.end - s.bytes.start,
                font: font.clone(),
                color: crate::highlight::syntax_color(s.kind, theme_mode),
                background_color: None,
                underline: None,
                strikethrough: None,
            })
            .collect()
    };
    window
        .text_system()
        .shape_line(shown, px(TYPOGRAPHY.font_sm_px), &runs, None)
}

fn wrap_latex_lines(
    text: &str,
    max_w: f32,
    font: &ui::Font,
    theme_mode: crate::theme::ThemeMode,
    default_color: Hsla,
    window: &Window,
) -> Vec<WrappedLatexLine> {
    let mut out = Vec::new();
    let mut base_u16 = 0usize;
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            let shaped = shape_latex_segment("", font, theme_mode, default_color, window);
            out.push(WrappedLatexLine {
                shaped,
                start_u16: base_u16,
                end_u16: base_u16,
                text: String::new(),
            });
            base_u16 += 1;
            continue;
        }
        let mut rem = raw_line;
        let mut seg_u16 = base_u16;
        while !rem.is_empty() {
            let full = shape_latex_segment(rem, font, theme_mode, default_color, window);
            if f32::from(full.width()) <= max_w {
                let len_u16 = utf16_len(rem);
                out.push(WrappedLatexLine {
                    shaped: full,
                    start_u16: seg_u16,
                    end_u16: seg_u16 + len_u16,
                    text: rem.to_string(),
                });
                break;
            }
            let mut best_byte = 0usize;
            let mut last_space = 0usize;
            for (byte, ch) in rem.char_indices() {
                if byte == 0 {
                    continue;
                }
                let w = f32::from(full.x_for_index(byte));
                if w > max_w {
                    break;
                }
                best_byte = byte;
                if ch.is_whitespace() {
                    last_space = byte + ch.len_utf8();
                }
            }
            let split_at = if last_space > 0 && last_space <= best_byte {
                last_space
            } else if best_byte > 0 {
                best_byte
            } else {
                rem.chars().next().map_or(rem.len(), char::len_utf8)
            };
            let (head, tail) = rem.split_at(split_at);
            let len_u16 = utf16_len(head);
            let shaped = shape_latex_segment(head, font, theme_mode, default_color, window);
            out.push(WrappedLatexLine {
                shaped,
                start_u16: seg_u16,
                end_u16: seg_u16 + len_u16,
                text: head.to_string(),
            });
            seg_u16 += len_u16;
            rem = tail;
        }
        base_u16 += utf16_len(raw_line) + 1;
    }
    out
}

fn build_visual_lines(wrapped: &[WrappedLatexLine]) -> Vec<VisualLatexLine> {
    wrapped
        .iter()
        .enumerate()
        .map(|(idx, line)| {
            let soft_wrapped_next =
                idx + 1 < wrapped.len() && wrapped[idx + 1].start_u16 == line.end_u16;
            let mut stops = Vec::with_capacity(line.text.chars().count() + 1);
            let mut rel_u16 = 0usize;
            for (byte_idx, ch) in line.text.char_indices() {
                let x = f32::from(line.shaped.x_for_index(byte_idx));
                stops.push((line.start_u16 + rel_u16, x));
                rel_u16 += ch.len_utf16();
            }
            stops.push((line.end_u16, f32::from(line.shaped.width())));
            VisualLatexLine {
                start_u16: line.start_u16,
                end_u16: line.end_u16,
                soft_wrapped_next,
                stops,
            }
        })
        .collect()
}

impl Overlays {
    pub(in crate::overlays) fn render_equation<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let editor = self.equation.as_mut()?;
        editor.rect = None;
        let progress = editor.presence.progress(now_ms);
        if editor.presence.closing && progress <= 0.0 {
            return None;
        }
        let interactive = !editor.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        let anchor_world = match &editor.target {
            EquationTarget::Block { block_id } => scene.layout.block(block_id).map(|b| b.rect()),
            EquationTarget::Inline {
                block_id,
                utf16_offset,
            } => caret_world_rect(scene.layout, block_id, *utf16_offset as usize),
        }?;
        if !scene.page_viewport().intersects(&anchor_world) {
            return None;
        }
        let anchor = scene.world_to_screen(&anchor_world);
        let viewport = scene.popover_viewport();
        let max_popover_w = (viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(160.0);
        let desired_popover_w = EQUATION_FIELD_WIDTH
            + EQUATION_GAP
            + EQUATION_DONE_SIZE
            + 2.0 * EQUATION_POPOVER_PAD
            + 1.0;
        let width = desired_popover_w.min(max_popover_w).floor();
        let field_width =
            (width - 2.0 * EQUATION_POPOVER_PAD - 1.0 - EQUATION_GAP - EQUATION_DONE_SIZE)
                .max(80.0);
        let text_room = (field_width - 2.0 * (EQUATION_FIELD_PAD_X + 1.0)).max(24.0);

        let text = editor.input.text();
        let (selection, reversed) = editor.input.shown_selection();
        let marked = editor.input.marked_range();
        let theme_mode = palette.theme.mode();
        let text_color = palette.text_primary;
        let key = EquationLayoutKey {
            text_room: text_room.to_bits(),
            scale_factor: window.scale_factor().to_bits(),
            font_cache_key: window.text_system().font_cache_key(),
            theme_mode,
            text_color: [text_color.h, text_color.s, text_color.l, text_color.a].map(f32::to_bits),
        };
        let relaid = editor.layout_cache.refresh(key, &text, || {
            let mut font = ui::font(FONT_CODE);
            font.weight = FontWeight::NORMAL;
            font.fallbacks = Some(crate::default_font_fallbacks());
            wrap_latex_lines(&text, text_room, &font, theme_mode, text_color, window)
        });
        if relaid {
            editor.visual_lines = build_visual_lines(&editor.layout_cache.wrapped);
        }
        let wrapped = &editor.layout_cache.wrapped;

        let content_h = (wrapped.len().max(1) as f32) * EQUATION_LINE_HEIGHT;
        let max_inner_h = EQUATION_FIELD_MAX_HEIGHT - 2.0 * (EQUATION_FIELD_PAD_Y + 1.0);
        let inner_h = content_h.clamp(EQUATION_LINE_HEIGHT, max_inner_h);
        let field_height = (inner_h + 2.0 * (EQUATION_FIELD_PAD_Y + 1.0)).round();
        let height = (2.0 * EQUATION_POPOVER_PAD
            + 1.0
            + field_height
            + EQUATION_HINT_TOP
            + EQUATION_HINT_HEIGHT)
            .round();

        let placement = match editor.target {
            EquationTarget::Block { .. } => Placement::Below,
            EquationTarget::Inline { .. } => Placement::BelowStart,
        };
        let placed = place_popover(
            anchor,
            (width, height),
            viewport,
            placement,
            scene.direction,
            POPOVER_GAP,
            POPOVER_EDGE_MARGIN,
        );
        editor.rect = Some(placed.rect);
        editor.input.bounds = Some(FlowRect::new(
            placed.rect.x + EQUATION_POPOVER_PAD,
            placed.rect.y + EQUATION_POPOVER_PAD,
            field_width,
            field_height,
        ));

        let caret_u16 = if reversed {
            selection.start
        } else {
            selection.end
        };
        let (caret_line_idx, caret_x) = wrapped
            .iter()
            .enumerate()
            .find(|(idx, line)| {
                caret_u16 >= line.start_u16
                    && (caret_u16 < line.end_u16
                        || (caret_u16 == line.end_u16
                            && (*idx + 1 == wrapped.len()
                                || wrapped[*idx + 1].start_u16 > line.end_u16)))
            })
            .map(|(idx, line)| {
                let rel = caret_u16.saturating_sub(line.start_u16);
                let bx = f32::from(line.shaped.x_for_index(utf16_to_byte(&line.text, rel)));
                (idx, bx)
            })
            .unwrap_or_else(|| {
                let last_idx = wrapped.len().saturating_sub(1);
                let bx = wrapped.last().map_or(0.0, |l| f32::from(l.shaped.width()));
                (last_idx, bx)
            });

        let caret_top_y = caret_line_idx as f32 * EQUATION_LINE_HEIGHT;
        let max_scroll_y = (content_h - inner_h).max(0.0);
        if caret_top_y < editor.scroll_y {
            editor.scroll_y = caret_top_y;
        } else if caret_top_y + EQUATION_LINE_HEIGHT > editor.scroll_y + inner_h {
            editor.scroll_y = caret_top_y + EQUATION_LINE_HEIGHT - inner_h;
        }
        editor.scroll_y = editor.scroll_y.clamp(0.0, max_scroll_y);
        let scroll_y = crate::scroll::snap_device_pixel(editor.scroll_y, window.scale_factor());

        let mut inner = div()
            .relative()
            .flex_none()
            .w(px(text_room))
            .h(px(inner_h))
            .overflow_hidden();

        for (idx, line) in wrapped.iter().enumerate() {
            let line_y = idx as f32 * EQUATION_LINE_HEIGHT - scroll_y;
            if line_y + EQUATION_LINE_HEIGHT <= 0.0 || line_y >= inner_h {
                continue;
            }
            let span_bar = |r: &std::ops::Range<usize>, top: f32, h: f32, color: ui::Hsla| {
                let (a, b) = (r.start.max(line.start_u16), r.end.min(line.end_u16));
                (b > a).then(|| {
                    let x = |u: usize| {
                        f32::from(
                            line.shaped
                                .x_for_index(utf16_to_byte(&line.text, u - line.start_u16)),
                        )
                    };
                    let (x0, x1) = (x(a), x(b));
                    div()
                        .absolute()
                        .left(px(x0.round()))
                        .top(px(line_y + top))
                        .w(px((x1 - x0).round().max(1.0)))
                        .h(px(h))
                        .bg(color)
                })
            };
            if marked.is_none()
                && !selection.is_empty()
                && let Some(b) = span_bar(&selection, 2.0, 16.0, palette.brand.opacity(0.22))
            {
                inner = inner.child(b);
            }
            if let Some(m) = &marked {
                if let Some(b) = span_bar(m, 17.0, 1.0, palette.text_secondary) {
                    inner = inner.child(b);
                }
                if !selection.is_empty() {
                    if let Some(b) = span_bar(&selection, 2.0, 16.0, palette.brand.opacity(0.18)) {
                        inner = inner.child(b);
                    }
                    if let Some(b) = span_bar(&selection, 16.0, 2.0, palette.brand) {
                        inner = inner.child(b);
                    }
                }
            }
            if !line.text.is_empty() {
                let shaped = line.shaped.clone();
                inner = inner.child(
                    ui::canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            let origin = ui::point(bounds.origin.x, bounds.origin.y + px(line_y));
                            let _ = shaped.paint(
                                origin,
                                px(EQUATION_LINE_HEIGHT),
                                ui::TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        },
                    )
                    .absolute()
                    .size_full(),
                );
            }
        }

        if text.is_empty() {
            inner = inner.child(
                div()
                    .absolute()
                    .left(px(1.0))
                    .top(px(0.0))
                    .h(px(EQUATION_LINE_HEIGHT))
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .font_family(FONT_SANS)
                    .text_color(palette.placeholder)
                    .child(Key::EditorEquationEditorPlaceholder.t(scene.locale)),
            );
        }

        let caret_y = caret_top_y - scroll_y + 2.0;
        if caret_y + 16.0 > 0.0 && caret_y < inner_h {
            inner = inner.child(
                div()
                    .absolute()
                    .left(px(caret_x.round()))
                    .top(px(caret_y))
                    .w(px(1.0))
                    .h(px(16.0))
                    .bg(palette.text_primary),
            );
        }

        let focus_border = palette
            .theme
            .css_var("--affine-blue-700")
            .unwrap_or(palette.brand);
        let overlay_bg = palette
            .theme
            .css_var("--affine-v2-layer-background-overlayPanel")
            .unwrap_or(palette.panel);
        let hover_bg = palette.hover;

        let mut field = div()
            .id("equation_input")
            .flex_none()
            .w(px(field_width))
            .h(px(field_height))
            .px(px(EQUATION_FIELD_PAD_X))
            .py(px(EQUATION_FIELD_PAD_Y))
            .rounded(px(4.0))
            .bg(palette.background)
            .border_1()
            .border_color(focus_border)
            .overflow_hidden()
            .text_size(px(TYPOGRAPHY.font_sm_px))
            .snapshot(
                ui::snap_id!("overlay.equation_editor.input"),
                Some(ui::snap_id!("overlay.equation_editor")),
            )
            .snapshot_focused(true)
            .snapshot_text(text)
            .child(inner);
        if interactive {
            field = field.cursor(ui::CursorStyle::IBeam).on_mouse_down(
                MouseButton::Left,
                emit(cx, |ev: &MouseDownEvent| OverlayEvent::EquationClick {
                    x: f32::from(ev.position.x),
                    y: f32::from(ev.position.y),
                    shift: ev.modifiers.shift,
                }),
            );
        }

        let icon_color = palette.icon;
        let done_glyph = canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                IconPaint::from_def(&ui_tokens::icons::DONE).paint(bounds, icon_color, window, cx);
            },
        )
        .w(px(20.0))
        .h(px(20.0));

        let mut done = div()
            .id("equation_apply")
            .flex_none()
            .w(px(EQUATION_DONE_SIZE))
            .h(px(EQUATION_DONE_SIZE))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .snapshot(
                ui::snap_id!("overlay.equation_editor.done"),
                Some(ui::snap_id!("overlay.equation_editor")),
            )
            .snapshot_text(Key::EditorCommonDone.t(scene.locale))
            .child(done_glyph);
        if interactive {
            done = done
                .cursor_pointer()
                .hover(move |style| style.bg(hover_bg))
                .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::EquationApply));
        }

        let done_mt = (field_height - EQUATION_DONE_SIZE).max(0.0);
        let top_row = div()
            .flex()
            .gap(px(EQUATION_GAP))
            .child(field)
            .child(done.mt(px(done_mt)));

        let hint_row = div()
            .pt(px(EQUATION_HINT_TOP))
            .h(px(EQUATION_HINT_TOP + EQUATION_HINT_HEIGHT))
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .line_height(px(EQUATION_HINT_HEIGHT))
            .text_color(palette.placeholder)
            .child(Key::EditorEquationEditorHint.t(scene.locale));

        let mut root = place(placed.rect)
            .id("equation-editor")
            .flex()
            .flex_col()
            .p(px(EQUATION_POPOVER_PAD))
            .rounded(px(8.0))
            .bg(overlay_bg)
            .border(px(0.5))
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .opacity(progress)
            .snapshot(
                ui::snap_id!("overlay.equation_editor"),
                Some(ui::snap_id!("root.canvas")),
            )
            .snapshot_focused(interactive)
            .child(top_row)
            .child(hint_row);
        if interactive {
            root = root
                .occlude()
                .on_mouse_down_out(emit(cx, |_: &MouseDownEvent| OverlayEvent::EquationApply));
        }
        Some(root.into_any_element())
    }
}
