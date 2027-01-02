//! Layout builder for GPU-drawn external embed cards (`embed-youtube`, `embed-figma`,
//! `embed-github`, `embed-loom`, `embed-iframe`, `embed-html`, `embed-web`).

use blocksuite_playground_doc::read::ExternalEmbedKind;
use ui_tokens::icons;

use crate::{
    i18n::{Key, Locale},
    theme::IconPaint,
};

use super::{
    BlockBody, CARD_BLOCK_MARGIN, EmbedCardState, FONT_SANS, FlowKind, FlowPass, FlowRect,
    FormFactor, InlineAlign, InlineStyle, Prim, TYPOGRAPHY, host_name, truncate_to_width,
};

pub(crate) fn external_embed_brand_icon(
    kind: ExternalEmbedKind,
) -> Option<&'static icons::IconDef> {
    match kind {
        ExternalEmbedKind::Youtube => Some(&icons::YOUTUBE_DUOTONE),
        ExternalEmbedKind::Github => Some(&icons::GITHUB_DUOTONE),
        ExternalEmbedKind::Figma => Some(&icons::FIGMA_DUOTONE),
        ExternalEmbedKind::Loom => Some(&icons::LOOM_LOGO_DUOTONE),
        ExternalEmbedKind::Html | ExternalEmbedKind::Iframe | ExternalEmbedKind::Web => None,
    }
}

/// Badge label of an external embed card: brand names stay as they are.
fn external_embed_label(kind: ExternalEmbedKind, locale: Locale) -> &'static str {
    match kind {
        ExternalEmbedKind::Iframe => Key::EditorExternalEmbedEmbed.t(locale),
        ExternalEmbedKind::Web => Key::EditorExternalEmbedWeb.t(locale),
        _ => kind.label(),
    }
}

impl FlowPass<'_> {
    /// GPU-drawn external embed card (`embed-youtube`, `embed-figma`, `embed-github`,
    /// `embed-loom`, `embed-iframe`, `embed-html`, `embed-web`) honoring the four-state
    /// pointer-shield contract (`Idle` / `Selected` / `Active` / `Shielded`) with zero writeback.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::block_flow) fn external_embed_body(
        &mut self,
        block_id: &str,
        kind: ExternalEmbedKind,
        url: &str,
        title: Option<&str>,
        description: Option<&str>,
        html: Option<&str>,
        caption: &str,
        state: EmbedCardState,
        width: f32,
    ) -> BlockBody {
        let badge_color = match kind {
            ExternalEmbedKind::Youtube => ui::rgb(0xef4444).into(),
            ExternalEmbedKind::Figma => ui::rgb(0xa855f7).into(),
            ExternalEmbedKind::Github => self.palette.text_primary,
            ExternalEmbedKind::Loom => ui::rgb(0x6366f1).into(),
            ExternalEmbedKind::Html => ui::rgb(0xf97316).into(),
            ExternalEmbedKind::Iframe | ExternalEmbedKind::Web => self.palette.brand,
        };
        let locale = self.input.locale;
        let label = external_embed_label(kind, locale);
        let host = host_name(url);
        let display_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| (!host.trim().is_empty()).then_some(host))
            .unwrap_or(label);
        let subtitle = if kind == ExternalEmbedKind::Html {
            html.map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(Key::EditorExternalEmbedHtmlSubtitle.t(locale))
        } else {
            description
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| (!url.trim().is_empty()).then_some(url))
                .unwrap_or(Key::EditorExternalEmbedSubtitle.t(locale))
        };

        let pad = 14.0;
        let inner_w = (width - pad * 2.0).max(60.0);
        let active_wasm_html = cfg!(target_arch = "wasm32")
            && kind == ExternalEmbedKind::Html
            && state == EmbedCardState::Active;
        let card_h = if active_wasm_html { 196.0 } else { 104.0 };
        let border_color = if active_wasm_html {
            self.palette.brand
        } else {
            self.palette.card_border
        };

        let mut prims = vec![Prim::Quad {
            rect: FlowRect::new(0.0, 0.0, width, card_h),
            fill: Some(self.palette.background),
            border: Some(border_color),
            radius: 10.0,
            dashed: false,
        }];

        // Provider badge pill (with brand duotone icon for YouTube / GitHub / Figma / Loom).
        let brand_icon = external_embed_brand_icon(kind);
        let badge_w = if brand_icon.is_some() {
            (26.0 + label.len() as f32 * 7.2 + 8.0).clamp(72.0, 114.0)
        } else {
            (label.len() as f32 * 7.5 + 18.0).clamp(56.0, 96.0)
        };
        prims.push(Prim::Quad {
            rect: FlowRect::new(pad, pad, badge_w, 22.0),
            fill: Some(badge_color.opacity(0.14)),
            border: Some(badge_color.opacity(0.35)),
            radius: 6.0,
            dashed: false,
        });
        let badge_style = InlineStyle::new(FONT_SANS, 11.0, 600.0, badge_color);
        if let Some(icon_def) = brand_icon {
            prims.push(Prim::Icon {
                rect: FlowRect::new(pad + 7.0, pad + 4.0, 14.0, 14.0),
                icon: IconPaint::from_def(icon_def),
                color: badge_color,
            });
            prims.push(Prim::Text {
                x: pad + 26.0,
                y: pad + 3.0,
                layout: self.plain_inline(
                    label,
                    badge_style,
                    (badge_w - 32.0).max(24.0),
                    16.0,
                    InlineAlign::Left,
                ),
                clip: None,
            });
        } else {
            prims.push(Prim::Text {
                x: pad,
                y: pad + 3.0,
                layout: self.plain_inline(label, badge_style, badge_w, 16.0, InlineAlign::Center),
                clip: None,
            });
        }

        // Clean right-aligned action pill: "Open" for http(s) URLs, or "Preview"/"Close" for
        // sandboxed Web HTML embeds (zero internal state strings or placeholder viewports).
        let trimmed_url = url.trim();
        let has_http_url =
            trimmed_url.starts_with("https://") || trimmed_url.starts_with("http://");
        let action_label = if kind == ExternalEmbedKind::Html {
            if cfg!(target_arch = "wasm32") {
                Some(if active_wasm_html {
                    Key::EditorCommonClose.t(locale)
                } else {
                    Key::EditorCommonPreview.t(locale)
                })
            } else {
                None
            }
        } else if has_http_url {
            Some(Key::EditorCommonOpen.t(locale))
        } else {
            None
        };
        if let Some(action_label) = action_label {
            let touch = self.input.form_factor != FormFactor::Desktop;
            let pill_w = 64.0;
            let pill_h = if touch { 32.0 } else { 22.0 };
            let pill_x = (width - pad - pill_w).max(pad + badge_w + 8.0);
            let pill_fill = if active_wasm_html {
                self.palette.brand
            } else {
                self.palette.background_secondary
            };
            let pill_fg = if active_wasm_html {
                self.palette.on_accent
            } else {
                self.palette.text_secondary
            };
            prims.push(Prim::Quad {
                rect: FlowRect::new(pill_x, pad, pill_w, pill_h),
                fill: Some(pill_fill),
                border: Some(self.palette.border),
                radius: 6.0,
                dashed: false,
            });
            let pill_style = InlineStyle::new(FONT_SANS, 11.0, 500.0, pill_fg);
            prims.push(Prim::Text {
                x: pill_x,
                y: pad + (pill_h - 16.0) * 0.5,
                layout: self.plain_inline(
                    action_label,
                    pill_style,
                    pill_w,
                    16.0,
                    InlineAlign::Center,
                ),
                clip: None,
            });
        }

        let title_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            600.0,
            self.palette.text_primary,
        );
        let title_str = truncate_to_width(self.window, display_title, &title_style, inner_w);
        prims.push(Prim::Text {
            x: pad,
            y: pad + 30.0,
            layout: self.plain_inline(
                title_str.text.as_ref(),
                title_style,
                inner_w,
                22.0,
                InlineAlign::Left,
            ),
            clip: None,
        });

        let sub_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            400.0,
            self.palette.text_secondary,
        );
        let sub_str = truncate_to_width(self.window, subtitle, &sub_style, inner_w);
        prims.push(Prim::Text {
            x: pad,
            y: pad + 56.0,
            layout: self.plain_inline(
                sub_str.text.as_ref(),
                sub_style,
                inner_w,
                18.0,
                InlineAlign::Left,
            ),
            clip: None,
        });

        if active_wasm_html {
            prims.push(Prim::Quad {
                rect: FlowRect::new(pad, 48.0, inner_w, card_h - 48.0 - pad),
                fill: Some(self.palette.background_secondary),
                border: Some(self.palette.border),
                radius: 6.0,
                dashed: false,
            });
        }

        let mut body = BlockBody {
            kind: FlowKind::ExternalEmbed,
            deleted_embed_card: false,
            width,
            height: card_h,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: ui::SharedString::from(display_title),
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        };
        self.push_caption(block_id, &mut body, caption);
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_embed_brand_icons_map_provider_kinds_to_duotone_icons() {
        for (kind, expected) in [
            (ExternalEmbedKind::Youtube, Some(&icons::YOUTUBE_DUOTONE)),
            (ExternalEmbedKind::Github, Some(&icons::GITHUB_DUOTONE)),
            (ExternalEmbedKind::Figma, Some(&icons::FIGMA_DUOTONE)),
            (ExternalEmbedKind::Loom, Some(&icons::LOOM_LOGO_DUOTONE)),
            (ExternalEmbedKind::Html, None),
            (ExternalEmbedKind::Iframe, None),
            (ExternalEmbedKind::Web, None),
        ] {
            assert_eq!(external_embed_brand_icon(kind), expected, "{kind:?}");
        }
    }
}
