//! Shared workspace avatar artwork for Home and the selector.

use std::sync::{Arc, OnceLock};

use ui::{ParentElement, Styled, div, prelude::FluentBuilder, px};
use ui_tokens::ThemeMode;

use super::MobilePalette;

pub(super) fn workspace_avatar(
    name: &str,
    size: f32,
    radius: f32,
    palette: MobilePalette,
) -> ui::Div {
    // The JS fallback hashes the first UTF-16 code unit after uppercasing it.
    let index = name.encode_utf16().next().map_or(8, |unit| {
        let upper = char::from_u32(u32::from(unit)).and_then(|ch| ch.to_uppercase().next());
        upper.map_or(usize::from(unit), |ch| ch as usize) % 8
    });
    static IMAGES: [[OnceLock<Option<Arc<ui::RenderImage>>>; 9]; 2] =
        [const { [const { OnceLock::new() }; 9] }; 2];
    let theme = usize::from(palette.mode == ThemeMode::Dark);
    let image = IMAGES[theme][index].get_or_init(|| {
        let classes = format!("variant-{index} theme-{}", ["light", "dark"][theme]);
        let svg = include_str!("workspace_avatar.svg").replace("variant-N theme-light", &classes);
        ui::Image::from_bytes(ui::ImageFormat::Svg, svg.into_bytes())
            .to_image_data(ui::SvgRenderer::new(Arc::new(())))
            .ok()
    });
    div()
        .size(px(size))
        .flex_shrink(0.0)
        .when(image.is_none(), |avatar| {
            avatar.rounded(px(radius)).bg(palette.bg_pill)
        })
        .children(
            image
                .iter()
                .map(|image| ui::img(image.clone()).size(px(size)).rounded(px(radius))),
        )
}
