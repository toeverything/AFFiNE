//! Three-stop Gaussian-blurred gradient fallback avatar with per-theme raster caching.
//! Plain Rust paints the gradients, so no target needs an SVG filter.

use std::sync::{Arc, OnceLock};

use ui::{Div, Hsla, ParentElement, Styled, div, prelude::FluentBuilder, px};

/// Selects the palette variant index (`0..8`) from the first UTF-16 code unit of `name`,
/// or `8` for an empty name (portrait silhouette).
pub fn colorful_avatar_variant(name: &str) -> usize {
    name.encode_utf16().next().map_or(8, |unit| {
        let upper = char::from_u32(u32::from(unit)).and_then(|ch| ch.to_uppercase().next());
        upper.map_or(usize::from(unit), |ch| ch as usize) % 8
    })
}

/// Rasterizes and caches the colorful gradient or empty-name portrait image for `name` and
/// theme polarity (`dark`).
pub fn colorful_avatar_image(name: &str, dark: bool) -> Option<Arc<ui::RenderImage>> {
    let index = colorful_avatar_variant(name);
    static IMAGES: [[OnceLock<Option<Arc<ui::RenderImage>>>; 9]; 2] =
        [const { [const { OnceLock::new() }; 9] }; 2];
    IMAGES[usize::from(dark)][index]
        .get_or_init(|| match PALETTES.get(index) {
            Some(palette) => Some(Arc::new(blurred_gradient(palette, dark))),
            None => portrait(dark),
        })
        .clone()
}

/// The `top`, `middle`, and `bottom` colors of each gradient variant.
const PALETTES: [[u32; 3]; 8] = [
    [0xff0000, 0xff00e5, 0xffae73],
    [0xff5c00, 0xffc700, 0xffe073],
    [0xffda16, 0xfffba6, 0xffbe73],
    [0x8cd317, 0xfcff5c, 0x67cae9],
    [0x28e19f, 0x89ffc6, 0x39a880],
    [0x35b7e0, 0x77ffce, 0x5076ff],
    [0x3d39ff, 0x77beff, 0x3502ff],
    [0xbd08eb, 0x755fff, 0x6967e4],
];

/// The `bottom`, `middle`, and `top` rectangles (`x`, `y`, `width`, `height`) and their
/// transforms (`a`, `b`, `c`, `d`, `e`, `f`) on the 100 × 100 avatar, in paint order.
const LAYERS: [([f32; 4], [f32; 6]); 3] = [
    (
        [-52.0, -47.0, 104.0, 94.0],
        [-0.28, -0.96, 0.93, -0.37, 78.0, 17.0],
    ),
    (
        [-41.5, -40.5, 83.0, 81.0],
        [-0.48, -0.88, 0.8, -0.6, 11.5, 10.5],
    ),
    (
        [-49.0, -48.5, 98.0, 97.0],
        [-0.29, -0.96, 0.94, -0.35, 38.0, 4.5],
    ),
];
/// The avatar side, and the margin that holds three standard deviations of the 30-unit blur.
const SIDE: usize = 100;
const MARGIN: usize = 90;
const GRID: usize = SIDE + 2 * MARGIN;

/// Paints the primary color and then each rectangle, blurred with a standard deviation of
/// 30 units (three box blurs of radius 30) at 80 % opacity, into one pixel per unit (BGRA).
fn blurred_gradient(palette: &[u32; 3], dark: bool) -> ui::RenderImage {
    let rgb = |color: u32| [16, 8, 0].map(|shift| ((color >> shift) & 0xff) as f32);
    let mut pixels = vec![rgb(if dark { 0x1c9ee4 } else { 0x1e96eb }); SIDE * SIDE];
    let mut mask = Vec::with_capacity(GRID * GRID);
    for (([x, y, w, h], [a, b, c, d, e, f]), color) in LAYERS.into_iter().zip(palette.iter().rev())
    {
        let det = a * d - b * c;
        mask.clear();
        mask.extend((0..GRID * GRID).map(|i| {
            let px = (i % GRID) as f32 + 0.5 - MARGIN as f32 - e;
            let py = (i / GRID) as f32 + 0.5 - MARGIN as f32 - f;
            let (u, v) = ((d * px - c * py) / det, (a * py - b * px) / det);
            f32::from(u8::from((x..x + w).contains(&u) && (y..y + h).contains(&v)))
        }));
        for _ in 0..3 {
            box_blur(&mut mask, 1, GRID);
            box_blur(&mut mask, GRID, 1);
        }
        let color = rgb(*color);
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let alpha = 0.8 * mask[(i / SIDE + MARGIN) * GRID + i % SIDE + MARGIN];
            *pixel = [0, 1, 2].map(|k| pixel[k] * (1.0 - alpha) + color[k] * alpha);
        }
    }
    drop(mask);
    let bgra = pixels
        .iter()
        .flat_map(|[r, g, b]| [*b as u8, *g as u8, *r as u8, 255])
        .collect();
    let buffer = ui::RgbaImage::from_raw(SIDE as u32, SIDE as u32, bgra);
    ui::RenderImage::new([ui::ImageFrame::new(buffer.unwrap_or_default())])
}

/// Blurs every line of `mask` (lines start `line` apart, samples are `step` apart) with a box
/// of radius 30.
fn box_blur(mask: &mut [f32], step: usize, line: usize) {
    const RADIUS: usize = 30;
    for start in (0..GRID).map(|index| index * line) {
        let source: [f32; GRID] = std::array::from_fn(|i| mask[start + i * step]);
        let mut sum = 0.0;
        for i in 0..GRID + RADIUS {
            sum += source.get(i).copied().unwrap_or(0.0);
            if i > 2 * RADIUS {
                sum -= source[i - 2 * RADIUS - 1];
            }
            if i >= RADIUS {
                mask[start + (i - RADIUS) * step] = sum / (2 * RADIUS + 1) as f32;
            }
        }
    }
}

/// Rasterizes the empty-name portrait: a head and shoulders over a tinted square.
fn portrait(dark: bool) -> Option<Arc<ui::RenderImage>> {
    let (color, back, front) = if dark {
        ("#fff", 0.17, 0.23)
    } else {
        ("#000", 0.1, 0.22)
    };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 22 22"><path d="M0 0H22V22H0Z" fill="{color}" fill-opacity="{back}"/><path d="M6.82 7.92A4.18 4.18 0 1 0 15.18 7.92A4.18 4.18 0 1 0 6.82 7.92ZM1.68 24.64C1.48 24.64 1.32 24.48 1.33 24.28C1.51 19.06 5.77 14.89 11 14.89C16.23 14.89 20.49 19.06 20.67 24.28C20.68 24.48 20.52 24.64 20.32 24.64Z" fill="{color}" fill-opacity="{front}"/></svg>"#
    );
    let renderer = ui::SvgRenderer::new(Arc::new(()));
    let parsed = renderer.parse_svg(svg.as_bytes()).ok()?;
    let side = ui::DevicePixels::from(144_u32);
    renderer
        .render_parsed(&parsed, ui::SvgSize::ExactSize(ui::size(side, side)))
        .ok()
}

/// Renders a square colorful fallback avatar (`size` × `size` with corner radius `radius`),
/// falling back to a solid `fallback_bg` fill when rasterization fails.
pub fn render_colorful_avatar(
    name: &str,
    size: f32,
    radius: f32,
    dark: bool,
    fallback_bg: Hsla,
) -> Div {
    let image = colorful_avatar_image(name, dark);
    div()
        .size(px(size))
        .flex_shrink(0.0)
        .when(image.is_none(), |avatar| {
            avatar.rounded(px(radius)).bg(fallback_bg)
        })
        .children(
            image
                .into_iter()
                .map(|image| ui::img(image).size(px(size)).rounded(px(radius))),
        )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{GRID, box_blur, colorful_avatar_image, colorful_avatar_variant};

    fn sample_bgra(image: &ui::RenderImage, fx: f32, fy: f32) -> [u8; 4] {
        let img_size = image.size(0);
        let w = img_size.width.0 as usize;
        let h = img_size.height.0 as usize;
        let bytes = image.as_bytes(0).expect("rendered BGRA bytes");
        let x = ((w as f32) * fx).round() as usize;
        let y = ((h as f32) * fy).round() as usize;
        let offset = (y.min(h - 1) * w + x.min(w - 1)) * 4;
        [
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]
    }

    #[test]
    fn box_blur_pads_line_edges_with_zero() {
        for (step, line) in [(1, GRID), (GRID, 1)] {
            let mut mask = vec![0.0; GRID * GRID];
            mask[line] = 1.0;
            mask[line + (GRID - 1) * step] = 1.0;

            box_blur(&mut mask, step, line);

            for (index, value) in mask.into_iter().enumerate() {
                let (line_index, sample) = ((index / line) % GRID, (index / step) % GRID);
                let at_edge = !(31..GRID - 31).contains(&sample);
                let expected = if line_index == 1 && at_edge {
                    1.0 / 61.0
                } else {
                    0.0
                };
                assert_eq!(value, expected, "step={step}, index={index}");
            }
        }
    }

    #[test]
    fn variant_hashes_uppercased_first_utf16_unit_and_empty_name() {
        for (input, expected) in [
            ("", 8),
            ("H", ('H' as usize) % 8),
            ("h", ('H' as usize) % 8),
            ("A", ('A' as usize) % 8),
            ("a", ('A' as usize) % 8),
            ("Design", ('D' as usize) % 8),
        ] {
            assert_eq!(colorful_avatar_variant(input), expected, "input={input:?}");
        }
        let first_unit = "工作区".encode_utf16().next().unwrap() as usize;
        assert_eq!(colorful_avatar_variant("工作区"), first_unit % 8);
    }

    #[test]
    fn named_gradient_rasterizes_multi_tone_artwork_and_caches_per_theme() {
        for dark in [false, true] {
            let first = colorful_avatar_image("Alpha", dark).expect("gradient must rasterize");
            let second = colorful_avatar_image("apple", dark).expect("cached gradient");
            assert!(
                Arc::ptr_eq(&first, &second),
                "case-folded same-variant names must reuse cached image (dark={dark})"
            );
            let samples = [
                sample_bgra(&first, 0.15, 0.15),
                sample_bgra(&first, 0.85, 0.15),
                sample_bgra(&first, 0.15, 0.85),
                sample_bgra(&first, 0.85, 0.85),
            ];
            assert!(
                samples.iter().any(|&px| px != samples[0]),
                "gradient avatar must not be a flat single color (dark={dark}, samples={samples:?})"
            );
        }
    }

    #[test]
    fn empty_name_portrait_has_theme_contrasting_silhouette() {
        for dark in [false, true] {
            let image = colorful_avatar_image("", dark).expect("portrait must rasterize");
            assert_eq!((image.size(0).width.0, image.size(0).height.0), (144, 144));
            let bg = sample_bgra(&image, 0.08, 0.08);
            let head = sample_bgra(&image, 0.50, 7.92 / 22.0);
            let body = sample_bgra(&image, 0.50, 19.5 / 22.0);
            assert!(
                head[3] > bg[3] + 20 && body[3] > bg[3] + 20,
                "dark={dark}: portrait alpha must rise over backdrop (bg={bg:?} head={head:?} body={body:?})"
            );
            let luma = |px: [u8; 4]| u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2]);
            if dark {
                assert!(luma(head) >= 600 && luma(body) >= 600);
            } else {
                assert!(luma(head) <= 100 && luma(body) <= 100);
            }
        }
    }
}
