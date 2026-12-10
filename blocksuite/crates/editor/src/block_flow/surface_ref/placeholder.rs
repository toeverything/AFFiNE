use std::sync::{Arc, OnceLock};

use ui::{Direction, RenderImage, SvgRenderer};

use crate::{
    i18n::{Key, editor_surface_ref_not_found_description, editor_surface_ref_not_found_title},
    theme::{FONT_SANS, IconPaint, PlaygroundTheme, hsla},
};

use super::{
    BlockBody, FlowKind, FlowPass, FlowRect, InlineAlign, InlineStyle, Prim, truncate_to_width,
};

const BANNER_WIDTH: f32 = 204.0;
// The 66 px Web illustration extends 5 px below the inner card edge.
const BANNER_HEIGHT: f32 = 61.0;

/// Rasterizes the banner once per theme, and crops its start for a narrow card, as the Web
/// card clips the illustration at its start edge.
fn deleted_banner(theme: PlaygroundTheme, width: f32) -> Option<Arc<RenderImage>> {
    static LIGHT: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
    static DARK: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();

    let (cache, svg) = match theme {
        PlaygroundTheme::Light => (&LIGHT, include_str!("light_deleted_banner.svg")),
        PlaygroundTheme::Dark => (&DARK, include_str!("dark_deleted_banner.svg")),
    };
    let full = cache
        .get_or_init(|| {
            SvgRenderer::new(Arc::new(()))
                .render_single_frame(svg.as_bytes(), 2.0)
                .ok()
        })
        .clone()?;
    if width >= BANNER_WIDTH {
        return Some(full);
    }
    let columns = full.size(0).width.0 as usize;
    let skip = ((BANNER_WIDTH - width) / BANNER_WIDTH * columns as f32).round() as usize;
    let rows = full.as_bytes(0)?.chunks_exact(columns * 4);
    let height = rows.len() as u32;
    let pixels = rows.flat_map(|row| &row[skip * 4..]).copied().collect();
    let buffer = ui::RgbaImage::from_raw((columns - skip) as u32, height, pixels)?;
    Some(Arc::new(RenderImage::new([ui::ImageFrame::new(buffer)])))
}

impl FlowPass<'_> {
    pub(super) fn missing_surface_ref_body(&self, ref_flavour: &str, width: f32) -> BlockBody {
        let kind = match ref_flavour {
            "affine:frame" => Key::EditorSurfaceRefNotFoundFrame,
            "group" => Key::EditorSurfaceRefNotFoundGroup,
            "mindmap" => Key::EditorSurfaceRefNotFoundMindmap,
            _ => Key::EditorSurfaceRefNotFoundEdgeless,
        }
        .t(self.input.locale);
        let title = editor_surface_ref_not_found_title(self.input.locale, &kind);
        let description =
            editor_surface_ref_not_found_description(self.input.locale, &kind.to_lowercase());

        let border = 1.0;
        let pad = 12.0;
        let inset = border + pad;
        let heading_h = 22.0;
        let description_h = 20.0;
        let gap = 12.0;
        let height = 2.0 * inset + heading_h + gap + description_h;
        let icon_size = 14.0;
        let icon_gap = 8.0;
        let inner_w = (width - 2.0 * inset).max(0.0);
        let heading_w = (inner_w - icon_size - icon_gap).max(0.0);
        let description_y = inset + heading_h + gap;
        let (icon_x, heading_x, align) = match self.input.direction {
            Direction::Ltr => (inset, inset + icon_size + icon_gap, InlineAlign::Left),
            Direction::Rtl => (width - inset - icon_size, inset, InlineAlign::Right),
        };

        let tokens = self.input.theme.tokens();
        let color = |name, fallback| hsla(tokens.color(name).unwrap_or(fallback));
        let background = color(
            "--affine-v2-layer-background-secondary",
            tokens.background_secondary,
        );
        let primary = color("--affine-v2-text-primary", tokens.text_primary);
        let disabled = color("--affine-v2-text-disable", tokens.text_disable);
        let outline = color("--affine-v2-edgeless-frame-border-default", tokens.border);

        let mut prims = vec![Prim::Quad {
            rect: FlowRect::new(0.0, 0.0, width, height),
            fill: Some(background),
            border: Some(outline),
            radius: 8.0,
            dashed: false,
        }];
        let banner_w = (width - inset - border).min(BANNER_WIDTH);
        let banner_x = match self.input.direction {
            Direction::Ltr => width - inset - banner_w,
            Direction::Rtl => inset,
        };
        if banner_w >= 1.0
            && let Some(image) = deleted_banner(self.input.theme, banner_w)
        {
            prims.push(Prim::Image {
                rect: FlowRect::new(
                    banner_x,
                    height - border - BANNER_HEIGHT,
                    banner_w,
                    BANNER_HEIGHT,
                ),
                image,
            });
        }
        if inner_w >= icon_size {
            prims.push(Prim::Icon {
                rect: FlowRect::new(
                    icon_x,
                    inset + (heading_h - icon_size) * 0.5,
                    icon_size,
                    icon_size,
                ),
                icon: IconPaint::from_def(&ui_tokens::icons::DELETE),
                color: primary,
            });
        }
        for (text, x, y, w, line_h, style) in [
            (
                title.as_str(),
                heading_x,
                inset,
                heading_w,
                heading_h,
                InlineStyle::new(FONT_SANS, 14.0, 500.0, primary),
            ),
            (
                description.as_str(),
                inset,
                description_y,
                inner_w,
                description_h,
                InlineStyle::new(FONT_SANS, 12.0, 400.0, disabled),
            ),
        ] {
            if w > 0.0 {
                let line = truncate_to_width(self.window, text, &style, w);
                prims.push(Prim::Text {
                    x,
                    y,
                    layout: self.plain_inline(line.text.as_ref(), style, w, line_h, align),
                    clip: Some(FlowRect::new(x, y, w, line_h)),
                });
            }
        }

        BlockBody {
            kind: FlowKind::SurfaceRef,
            width,
            height,
            margin_top: 10.0,
            margin_bottom: 10.0,
            plain: title,
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            pdf_controls: None,
            table_cells: Vec::new(),
            caption_slot: None,
        }
    }
}
