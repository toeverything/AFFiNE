//! The drawing model of the Slash tooltip figures: the rectangles, circles, lines, path
//! outlines, and text runs of the BlockSuite `0.27.5` tooltip figures, in figure coordinates
//! (170 px wide, origin at the top left, text placed by its baseline).

use ui::{
    App, BorderStyle, Bounds, ContentMask, Corners, Edges, FontStyle, FontWeight, Hsla,
    PathBuilder, Pixels, Point, SharedString, StrikethroughStyle, TextAlign, TextRun,
    UnderlineStyle, Window, point, px, size,
};

use super::svg_path::trace_svg_path;
use crate::theme::{Palette, PlaygroundTheme};

/// The figure width of every BlockSuite tooltip.
pub(super) const FIGURE_W: f32 = 170.0;

/// Text style flags of [`Mark::Text`].
pub(super) const ITALIC: u8 = 1;
pub(super) const UNDERLINE: u8 = 2;
pub(super) const STRIKE: u8 = 4;
/// `var(--affine-font-code-family)`.
pub(super) const MONO: u8 = 8;

/// Colors as `0xRRGGBBAA`; `0` paints nothing.
pub(super) const INK: u32 = 0x121212FF;
pub(super) const MUTED: u32 = 0x8E8D91FF;
pub(super) const WHITE: u32 = 0xFFFFFFFF;
pub(super) const BLACK: u32 = 0x000000FF;
/// The fill of an embedded screenshot, which the figures show as a plain area.
pub(super) const IMAGE: u32 = 0xEEEEEEFF;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mark {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        fill: u32,
        stroke: u32,
        width: f32,
        dash: bool,
    },
    Circle {
        x: f32,
        y: f32,
        r: f32,
        fill: u32,
        stroke: u32,
        width: f32,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: u32,
        width: f32,
    },
    /// An SVG path outline (`d`), filled or, without a fill, stroked 1 px wide.
    Path {
        d: &'static str,
        fill: u32,
        stroke: u32,
    },
    Text {
        x: f32,
        y: f32,
        size: f32,
        weight: u16,
        style: u8,
        color: u32,
        text: &'static str,
    },
    /// Clip the marks up to the next [`Mark::Unclip`] to this rectangle.
    Clip {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Unclip,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Figure {
    pub(super) height: f32,
    pub(super) marks: &'static [Mark],
}

impl Figure {
    pub(super) const fn new(height: f32, marks: &'static [Mark]) -> Self {
        Self { height, marks }
    }
}

pub(super) const fn rect(x: f32, y: f32, w: f32, h: f32, r: f32, fill: u32) -> Mark {
    Mark::Rect {
        x,
        y,
        w,
        h,
        r,
        fill,
        stroke: 0,
        width: 0.0,
        dash: false,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) const fn stroke_rect(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    fill: u32,
    stroke: u32,
    width: f32,
) -> Mark {
    Mark::Rect {
        x,
        y,
        w,
        h,
        r,
        fill,
        stroke,
        width,
        dash: false,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) const fn dash_rect(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    fill: u32,
    stroke: u32,
    width: f32,
) -> Mark {
    Mark::Rect {
        x,
        y,
        w,
        h,
        r,
        fill,
        stroke,
        width,
        dash: true,
    }
}

pub(super) const fn circle(x: f32, y: f32, r: f32, fill: u32, stroke: u32, width: f32) -> Mark {
    Mark::Circle {
        x,
        y,
        r,
        fill,
        stroke,
        width,
    }
}

pub(super) const fn line(x1: f32, y1: f32, x2: f32, y2: f32, color: u32, width: f32) -> Mark {
    Mark::Line {
        x1,
        y1,
        x2,
        y2,
        color,
        width,
    }
}

pub(super) const fn path(d: &'static str, fill: u32) -> Mark {
    Mark::Path { d, fill, stroke: 0 }
}

pub(super) const fn stroke_path(d: &'static str, stroke: u32) -> Mark {
    Mark::Path { d, fill: 0, stroke }
}

pub(super) const fn text(x: f32, y: f32, size: f32, color: u32, text: &'static str) -> Mark {
    styled(x, y, size, 400, 0, color, text)
}

pub(super) const fn styled(
    x: f32,
    y: f32,
    size: f32,
    weight: u16,
    style: u8,
    color: u32,
    text: &'static str,
) -> Mark {
    Mark::Text {
        x,
        y,
        size,
        weight,
        style,
        color,
        text,
    }
}

pub(super) const fn clip(x: f32, y: f32, w: f32, h: f32) -> Mark {
    Mark::Clip { x, y, w, h }
}

pub(super) const UNCLIP: Mark = Mark::Unclip;

/// Paint the figure inside its canvas, using the current theme for its paper and ink.
pub(super) fn paint_figure(
    figure: &Figure,
    bounds: Bounds<Pixels>,
    palette: &Palette,
    window: &mut Window,
    cx: &mut App,
) {
    let paper = if palette.theme == PlaygroundTheme::Dark {
        palette.background_secondary
    } else {
        ui::white()
    };
    window.paint_quad(ui::fill(bounds, paper).corner_radii(px(2.0)));
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        paint_marks(figure.marks, bounds, palette, window, cx);
    });
}

fn paint_marks(
    marks: &[Mark],
    bounds: Bounds<Pixels>,
    palette: &Palette,
    window: &mut Window,
    cx: &mut App,
) {
    let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
    let dark = palette.theme == PlaygroundTheme::Dark;
    let fill_color = |rgba| {
        let mut color: Hsla = ui::rgba(rgba).into();
        if dark && color.l > 0.75 {
            color.l = if color.s < 0.15 {
                palette.background.l
            } else {
                0.25
            };
        }
        color
    };
    let line_color = |rgba| {
        let color: Hsla = ui::rgba(rgba).into();
        if dark && color.s < 0.15 && color.l > 0.5 {
            palette.border.opacity(color.a)
        } else {
            color
        }
    };
    let ink_color = |rgba| {
        let mut color: Hsla = ui::rgba(rgba).into();
        if dark {
            if color.s < 0.15 && color.l < 0.9 {
                color = if color.l < 0.25 {
                    palette.text_primary
                } else {
                    palette.text_secondary
                };
            } else if color.l < 0.65 {
                color.l = 0.72;
            }
        }
        color
    };
    let mut index = 0;
    while let Some(mark) = marks.get(index) {
        index += 1;
        match *mark {
            Mark::Rect {
                x,
                y,
                w,
                h,
                r,
                fill,
                stroke,
                width,
                dash,
            } => {
                // An SVG stroke is centered on the outline; a quad border lies inside it.
                let grow = if stroke == 0 { 0.0 } else { width / 2.0 };
                let bounds = Bounds::new(
                    at(x - grow, y - grow),
                    size(px(w + 2.0 * grow), px(h + 2.0 * grow)),
                );
                window.paint_quad(ui::quad(
                    bounds,
                    Corners::all(px(r + grow)),
                    fill_color(fill),
                    Edges::all(px(if stroke == 0 { 0.0 } else { width })),
                    line_color(stroke),
                    if dash {
                        BorderStyle::Dashed
                    } else {
                        BorderStyle::Solid
                    },
                ));
            }
            Mark::Circle {
                x,
                y,
                r,
                fill,
                stroke,
                width,
            } => {
                let grow = if stroke == 0 { 0.0 } else { width / 2.0 };
                let r = r + grow;
                window.paint_quad(ui::quad(
                    Bounds::new(at(x - r, y - r), size(px(2.0 * r), px(2.0 * r))),
                    Corners::all(px(r)),
                    fill_color(fill),
                    Edges::all(px(if stroke == 0 { 0.0 } else { width })),
                    line_color(stroke),
                    BorderStyle::Solid,
                ));
            }
            Mark::Line {
                x1,
                y1,
                x2,
                y2,
                color: stroke,
                width,
            } => {
                let mut builder = PathBuilder::stroke(px(width));
                builder.move_to(at(x1, y1));
                builder.line_to(at(x2, y2));
                if let Ok(path) = builder.build() {
                    window.paint_path(path, line_color(stroke));
                }
            }
            Mark::Path { d, fill, stroke } => {
                let (mut builder, paint) = if fill == 0 {
                    (PathBuilder::stroke(px(1.0)), stroke)
                } else {
                    (PathBuilder::fill(), fill)
                };
                trace_svg_path(&mut builder, d, bounds.origin);
                if let Ok(path) = builder.build() {
                    window.paint_path(
                        path,
                        if fill == 0 {
                            line_color(paint)
                        } else {
                            fill_color(paint)
                        },
                    );
                }
            }
            Mark::Text {
                x,
                y,
                size: font_size,
                weight,
                style,
                color: text_color,
                text,
            } => paint_text(
                at(x, y),
                font_size,
                weight,
                style,
                ink_color(text_color),
                text,
                bounds,
                window,
                cx,
            ),
            Mark::Clip { x, y, w, h } => {
                let end = marks[index..]
                    .iter()
                    .position(|mark| *mark == Mark::Unclip)
                    .map_or(marks.len(), |offset| index + offset);
                let clip = Bounds::new(at(x, y), size(px(w), px(h)));
                window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                    paint_marks(&marks[index..end], bounds, palette, window, cx);
                });
                index = end + 1;
            }
            Mark::Unclip => {}
        }
    }
}

/// Paint `text` with its baseline start at `baseline`.
#[allow(clippy::too_many_arguments)]
fn paint_text(
    baseline: Point<Pixels>,
    font_size: f32,
    weight: u16,
    style: u8,
    text_color: Hsla,
    text: &'static str,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let mut font = ui::font(if style & MONO == 0 {
        "Inter"
    } else {
        "IBM Plex Mono"
    });
    font.weight = FontWeight(f32::from(weight));
    if style & ITALIC != 0 {
        font.style = FontStyle::Italic;
    }
    font.fallbacks = Some(crate::default_font_fallbacks());
    let thickness = px((font_size / 14.0).max(1.0));
    let run = TextRun {
        len: text.len(),
        font,
        color: text_color,
        background_color: None,
        underline: (style & UNDERLINE != 0).then_some(UnderlineStyle {
            thickness,
            color: Some(text_color),
            wavy: false,
        }),
        strikethrough: (style & STRIKE != 0).then_some(StrikethroughStyle {
            thickness,
            color: Some(text_color),
        }),
    };
    let available = bounds.right() - baseline.x - px(4.0);
    if available <= px(0.0) || baseline.y >= bounds.bottom() {
        return;
    }
    let shape = |size| {
        window.text_system().shape_line(
            SharedString::new_static(text),
            size,
            std::slice::from_ref(&run),
            None,
        )
    };
    let mut line = shape(px(font_size));
    if line.width > available {
        line = shape(px(font_size * f32::from(available) / f32::from(line.width)));
    }
    let line_height = line.ascent + line.descent;
    let y = baseline.y.min(bounds.bottom() - line.descent - px(2.0));
    let origin = point(baseline.x, y - line.ascent);
    let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
}
