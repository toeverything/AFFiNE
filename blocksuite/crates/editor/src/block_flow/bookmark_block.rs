//! Bookmark card bodies and the host-name helper their address rows use.

use crate::theme::{FONT_SANS, IconPaint, TYPOGRAPHY};

use super::*;

impl FlowPass<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn bookmark_body(
        &mut self,
        block_id: &str,
        url: &str,
        title: Option<&str>,
        description: Option<&str>,
        card_style: Option<&str>,
        caption: &str,
        width: f32,
    ) -> BlockBody {
        let style_kind = card_style.unwrap_or("horizontal");
        // Horizontal and list cards span the block; vertical and cube cards keep their own width.
        let (card_w, card_h) = match embed_card_size(style_kind) {
            Some((w, h)) if matches!(style_kind, "vertical" | "cube") => (width.min(w), h),
            Some((_, h)) if style_kind == "list" => (width, h),
            _ => (width, BOOKMARK_HEIGHT),
        };
        // 1px border plus the content's 12px padding.
        let pad = 13.0;
        let inner = (card_w - 2.0 * pad).max(1.0);
        let host = host_name(url);
        let title = title.filter(|title| !title.is_empty()).unwrap_or(host);
        // Without a fetched description the card falls back to the address itself.
        let description = description
            .filter(|description| !description.is_empty())
            .unwrap_or(url);

        let mut prims = vec![Prim::Quad {
            rect: FlowRect::new(0.0, 0.0, card_w, card_h),
            fill: Some(self.palette.background),
            border: Some(self.palette.card_border),
            radius: 8.0,
            dashed: false,
        }];

        // Title row: 16px link icon centered on the 22px title line.
        let title_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            600.0,
            self.palette.text_primary,
        );
        let title_x = pad + 16.0 + 8.0;
        let title_width = (card_w - title_x - pad).max(1.0);
        let title_text = truncate_to_width(self.window, title, &title_style, title_width)
            .text
            .to_string();
        prims.push(Prim::Icon {
            rect: FlowRect::new(pad, pad + 3.0, 16.0, 16.0),
            icon: IconPaint::named("LinkIcon"),
            color: self.palette.icon,
        });
        prims.push(Prim::Text {
            x: title_x,
            y: pad,
            layout: self.plain_inline(
                &title_text,
                title_style,
                title_width,
                22.0,
                InlineAlign::Left,
            ),
            clip: None,
        });

        if style_kind != "list" {
            // Description: at most two 20px lines.
            let description_style = InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                400.0,
                self.palette.text_primary,
            );
            let description_y = pad + 22.0 + 4.0;
            prims.push(Prim::Text {
                x: pad,
                y: description_y,
                layout: self.plain_inline(
                    description,
                    description_style,
                    inner,
                    20.0,
                    InlineAlign::Left,
                ),
                clip: Some(FlowRect::new(pad, description_y, inner, 40.0)),
            });

            // Address row pinned to the bottom padding edge.
            let url_style = InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                400.0,
                self.palette.text_secondary,
            );
            let url_text = truncate_to_width(self.window, host, &url_style, inner)
                .text
                .to_string();
            prims.push(Prim::Text {
                x: pad,
                y: card_h - pad - 20.0,
                layout: self.plain_inline(&url_text, url_style, inner, 20.0, InlineAlign::Left),
                clip: None,
            });
        }

        let mut body = BlockBody {
            kind: FlowKind::Bookmark,
            width,
            height: card_h,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: title.to_string(),
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            pdf_controls: None,
            table_cells: Vec::new(),
            caption_slot: None,
        };
        self.push_caption(block_id, &mut body, caption);
        body
    }
}

/// Host of a URL without scheme, credentials, port or path; the input itself if it has none.
pub(super) fn host_name(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host.split(':').next().unwrap_or(host);
    if host.is_empty() { url } else { host }
}
