//! Lightweight pure-GPUI vector live previews for the Edgeless default property cards.

use affine_i18n::Key;
use blocksuite_editor::edgeless::{
    EdgelessColor, ShapePreset,
    defaults::{
        BrushProps, ConnectorProps, EdgelessTextProps, FontFamily, FontStyle,
        FontWeight as EdgelessFontWeight, FrameProps, NoteProps, NoteShadow, PointStyle,
        ShapeProps, ShapeStyle, StrokeStyle, TextAlign,
    },
};
use blocksuite_playground_doc::read::ConnectorMode;
use ui::{
    BoxShadow, Div, FontWeight, Hsla, InteractiveElement, ParentElement, PathBuilder, Styled,
    canvas, div, point, prelude::FluentBuilder, px,
};
use ui_i18n::Locale;
use ui_tokens::{DARK_THEME, LIGHT_THEME, ThemeMode};

use super::edgeless_controls::playground_theme;
pub(super) use super::edgeless_mindmap_preview::mindmap_preview;
use crate::{DesktopFlexExt, DesktopPalette, settings_modal::MODAL_ID};

fn resolve_color(color: &EdgelessColor, mode: ThemeMode, fallback: Hsla) -> (Hsla, bool) {
    let value = color.to_color_value();
    if blocksuite_editor::edgeless::is_transparent_color(&value) {
        return (ui::transparent_black(), true);
    }
    let resolved = playground_theme(mode)
        .resolve_color_value(&value)
        .unwrap_or(fallback);
    (resolved, false)
}

fn ui_font_weight(weight: EdgelessFontWeight) -> FontWeight {
    match weight {
        EdgelessFontWeight::Light => FontWeight::LIGHT,
        EdgelessFontWeight::Regular => FontWeight::NORMAL,
        EdgelessFontWeight::Medium => FontWeight::MEDIUM,
        EdgelessFontWeight::SemiBold => FontWeight::SEMIBOLD,
        EdgelessFontWeight::Bold => FontWeight::BOLD,
    }
}

/// `(display_label, opentype_family_name)` for each Edgeless font family.
/// `BebasNeue` and `OrelegaOne` use spaced OpenType family names in TTF/OTF metadata while
/// keeping compact labels in the settings UI.
pub(super) fn font_family_spec(family: FontFamily) -> (&'static str, &'static str) {
    match family {
        FontFamily::Inter => ("Inter", "Inter"),
        FontFamily::Poppins => ("Poppins", "Poppins"),
        FontFamily::Satoshi => ("Satoshi", "Satoshi"),
        FontFamily::Kalam => ("Kalam", "Kalam"),
        FontFamily::Lora => ("Lora", "Lora"),
        FontFamily::BebasNeue => ("BebasNeue", "Bebas Neue"),
        FontFamily::OrelegaOne => ("OrelegaOne", "Orelega One"),
    }
}

/// Height of the Web `.snapshot` stage.
pub(super) const PREVIEW_STAGE_HEIGHT: f32 = 180.0;
/// The bottom of the stage that the content keeps clear: the `.snapshotLabel` pill, `24px`
/// high and `12px` above the bottom, and a `4px` gap above it.
pub(super) const PREVIEW_LABEL_CLEARANCE: f32 = 40.0;
/// Gap of the whiteboard dot grid behind each preview.
const PREVIEW_DOT_GAP: f32 = 20.0;

/// The borderless whiteboard stage of a preview: the canvas color under a dot grid in
/// `text_primary` at `12%`, so that it follows the theme. The grid fills the stage, and the
/// content centers above the label.
pub(super) fn preview_stage(palette: DesktopPalette, content: Div) -> Div {
    let (canvas_color, dot) = (palette.bg_canvas, palette.text_primary.opacity(0.12));
    div()
        .w_full()
        .h(px(PREVIEW_STAGE_HEIGHT))
        .pb(px(PREVIEW_LABEL_CLEARANCE))
        .rounded(px(8.0))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .relative()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let half = PREVIEW_DOT_GAP * 0.5;
                    window.paint_quad(ui::fill(
                        bounds,
                        ui::Background::dot_grid(
                            canvas_color,
                            dot,
                            PREVIEW_DOT_GAP,
                            1.0,
                            half,
                            half,
                        ),
                    ));
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(content)
}

fn preview_layered(palette: DesktopPalette, drawing: ui::Canvas<()>, overlay: Div) -> Div {
    preview_stage(
        palette,
        div()
            .size_full()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .child(drawing.absolute().inset_0())
            .child(overlay),
    )
}

/// The note card of the preview, about the proportions of a default Web note. Its height holds
/// one heading line, two body lines, the padding, and the widest border.
pub(super) const NOTE_CARD_SIZE: (f32, f32) = (280.0, 108.0);

fn note_shadow(shadow: NoteShadow, mode: ThemeMode) -> Vec<BoxShadow> {
    let token = match shadow {
        NoteShadow::None => return Vec::new(),
        NoteShadow::Box => "--affine-note-shadow-box",
        NoteShadow::Sticker => "--affine-note-shadow-sticker",
        NoteShadow::Paper => "--affine-note-shadow-paper",
        NoteShadow::Float => "--affine-note-shadow-float",
        NoteShadow::Film => "--affine-note-shadow-film",
    };
    crate::theme_shadow(mode, token)
}

fn align_flex(mut el: Div, horizontal: TextAlign) -> Div {
    el.style().justify_content = Some(match horizontal {
        TextAlign::Left => ui::JustifyContent::FlexStart,
        TextAlign::Center => ui::JustifyContent::Center,
        TextAlign::Right => ui::JustifyContent::FlexEnd,
    });
    el.style().align_items = Some(ui::AlignItems::Center);
    el
}

fn paint_path(
    pts: &[(f32, f32)],
    closed: bool,
    stroke: Option<f32>,
    color: Hsla,
    w: &mut ui::Window,
) {
    let mut b = match stroke {
        Some(width) => PathBuilder::stroke(px(width)),
        None => PathBuilder::fill(),
    };
    b.move_to(point(px(pts[0].0), px(pts[0].1)));
    for &(x, y) in &pts[1..] {
        b.line_to(point(px(x), px(y)));
    }
    if closed {
        b.close();
    }
    if let Ok(path) = b.build() {
        w.paint_path(path, color);
    }
}

fn paint_polyline(
    pts: &[(f32, f32)],
    closed: bool,
    width: f32,
    dashed: bool,
    color: Hsla,
    window: &mut ui::Window,
) {
    if pts.len() < 2 {
        return;
    }
    if !dashed {
        paint_path(pts, closed, Some(width), color, window);
        return;
    }
    let closing = closed.then(|| [pts[pts.len() - 1], pts[0]]);
    for seg in pts.windows(2).map(|w| [w[0], w[1]]).chain(closing) {
        let (dx, dy) = (seg[1].0 - seg[0].0, seg[1].1 - seg[0].1);
        let len = dx.hypot(dy);
        if len < 0.5 {
            continue;
        }
        let (ux, uy, mut dist) = (dx / len, dy / len, 0.0);
        while dist < len {
            let end = (dist + 6.0).min(len);
            let p0 = (seg[0].0 + ux * dist, seg[0].1 + uy * dist);
            let p1 = (seg[0].0 + ux * end, seg[0].1 + uy * end);
            paint_path(&[p0, p1], false, Some(width), color, window);
            dist += 10.0;
        }
    }
}

fn paint_filled_polygon(pts: &[(f32, f32)], color: Hsla, window: &mut ui::Window) {
    if pts.len() >= 3 {
        paint_path(pts, true, None, color, window);
    }
}

pub(super) fn note_preview(
    note: &NoteProps,
    locale: Locale,
    mode: ThemeMode,
    palette: DesktopPalette,
) -> Div {
    let (bg, transparent) = resolve_color(&note.background, mode, palette.bg_surface);
    let style = &note.edgeless.style;
    let radius = (style.border_radius as f32 * 0.5).clamp(0.0, 16.0);
    let border_w = (style.border_size as f32 * 0.5).clamp(1.0, 6.0);
    let border_style = style.border_style;
    let border_color = palette.text_secondary;
    let card_text = if transparent {
        palette.text_primary
    } else if bg.l > 0.55 {
        crate::rgba_to_hsla(LIGHT_THEME.text_primary)
    } else {
        crate::rgba_to_hsla(DARK_THEME.text_primary)
    };
    let mut card = div()
        .snapshot(
            ui::snap_id!("desktop.settings.editor.edgeless_note.card"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .w(px(NOTE_CARD_SIZE.0))
        .h(px(NOTE_CARD_SIZE.1))
        .px(px(16.0))
        .py(px(12.0))
        .rounded(px(radius))
        .bg(if transparent {
            ui::transparent_black()
        } else {
            bg
        })
        .shadow(note_shadow(style.shadow_type, mode).into())
        .relative()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(15.0))
                .line_height(px(22.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(card_text)
                .line_clamp(1)
                .child(Key::SettingsEdgelessPreviewNoteHeading.t(locale)),
        )
        .child(
            div()
                .snapshot(
                    ui::snap_id!("desktop.settings.editor.edgeless_note.body"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .text_size(px(11.0))
                .line_height(px(18.0))
                .text_color(card_text.opacity(0.7))
                .line_clamp(2)
                .child(Key::SettingsEdgelessPreviewNoteBody.t(locale)),
        );
    if border_style == StrokeStyle::Solid {
        card = card.border(px(border_w)).border_color(border_color);
    } else if border_style == StrokeStyle::Dash {
        card = card.child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let x0 = f32::from(bounds.origin.x) + border_w * 0.5;
                    let y0 = f32::from(bounds.origin.y) + border_w * 0.5;
                    let x1 = x0 + f32::from(bounds.size.width) - border_w;
                    let y1 = y0 + f32::from(bounds.size.height) - border_w;
                    let pts = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
                    paint_polyline(&pts, true, border_w, true, border_color, window);
                },
            )
            .absolute()
            .inset_0(),
        );
    } else if transparent {
        card = card.border_1().border_color(palette.border);
    }
    preview_stage(palette, card)
}

fn styled_label(
    family: FontFamily,
    size: f32,
    weight: EdgelessFontWeight,
    style: FontStyle,
    color: Hsla,
    text: &'static str,
) -> Div {
    div()
        .font_family(font_family_spec(family).1)
        .text_size(px(size))
        .font_weight(ui_font_weight(weight))
        .text_color(color)
        .when(style == FontStyle::Italic, |el| el.italic())
        .child(text)
}

pub(super) fn text_preview(
    text: &EdgelessTextProps,
    locale: Locale,
    mode: ThemeMode,
    palette: DesktopPalette,
) -> Div {
    let (fg, _) = resolve_color(&text.color, mode, palette.text_primary);
    let sample = styled_label(
        text.font_family,
        32.0,
        text.font_weight,
        text.font_style,
        fg,
        Key::SettingsEdgelessPreviewTextSample.t(locale),
    )
    .snapshot(
        ui::snap_id!("desktop.settings.editor.edgeless_text.sample"),
        Some(ui::snap_id!("{MODAL_ID}")),
    )
    .line_height(px(36.0))
    .text_align(match text.text_align {
        TextAlign::Left => ui::TextAlign::Left,
        TextAlign::Center => ui::TextAlign::Center,
        TextAlign::Right => ui::TextAlign::Right,
    });
    preview_stage(
        palette,
        align_flex(div().w(px(240.0)).flex(), text.text_align).child(sample),
    )
}

pub(super) fn frame_preview(
    frame: &FrameProps,
    locale: Locale,
    mode: ThemeMode,
    palette: DesktopPalette,
) -> Div {
    let (bg, transparent) = resolve_color(&frame.background, mode, ui::transparent_black());
    let frame_box = div()
        .snapshot(
            ui::snap_id!("desktop.settings.editor.edgeless_frame.box"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .w(px(280.0))
        .h(px(108.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(palette.text_secondary.opacity(0.6))
        .bg(if transparent {
            ui::transparent_black()
        } else {
            bg
        })
        .flex()
        .items_start()
        .p(px(6.0))
        .child(
            div()
                .px(px(6.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border)
                .text_size(px(10.0))
                .text_color(palette.text_secondary)
                .child(Key::SettingsEdgelessPreviewFrameLabel.t(locale)),
        );
    preview_stage(palette, frame_box)
}

pub(super) fn pen_preview(brush: &BrushProps, mode: ThemeMode, palette: DesktopPalette) -> Div {
    let (stroke_color, _) = resolve_color(&brush.color, mode, palette.text_primary);
    let width = (brush.line_width.get() as f32).clamp(2.0, 12.0);
    let drawing = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let w = (f32::from(bounds.size.width) - 160.0).clamp(60.0, 320.0);
            let x0 = f32::from(bounds.origin.x) + (f32::from(bounds.size.width) - w) * 0.5;
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            let mut b = PathBuilder::stroke(px(width));
            b.move_to(point(px(x0), px(cy + 24.0)));
            b.cubic_bezier_to(
                point(px(x0 + w * 0.5), px(cy)),
                point(px(x0 + w * 0.18), px(cy - 52.0)),
                point(px(x0 + w * 0.34), px(cy - 42.0)),
            );
            b.cubic_bezier_to(
                point(px(x0 + w), px(cy - 18.0)),
                point(px(x0 + w * 0.68), px(cy + 48.0)),
                point(px(x0 + w * 0.84), px(cy + 34.0)),
            );
            if let Ok(path) = b.build() {
                window.paint_path(path, stroke_color);
            }
        },
    )
    .size_full();
    preview_stage(palette, div().size_full().child(drawing))
}

/// The shape of the preview, about the size of a default Web shape at the stage zoom.
pub(super) const SHAPE_SIZE: (f32, f32) = (200.0, 104.0);

fn shape_polygon(preset: ShapePreset, x: f32, y: f32, w: f32, h: f32) -> Vec<(f32, f32)> {
    match preset {
        ShapePreset::Rect => vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)],
        ShapePreset::Diamond => vec![
            (x + w * 0.5, y),
            (x + w, y + h * 0.5),
            (x + w * 0.5, y + h),
            (x, y + h * 0.5),
        ],
        ShapePreset::Triangle => vec![(x + w * 0.5, y), (x + w, y + h), (x, y + h)],
        ShapePreset::Ellipse => {
            let rx = w * 0.5;
            let ry = h * 0.5;
            let cx = x + rx;
            let cy = y + ry;
            (0..24)
                .map(|i| {
                    let a = (i as f32 / 24.0) * std::f32::consts::TAU;
                    (cx + rx * a.cos(), cy + ry * a.sin())
                })
                .collect()
        }
        ShapePreset::RoundedRect => {
            use std::f32::consts::{FRAC_PI_2, PI};
            let r = 10.0_f32.min(w * 0.25).min(h * 0.35);
            let corners = [
                (x + w - r, y + r, -FRAC_PI_2, 0.0),
                (x + w - r, y + h - r, 0.0, FRAC_PI_2),
                (x + r, y + h - r, FRAC_PI_2, PI),
                (x + r, y + r, PI, 1.5 * PI),
            ];
            corners
                .into_iter()
                .flat_map(|(cx, cy, a0, a1)| {
                    (0..=3).map(move |s| {
                        let a = a0 + (a1 - a0) * (s as f32 / 3.0);
                        (cx + r * a.cos(), cy + r * a.sin())
                    })
                })
                .collect()
        }
    }
}

fn paint_rough_overlay(
    pts: &[(f32, f32)],
    closed: bool,
    width: f32,
    dashed: bool,
    color: Hsla,
    window: &mut ui::Window,
) {
    let jitter: Vec<_> = pts
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| {
            let d = if i % 2 == 0 { 1.3 } else { -1.2 };
            (x + if closed { d } else { 0.0 }, y - d * 0.9)
        })
        .collect();
    paint_polyline(
        &jitter,
        closed,
        (width * 0.7).max(1.0),
        dashed,
        color.opacity(0.68),
        window,
    );
}

pub(super) fn shape_preview(
    preset: ShapePreset,
    shape: &ShapeProps,
    mode: ThemeMode,
    palette: DesktopPalette,
) -> Div {
    let (fill_color, fill_transparent) = if !shape.filled {
        (ui::transparent_black(), true)
    } else {
        resolve_color(&shape.fill_color, mode, palette.bg_surface)
    };
    let (stroke_color, stroke_transparent) =
        resolve_color(&shape.stroke_color, mode, palette.text_primary);
    let (text_color, _) = resolve_color(&shape.color, mode, palette.text_primary);
    let stroke_style = shape.stroke_style;
    let stroke_w = (shape.stroke_width as f32 * 0.45).clamp(1.25, 4.5);
    let scribbled = shape.shape_style == ShapeStyle::Scribbled;
    let drawing = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            let (w, h) = SHAPE_SIZE;
            let pts = shape_polygon(preset, cx - w * 0.5, cy - h * 0.5, w, h);
            if !fill_transparent {
                paint_filled_polygon(&pts, fill_color, window);
            }
            if stroke_style != StrokeStyle::None && !stroke_transparent {
                let dashed = stroke_style == StrokeStyle::Dash;
                paint_polyline(&pts, true, stroke_w, dashed, stroke_color, window);
                if scribbled {
                    paint_rough_overlay(&pts, true, stroke_w, dashed, stroke_color, window);
                }
            }
        },
    );

    let preview_size = (shape.font_size as f32 * 0.8).clamp(12.0, 32.0);
    let label = styled_label(
        shape.font_family,
        preview_size,
        shape.font_weight,
        shape.font_style,
        text_color,
        "Aa",
    );
    let text_box = align_flex(
        div()
            .w(px(SHAPE_SIZE.0 - 24.0))
            .h(px(SHAPE_SIZE.1 - 16.0))
            .px(px(8.0))
            .py(px(4.0))
            .flex(),
        shape.text_align,
    )
    .child(label);
    preview_layered(palette, drawing, text_box)
}

fn paint_endpoint(
    tip: (f32, f32),
    dir: (f32, f32),
    style: PointStyle,
    color: Hsla,
    window: &mut ui::Window,
) {
    let len = dir.0.hypot(dir.1).max(0.001);
    let (ux, uy) = (dir.0 / len, dir.1 / len);
    let (px_v, py_v) = (-uy, ux);
    let wing = |sign: f32| {
        (
            tip.0 - ux * 7.0 + px_v * 4.5 * sign,
            tip.1 - uy * 7.0 + py_v * 4.5 * sign,
        )
    };
    match style {
        PointStyle::None => {}
        PointStyle::Arrow => {
            paint_polyline(
                &[wing(1.0), tip, wing(-1.0)],
                false,
                2.0,
                false,
                color,
                window,
            );
        }
        PointStyle::Triangle => paint_filled_polygon(&[tip, wing(1.0), wing(-1.0)], color, window),
        PointStyle::Circle => {
            let pts: Vec<(f32, f32)> = (0..12)
                .map(|i| {
                    let a = (i as f32 / 12.0) * std::f32::consts::TAU;
                    (tip.0 + 4.0 * a.cos(), tip.1 + 4.0 * a.sin())
                })
                .collect();
            paint_filled_polygon(&pts, color, window);
        }
        PointStyle::Diamond => {
            let mid = (tip.0 - ux * 5.0, tip.1 - uy * 5.0);
            let back = (tip.0 - ux * 10.0, tip.1 - uy * 10.0);
            let left = (mid.0 + px_v * 4.5, mid.1 + py_v * 4.5);
            let right = (mid.0 - px_v * 4.5, mid.1 - py_v * 4.5);
            paint_filled_polygon(&[tip, left, back, right], color, window);
        }
    }
}

pub(super) fn connector_preview(
    conn: &ConnectorProps,
    locale: Locale,
    mode: ThemeMode,
    palette: DesktopPalette,
) -> Div {
    let (stroke_color, _) = resolve_color(&conn.stroke, mode, palette.text_secondary);
    let (label_color, _) = resolve_color(&conn.label_style.color, mode, palette.text_primary);
    let width = (conn.stroke_width.get() as f32 * 0.5).clamp(1.5, 5.0);
    let dashed = conn.stroke_style == StrokeStyle::Dash;
    let (rough, conn_mode, front, rear) = (
        conn.rough,
        conn.mode,
        conn.front_endpoint_style,
        conn.rear_endpoint_style,
    );

    let drawing = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let span = (f32::from(bounds.size.width) - 120.0).clamp(80.0, 360.0);
            let x0 = f32::from(bounds.origin.x) + (f32::from(bounds.size.width) - span) * 0.5;
            let x1 = x0 + span;
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            let (y0, y1) = (cy + 40.0, cy - 40.0);
            let pts: Vec<(f32, f32)> = match conn_mode {
                ConnectorMode::Straight => vec![(x0, y0), (x1, y1)],
                ConnectorMode::Orthogonal => {
                    let xm = (x0 + x1) * 0.5;
                    vec![(x0, y0), (xm, y0), (xm, y1), (x1, y1)]
                }
                ConnectorMode::Curve => {
                    let (c1x, c2x) = (x0 + (x1 - x0) * 0.45, x0 + (x1 - x0) * 0.55);
                    let bez = |a: f32, b: f32, c: f32, d: f32, s: f32| {
                        let u = 1.0 - s;
                        u * u * u * a + 3.0 * u * u * s * b + 3.0 * u * s * s * c + s * s * s * d
                    };
                    (0..=16)
                        .map(|i| {
                            let s = i as f32 / 16.0;
                            (bez(x0, c1x, c2x, x1, s), bez(y0, y0, y1, y1, s))
                        })
                        .collect()
                }
            };
            paint_polyline(&pts, false, width, dashed, stroke_color, window);
            if rough {
                paint_rough_overlay(&pts, false, width, dashed, stroke_color, window);
            }
            if let (Some(&p0), Some(&p1), Some(&pn1), Some(&pn2)) = (
                pts.first(),
                pts.get(1),
                pts.last(),
                pts.len().checked_sub(2).and_then(|i| pts.get(i)),
            ) {
                for (tip, prev, style) in [(p0, p1, front), (pn1, pn2, rear)] {
                    paint_endpoint(
                        tip,
                        (tip.0 - prev.0, tip.1 - prev.1),
                        style,
                        stroke_color,
                        window,
                    );
                }
            }
        },
    );

    let size_ratio = ((conn.label_style.font_size as f32 - 16.0) / 48.0).clamp(0.0, 1.0);
    let label = styled_label(
        conn.label_style.font_family,
        10.0 + size_ratio * 8.0,
        conn.label_style.font_weight,
        conn.label_style.font_style,
        label_color,
        Key::SettingsEdgelessConnectorLabel.t(locale),
    );
    let badge = align_flex(
        div()
            .w(px(112.0))
            .px(px(6.0))
            .py(px(2.0))
            .rounded(px(4.0))
            .bg(palette.bg_surface)
            .border_1()
            .border_color(palette.border)
            .overflow_hidden()
            .flex(),
        conn.label_style.text_align,
    )
    .child(label);
    preview_layered(palette, drawing, badge)
}
