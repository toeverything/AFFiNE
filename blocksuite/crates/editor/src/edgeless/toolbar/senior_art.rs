//! Pure GPUI vector illustrations for the four `0.27.5` Edgeless `senior-tools`:
//! `Note`, `Pen (Brush/Highlighter) + Eraser`, `Shape`, and `Mindmap` basket.
//!
//! Uses `window.with_paint_transformation` + `window.paint_quad` + `ui_tokens::icons`
//! and cached local `PathBuilder` geometry for non-rectangular nibs so WebGL2 Wasm Br-11
//! stays well under budget with zero per-frame lyon tessellation.

use std::cell::RefCell;

use blocksuite_playground_doc::read::MindmapStyle;
use ui::{
    Bounds, ContentMask, Corners, Edges, Hsla, Path, PathBuilder, Pixels, TransformationMatrix,
    canvas, point, prelude::*, px, quad, rgb, rgba, size,
};
use ui_tokens::icons;

use super::{IconPaint, Palette, PlaygroundTheme, ShapePreset};

type CachedPaths = (
    Option<Path<Pixels>>,
    Option<Path<Pixels>>,
    Option<Path<Pixels>>,
);

thread_local! {
    static NIB_PATHS: RefCell<Option<CachedPaths>> = const { RefCell::new(None) };
}

fn build_pen_tip_paths() -> CachedPaths {
    // 1. Brush tapered nib in local 20x18 space (tip at top center (10, 0)).
    let mut brush = PathBuilder::fill();
    brush.move_to(point(px(10.0), px(0.0)));
    brush.line_to(point(px(17.5), px(16.0)));
    brush.line_to(point(px(2.5), px(16.0)));
    brush.close();
    let brush_path = brush.build().ok();

    // 2. Highlighter chisel nib in local 20x14 space (slanted top edge).
    let mut hl = PathBuilder::fill();
    hl.move_to(point(px(4.0), px(4.0)));
    hl.line_to(point(px(16.0), px(0.0)));
    hl.line_to(point(px(17.0), px(13.0)));
    hl.line_to(point(px(3.0), px(13.0)));
    hl.close();
    let hl_path = hl.build().ok();

    // 3. Mindmap basket trapezoid rim in local 76x17 space.
    let mut basket = PathBuilder::fill();
    basket.move_to(point(px(3.0), px(0.0)));
    basket.line_to(point(px(73.0), px(0.0)));
    basket.line_to(point(px(76.0), px(17.0)));
    basket.line_to(point(px(0.0), px(17.0)));
    basket.close();
    let basket_path = basket.build().ok();

    (brush_path, hl_path, basket_path)
}

fn with_cached_paths(
    f: impl FnOnce(Option<&Path<Pixels>>, Option<&Path<Pixels>>, Option<&Path<Pixels>>),
) {
    NIB_PATHS.with(|cell| {
        let mut guard = cell.borrow_mut();
        let (b, h, k) = guard.get_or_insert_with(build_pen_tip_paths);
        f(b.as_ref(), h.as_ref(), k.as_ref());
    });
}

fn rotated_around(center: ui::Point<Pixels>, degrees: f32) -> TransformationMatrix {
    let rad = degrees.to_radians();
    let (sin, cos) = rad.sin_cos();
    let cx = f32::from(center.x);
    let cy = f32::from(center.y);
    let tx = cx - cx * cos + cy * sin;
    let ty = cy - cx * sin - cy * cos;
    TransformationMatrix {
        rotation_scale: [[cos, -sin], [sin, cos]],
        translation: [tx, ty],
    }
}

fn translated(dx: f32, dy: f32) -> TransformationMatrix {
    TransformationMatrix {
        rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
        translation: [dx, dy],
    }
}

fn card_shadow(dark: bool) -> Hsla {
    if dark {
        rgba(0x0000_0099).into()
    } else {
        rgba(0x0000_0033).into()
    }
}

/// Paint the `0.27.5` `Note` senior button: tilted paper card (`60×72`) + 3 fanned mini cards
/// (`Link`, `H1`, `Text`) that lift on hover/active.
pub(super) fn note_senior_art(
    note_bg: Hsla,
    lifted: bool,
    palette: Palette,
    theme: PlaygroundTheme,
) -> ui::Canvas<()> {
    let dark = theme == PlaygroundTheme::Dark;
    let paper_border: Hsla = if dark {
        palette.border
    } else {
        rgb(0xffffff).into()
    };
    let card_bg: Hsla = if dark {
        rgb(0x343434).into()
    } else {
        rgb(0xffffff).into()
    };
    let card_border: Hsla = if dark {
        rgba(0xffff_ff18).into()
    } else {
        rgba(0x0000_0016).into()
    };
    let icon_fg = palette.text_secondary;
    let shadow_col = card_shadow(dark);

    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let clip = ContentMask { bounds };
            window.with_local_paint_mask(clip, |window| {
                let cx_mid = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let bottom = f32::from(bounds.origin.y) + f32::from(bounds.size.height);

                // Background tilted note sheet.
                let paper_y = if lifted { 14.0 } else { 19.0 };
                let paper_rect = Bounds::new(
                    point(px(cx_mid - 30.0), px(bottom - 52.0 + paper_y)),
                    size(px(60.0), px(72.0)),
                );
                window.with_paint_transformation(
                    rotated_around(paper_rect.center(), 4.42),
                    |window| {
                        let sh = Bounds::new(
                            point(paper_rect.origin.x, paper_rect.origin.y + px(2.0)),
                            paper_rect.size,
                        );
                        window.paint_quad(quad(
                            sh,
                            Corners::all(px(4.0)),
                            shadow_col,
                            Edges::default(),
                            Hsla::transparent_black(),
                            ui::BorderStyle::default(),
                        ));
                        window.paint_quad(quad(
                            paper_rect,
                            Corners::all(px(4.0)),
                            note_bg,
                            Edges::all(px(1.0)),
                            paper_border,
                            ui::BorderStyle::default(),
                        ));
                    },
                );

                // Three fanned mini cards: Link (left), H1 (right), Text (center front).
                let cards: [(f32, f32, f32, &'static icons::IconDef); 3] = [
                    (
                        if lifted { -24.0 } else { -21.0 },
                        if lifted { -6.0 } else { -4.0 },
                        if lifted { -9.5 } else { -6.0 },
                        &icons::LINK,
                    ),
                    (
                        if lifted { 22.0 } else { 20.0 },
                        if lifted { -8.0 } else { -6.0 },
                        if lifted { 14.0 } else { 8.0 },
                        &icons::HEADING_1,
                    ),
                    (0.0, if lifted { -9.0 } else { -1.0 }, 4.0, &icons::ADD_TEXT),
                ];

                for (dx, dy, deg, icon_def) in cards {
                    let rect = Bounds::new(
                        point(px(cx_mid - 13.0 + dx), px(bottom - 36.0 + dy)),
                        size(px(26.0), px(26.0)),
                    );
                    window.with_paint_transformation(
                        rotated_around(rect.center(), deg),
                        |window| {
                            let sh = Bounds::new(
                                point(rect.origin.x, rect.origin.y + px(2.0)),
                                rect.size,
                            );
                            window.paint_quad(quad(
                                sh,
                                Corners::all(px(3.0)),
                                shadow_col,
                                Edges::default(),
                                Hsla::transparent_black(),
                                ui::BorderStyle::default(),
                            ));
                            window.paint_quad(quad(
                                rect,
                                Corners::all(px(3.0)),
                                card_bg,
                                Edges::all(px(1.0)),
                                card_border,
                                ui::BorderStyle::default(),
                            ));
                            let icon_bounds = Bounds::new(
                                point(rect.origin.x + px(5.0), rect.origin.y + px(5.0)),
                                size(px(16.0), px(16.0)),
                            );
                            IconPaint::from_def(icon_def).paint(icon_bounds, icon_fg, window, cx);
                        },
                    );
                }
            });
        },
    )
    .size_full()
}

/// Paint the `0.27.5` `Pen` (`Brush` or `Highlighter`) skeuomorphic nib + barrel (`35×64`),
/// lifting `8px` upward when hovered or active, with dynamic active stroke color.
pub(super) fn pen_senior_art(
    highlighter: bool,
    stroke_color: Hsla,
    lifted: bool,
    theme: PlaygroundTheme,
) -> ui::Canvas<()> {
    let dark = theme == PlaygroundTheme::Dark;
    let body_bg: Hsla = if dark {
        rgb(0x3b3b3b).into()
    } else {
        rgb(0xf4f4f6).into()
    };
    let body_border: Hsla = if dark {
        rgba(0xffff_ff22).into()
    } else {
        rgba(0x0000_001a).into()
    };
    let collar_bg: Hsla = if dark {
        rgb(0x525252).into()
    } else {
        rgb(0xe3e3e6).into()
    };

    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let clip = ContentMask { bounds };
            window.with_local_paint_mask(clip, |window| {
                let cx_mid = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let bottom = f32::from(bounds.origin.y) + f32::from(bounds.size.height);
                let dy = if lifted { 0.0 } else { 8.0 };
                let top_y = bottom - 52.0 + dy;

                // Nib path (cached local path translated into place).
                with_cached_paths(|brush_nib, hl_nib, _| {
                    if let Some(path) = if highlighter { hl_nib } else { brush_nib } {
                        let nib_origin_x = cx_mid - 10.0;
                        let nib_origin_y = top_y;
                        window.with_paint_transformation(
                            translated(nib_origin_x, nib_origin_y),
                            |window| {
                                window.paint_path(path.clone(), stroke_color);
                            },
                        );
                    }
                });

                // Collar band.
                let collar = Bounds::new(
                    point(px(cx_mid - 10.0), px(top_y + 13.0)),
                    size(px(20.0), px(6.0)),
                );
                window.paint_quad(quad(
                    collar,
                    Corners::all(px(2.0)),
                    collar_bg,
                    Edges::all(px(1.0)),
                    body_border,
                    ui::BorderStyle::default(),
                ));

                // Pen barrel + color stripe.
                let barrel = Bounds::new(
                    point(px(cx_mid - 11.0), px(top_y + 19.0)),
                    size(px(22.0), px(42.0)),
                );
                window.paint_quad(quad(
                    barrel,
                    Corners {
                        top_left: px(3.0),
                        top_right: px(3.0),
                        bottom_left: px(0.0),
                        bottom_right: px(0.0),
                    },
                    body_bg,
                    Edges::all(px(1.0)),
                    body_border,
                    ui::BorderStyle::default(),
                ));

                let stripe = Bounds::new(
                    point(px(cx_mid - 9.0), px(top_y + 25.0)),
                    size(px(18.0), px(5.0)),
                );
                window.paint_quad(quad(
                    stripe,
                    Corners::all(px(2.0)),
                    stroke_color,
                    Edges::default(),
                    Hsla::transparent_black(),
                    ui::BorderStyle::default(),
                ));
            });
        },
    )
    .size_full()
}

/// Paint the `0.27.5` `Eraser` skeuomorphic angled pink/white rubber + sleeve (`49×64`).
pub(super) fn eraser_senior_art(lifted: bool, theme: PlaygroundTheme) -> ui::Canvas<()> {
    let dark = theme == PlaygroundTheme::Dark;
    let tip_bg: Hsla = if dark {
        rgb(0xd9d9de).into()
    } else {
        rgb(0xffffff).into()
    };
    let sleeve_bg: Hsla = if dark {
        rgb(0x494b50).into()
    } else {
        rgb(0xe8ebf0).into()
    };
    let accent_band: Hsla = rgb(0x1e96eb).into();
    let border: Hsla = if dark {
        rgba(0xffff_ff22).into()
    } else {
        rgba(0x0000_001a).into()
    };

    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let clip = ContentMask { bounds };
            window.with_local_paint_mask(clip, |window| {
                let cx_mid = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let bottom = f32::from(bounds.origin.y) + f32::from(bounds.size.height);
                let dy = if lifted { 0.0 } else { 8.0 };
                let body = Bounds::new(
                    point(px(cx_mid - 14.0), px(bottom - 48.0 + dy)),
                    size(px(28.0), px(54.0)),
                );
                window.with_paint_transformation(rotated_around(body.center(), -8.0), |window| {
                    // Top rubber tip.
                    window.paint_quad(quad(
                        body,
                        Corners::all(px(5.0)),
                        tip_bg,
                        Edges::all(px(1.0)),
                        border,
                        ui::BorderStyle::default(),
                    ));
                    // Sleeve lower portion.
                    let sleeve = Bounds::new(
                        point(body.origin.x, body.origin.y + px(16.0)),
                        size(body.size.width, px(38.0)),
                    );
                    window.paint_quad(quad(
                        sleeve,
                        Corners::all(px(3.0)),
                        sleeve_bg,
                        Edges::all(px(1.0)),
                        border,
                        ui::BorderStyle::default(),
                    ));
                    // Blue grip accent band.
                    let band = Bounds::new(
                        point(body.origin.x + px(1.0), body.origin.y + px(16.0)),
                        size(body.size.width - px(2.0), px(5.0)),
                    );
                    window.paint_quad(quad(
                        band,
                        Corners::default(),
                        accent_band,
                        Edges::default(),
                        Hsla::transparent_black(),
                        ui::BorderStyle::default(),
                    ));
                });
            });
        },
    )
    .size_full()
}

/// Paint the `0.27.5` `Shape` senior button: 3 fanned geometric shapes (`Rect`, `Ellipse`, `Diamond`).
pub(super) fn shape_senior_art(
    active_shape: ShapePreset,
    lifted: bool,
    palette: Palette,
    theme: PlaygroundTheme,
) -> ui::Canvas<()> {
    let dark = theme == PlaygroundTheme::Dark;
    let fill_primary: Hsla = if dark {
        rgb(0x3a3d45).into()
    } else {
        rgb(0xf6f7f9).into()
    };
    let fill_yellow: Hsla = if dark {
        rgb(0x665624).into()
    } else {
        rgb(0xfff1b8).into()
    };
    let fill_blue: Hsla = if dark {
        rgb(0x234766).into()
    } else {
        rgb(0xd6eeff).into()
    };
    let stroke_primary = palette.icon;
    let stroke_yellow: Hsla = rgb(0xf5b400).into();
    let stroke_blue: Hsla = rgb(0x1e96eb).into();

    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let clip = ContentMask { bounds };
            window.with_local_paint_mask(clip, |window| {
                let cx_mid = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let bottom = f32::from(bounds.origin.y) + f32::from(bounds.size.height);
                let lift = if lifted { -6.0 } else { 0.0 };

                // Left-back diamond (45deg square).
                let left_rect = Bounds::new(
                    point(
                        px(cx_mid - 31.0 + if lifted { -3.0 } else { 0.0 }),
                        px(bottom - 35.0 + lift),
                    ),
                    size(px(22.0), px(22.0)),
                );
                window.with_paint_transformation(
                    rotated_around(left_rect.center(), 45.0),
                    |window| {
                        window.paint_quad(quad(
                            left_rect,
                            Corners::all(px(3.0)),
                            fill_yellow,
                            Edges::all(px(1.5)),
                            stroke_yellow,
                            ui::BorderStyle::default(),
                        ));
                    },
                );

                // Right-back circle/ellipse.
                let right_rect = Bounds::new(
                    point(
                        px(cx_mid + 8.0 + if lifted { 3.0 } else { 0.0 }),
                        px(bottom - 38.0 + lift),
                    ),
                    size(px(24.0), px(24.0)),
                );
                window.paint_quad(quad(
                    right_rect,
                    Corners::all(px(12.0)),
                    fill_blue,
                    Edges::all(px(1.5)),
                    stroke_blue,
                    ui::BorderStyle::default(),
                ));

                // Front center card reflecting active ShapePreset corner radius.
                let front_radius = match active_shape {
                    ShapePreset::Ellipse => 14.0,
                    ShapePreset::RoundedRect => 6.0,
                    _ => 2.0,
                };
                let front_rot = match active_shape {
                    ShapePreset::Diamond => 45.0,
                    _ => -4.0,
                };
                let front_rect = Bounds::new(
                    point(px(cx_mid - 14.0), px(bottom - 32.0 + lift * 1.2)),
                    size(px(28.0), px(28.0)),
                );
                window.with_paint_transformation(
                    rotated_around(front_rect.center(), front_rot),
                    |window| {
                        window.paint_quad(quad(
                            front_rect,
                            Corners::all(px(front_radius)),
                            fill_primary,
                            Edges::all(px(1.5)),
                            stroke_primary,
                            ui::BorderStyle::default(),
                        ));
                    },
                );
            });
        },
    )
    .size_full()
}

/// Paint the `0.27.5` `Mindmap` senior basket: `76×17` translucent basket rim holding
/// the `Text` (`T`) card and `Mindmap` mini-tree card (no hollow Media card).
pub(super) fn mindmap_senior_art(
    style: MindmapStyle,
    lifted: bool,
    palette: Palette,
    theme: PlaygroundTheme,
) -> ui::Canvas<()> {
    let dark = theme == PlaygroundTheme::Dark;
    let card_bg: Hsla = if dark {
        rgb(0x323338).into()
    } else {
        rgb(0xffffff).into()
    };
    let card_border: Hsla = if dark {
        rgba(0xffff_ff22).into()
    } else {
        rgba(0x0000_001a).into()
    };
    let basket_bg: Hsla = if dark {
        rgba(0x5a5d_68cc).into()
    } else {
        rgba(0xe9ec_f2dd).into()
    };
    let accent_a: Hsla = match style {
        MindmapStyle::Three => rgb(0xffd338).into(),
        MindmapStyle::Two => rgb(0xffc46b).into(),
        _ => rgb(0x6e52df).into(),
    };
    let accent_b: Hsla = match style {
        MindmapStyle::Three => rgb(0xffd338).into(),
        _ => rgb(0x1e96eb).into(),
    };
    let icon_fg = palette.icon;

    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let clip = ContentMask { bounds };
            window.with_local_paint_mask(clip, |window| {
                let cx_mid = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let bottom = f32::from(bounds.origin.y) + f32::from(bounds.size.height);

                // Left tilted `Text` card.
                let text_rect = Bounds::new(
                    point(
                        px(cx_mid - 33.0 + if lifted { -2.0 } else { 0.0 }),
                        px(bottom - 42.0 + if lifted { -6.0 } else { 0.0 }),
                    ),
                    size(px(30.0), px(26.0)),
                );
                window.with_paint_transformation(
                    rotated_around(text_rect.center(), if lifted { -10.0 } else { -6.0 }),
                    |window| {
                        window.paint_quad(quad(
                            text_rect,
                            Corners::all(px(4.0)),
                            card_bg,
                            Edges::all(px(1.0)),
                            card_border,
                            ui::BorderStyle::default(),
                        ));
                        let icon_b = Bounds::new(
                            point(text_rect.origin.x + px(7.0), text_rect.origin.y + px(5.0)),
                            size(px(16.0), px(16.0)),
                        );
                        IconPaint::from_def(&icons::ADD_TEXT).paint(icon_b, icon_fg, window, cx);
                    },
                );

                // Right tilted `Mindmap` mini-tree card.
                let map_rect = Bounds::new(
                    point(
                        px(cx_mid - 4.0 + if lifted { 4.0 } else { 0.0 }),
                        px(bottom - 46.0 + if lifted { -8.0 } else { 0.0 }),
                    ),
                    size(px(38.0), px(30.0)),
                );
                window.with_paint_transformation(
                    rotated_around(map_rect.center(), if lifted { 9.0 } else { 5.0 }),
                    |window| {
                        window.paint_quad(quad(
                            map_rect,
                            Corners::all(px(4.0)),
                            card_bg,
                            Edges::all(px(1.0)),
                            card_border,
                            ui::BorderStyle::default(),
                        ));
                        // Mini root + 2 branch nodes inside card.
                        let root_node = Bounds::new(
                            point(map_rect.origin.x + px(4.0), map_rect.origin.y + px(11.0)),
                            size(px(11.0), px(8.0)),
                        );
                        window.paint_quad(quad(
                            root_node,
                            Corners::all(px(2.0)),
                            accent_b,
                            Edges::default(),
                            Hsla::transparent_black(),
                            ui::BorderStyle::default(),
                        ));
                        for (ny, col) in [(5.0, accent_a), (17.0, rgb(0xe660a4).into())] {
                            let child = Bounds::new(
                                point(map_rect.origin.x + px(22.0), map_rect.origin.y + px(ny)),
                                size(px(11.0), px(7.0)),
                            );
                            window.paint_quad(quad(
                                child,
                                Corners::all(px(2.0)),
                                col,
                                Edges::default(),
                                Hsla::transparent_black(),
                                ui::BorderStyle::default(),
                            ));
                        }
                    },
                );

                // Front translucent `76×17` basket trapezoid.
                with_cached_paths(|_, _, basket| {
                    if let Some(basket) = basket {
                        window.with_paint_transformation(
                            translated(cx_mid - 38.0, bottom - 17.0),
                            |window| {
                                window.paint_path(basket.clone(), basket_bg);
                            },
                        );
                    }
                });
            });
        },
    )
    .size_full()
}
