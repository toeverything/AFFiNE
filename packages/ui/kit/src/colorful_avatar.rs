//! Three-stop Gaussian-blurred gradient fallback avatar with per-theme raster caching.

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
    let theme = usize::from(dark);
    IMAGES[theme][index]
        .get_or_init(|| {
            let classes = format!("variant-{index} theme-{}", ["light", "dark"][theme]);
            let svg =
                include_str!("colorful_avatar.svg").replace("variant-N theme-light", &classes);
            ui::Image::from_bytes(ui::ImageFormat::Svg, svg.into_bytes())
                .to_image_data(ui::SvgRenderer::new(Arc::new(())))
                .ok()
        })
        .clone()
}

/// Renders a square colorful fallback avatar (`size` × `size` with corner radius `radius`),
/// falling back to a solid `fallback_bg` fill when SVG rasterization fails.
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

    use super::{colorful_avatar_image, colorful_avatar_variant};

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
