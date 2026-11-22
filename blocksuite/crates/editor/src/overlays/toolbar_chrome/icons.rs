//! Custom vector icons for `ToolbarChrome` items not present in `ui-tokens/icons.rs`.
//!
//! All glyphs author against a 20 × 20 logical viewBox and scale cleanly to any `side`.

use ui::{
    AnyElement, Bounds, FontWeight, Hsla, PathBuilder, Pixels, Window, canvas, div, fill, point,
    prelude::*, px, size,
};

/// Vector icon rendered locally by `ToolbarChrome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChromeIcon {
    MoreVertical,
    Caption,
    Bookmark,
    Download,
    DatabaseTable,
    Palette,
    Smile,
    OpenInNew,
    Edit,
    Unlink,
    ChevronDown,
}

fn pt(origin_x: Pixels, origin_y: Pixels, s: f32, x: f32, y: f32) -> ui::Point<Pixels> {
    point(origin_x + px(x * s), origin_y + px(y * s))
}

fn rect_fill(
    window: &mut Window,
    origin_x: Pixels,
    origin_y: Pixels,
    s: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: Hsla,
) {
    let b = Bounds::new(
        point(origin_x + px(x * s), origin_y + px(y * s)),
        size(px(w * s), px(h * s)),
    );
    window.paint_quad(fill(b, color).corner_radii(px(radius * s)));
}

fn stroke_poly(
    window: &mut Window,
    origin_x: Pixels,
    origin_y: Pixels,
    s: f32,
    pts: &[(f32, f32)],
    width: f32,
    closed: bool,
    color: Hsla,
) {
    if pts.len() < 2 {
        return;
    }
    let mut pb = PathBuilder::stroke(px((width * s).max(1.0)));
    pb.move_to(pt(origin_x, origin_y, s, pts[0].0, pts[0].1));
    for &(x, y) in &pts[1..] {
        pb.line_to(pt(origin_x, origin_y, s, x, y));
    }
    if closed {
        pb.close();
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Paint a `ChromeIcon` inside a fixed `side × side` element.
pub fn chrome_icon(kind: ChromeIcon, side: f32, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let ox = bounds.origin.x;
            let oy = bounds.origin.y;
            let s = side / 20.0;
            match kind {
                ChromeIcon::MoreVertical => {
                    for cy in [5.0, 10.0, 15.0] {
                        rect_fill(window, ox, oy, s, 8.75, cy - 1.25, 2.5, 2.5, 1.25, color);
                    }
                }
                ChromeIcon::Caption => {
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(3.5, 4.0), (16.5, 4.0), (16.5, 11.5), (3.5, 11.5)],
                        1.4,
                        true,
                        color,
                    );
                    rect_fill(window, ox, oy, s, 4.0, 14.0, 12.0, 1.5, 0.75, color);
                    rect_fill(window, ox, oy, s, 6.5, 16.8, 7.0, 1.5, 0.75, color);
                }
                ChromeIcon::Bookmark => {
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[
                            (5.0, 3.5),
                            (15.0, 3.5),
                            (15.0, 16.8),
                            (10.0, 13.4),
                            (5.0, 16.8),
                        ],
                        1.45,
                        true,
                        color,
                    );
                }
                ChromeIcon::Download => {
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(10.0, 3.5), (10.0, 13.0)],
                        1.5,
                        false,
                        color,
                    );
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(6.5, 9.8), (10.0, 13.3), (13.5, 9.8)],
                        1.5,
                        false,
                        color,
                    );
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(4.0, 13.5), (4.0, 16.5), (16.0, 16.5), (16.0, 13.5)],
                        1.5,
                        false,
                        color,
                    );
                }
                ChromeIcon::DatabaseTable => {
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(3.0, 4.0), (17.0, 4.0), (17.0, 16.0), (3.0, 16.0)],
                        1.4,
                        true,
                        color,
                    );
                    rect_fill(window, ox, oy, s, 3.2, 7.6, 13.6, 1.3, 0.0, color);
                    rect_fill(window, ox, oy, s, 3.2, 11.6, 13.6, 1.2, 0.0, color);
                    rect_fill(window, ox, oy, s, 8.2, 4.2, 1.2, 11.6, 0.0, color);
                    rect_fill(window, ox, oy, s, 12.6, 4.2, 1.2, 11.6, 0.0, color);
                }
                ChromeIcon::Palette => {
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[
                            (10.0, 3.2),
                            (14.6, 4.6),
                            (16.8, 8.8),
                            (15.6, 12.6),
                            (12.8, 12.8),
                            (12.2, 14.8),
                            (10.0, 16.8),
                            (5.4, 15.4),
                            (3.2, 10.2),
                            (5.2, 5.0),
                        ],
                        1.4,
                        true,
                        color,
                    );
                    for (dx, dy) in [(7.2, 8.2), (10.2, 6.4), (13.0, 8.2), (7.6, 11.8)] {
                        rect_fill(window, ox, oy, s, dx - 1.0, dy - 1.0, 2.0, 2.0, 1.0, color);
                    }
                }
                ChromeIcon::Smile => {
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[
                            (10.0, 3.2),
                            (14.5, 4.8),
                            (16.8, 10.0),
                            (14.5, 15.2),
                            (10.0, 16.8),
                            (5.5, 15.2),
                            (3.2, 10.0),
                            (5.5, 4.8),
                        ],
                        1.4,
                        true,
                        color,
                    );
                    rect_fill(window, ox, oy, s, 6.8, 7.5, 1.8, 1.8, 0.9, color);
                    rect_fill(window, ox, oy, s, 11.4, 7.5, 1.8, 1.8, 0.9, color);
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(6.8, 11.8), (8.4, 13.4), (11.6, 13.4), (13.2, 11.8)],
                        1.35,
                        false,
                        color,
                    );
                }
                ChromeIcon::OpenInNew => {
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[
                            (11.0, 4.5),
                            (4.5, 4.5),
                            (4.5, 15.5),
                            (15.5, 15.5),
                            (15.5, 9.0),
                        ],
                        1.4,
                        false,
                        color,
                    );
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(10.0, 10.0), (16.0, 4.0)],
                        1.45,
                        false,
                        color,
                    );
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(12.2, 4.0), (16.0, 4.0), (16.0, 7.8)],
                        1.45,
                        false,
                        color,
                    );
                }
                ChromeIcon::Edit => {
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[
                            (4.0, 16.0),
                            (4.8, 12.2),
                            (13.4, 3.6),
                            (16.4, 6.6),
                            (7.8, 15.2),
                        ],
                        1.4,
                        true,
                        color,
                    );
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(11.5, 5.5), (14.5, 8.5)],
                        1.3,
                        false,
                        color,
                    );
                }
                ChromeIcon::Unlink => {
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(8.5, 11.5), (6.0, 14.0), (4.2, 12.2), (6.7, 9.7)],
                        1.45,
                        false,
                        color,
                    );
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(11.5, 8.5), (14.0, 6.0), (15.8, 7.8), (13.3, 10.3)],
                        1.45,
                        false,
                        color,
                    );
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(4.5, 4.5), (15.5, 15.5)],
                        1.45,
                        false,
                        color,
                    );
                }
                ChromeIcon::ChevronDown => {
                    stroke_poly(
                        window,
                        ox,
                        oy,
                        s,
                        &[(6.0, 8.0), (10.0, 12.2), (14.0, 8.0)],
                        1.55,
                        false,
                        color,
                    );
                }
            }
        },
    )
    .flex_none()
    .w(px(side))
    .h(px(side))
    .into_any_element()
}

/// Duotone `A` badge used in Highlight and Callout color menus (`20 × 20`, radius `4`).
pub fn duotone_text_badge(fg: Hsla, bg: Option<Hsla>, border: Hsla) -> AnyElement {
    div()
        .flex_none()
        .w(px(20.0))
        .h(px(20.0))
        .rounded(px(4.0))
        .when_some(bg, |el, fill_col| el.bg(fill_col))
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .line_height(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .child("A")
        .into_any_element()
}
