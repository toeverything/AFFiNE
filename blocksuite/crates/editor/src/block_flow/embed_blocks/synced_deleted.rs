//! Deleted and trashed `affine:embed-synced-doc` card layout (`0.27.5` `horizontalThin`).

use ui_kit::polychrome_svg::{schedule_dropped_polychrome_svgs, svg_render_image_at_size};
use ui_tokens::icons::linked_doc_large_banner;

use crate::{
    block_flow::inline::truncate_to_width,
    directory::{DocLinkIcon, DocPresence, EditorDocDisplay, EditorDocId, WorkspaceDocDirectory},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    BlockBody, CARD_BLOCK_MARGIN, FlowKind, FlowPass, FlowRect, InlineAlign, InlineStyle, Prim,
    embed_card_size,
};

/// Shared state signature for top-level and nested `EmbedSyncedDoc` layout cache invalidation.
pub(in crate::block_flow) fn synced_doc_state_signature(
    dir: &dyn WorkspaceDocDirectory,
    doc_id: &EditorDocId,
) -> (DocPresence, Option<EditorDocDisplay>) {
    (dir.doc_presence(doc_id), dir.doc_display(doc_id))
}

impl FlowPass<'_> {
    pub(super) fn is_synced_doc_deleted(&self, doc_id: &EditorDocId) -> bool {
        self.input
            .doc_directory
            .is_some_and(|dir| dir.doc_presence(doc_id) == DocPresence::Deleted)
    }

    pub(super) fn embed_synced_doc_deleted_body(
        &mut self,
        block_id: &str,
        doc_id: &EditorDocId,
        resolved_title: &str,
        caption: &str,
        width: f32,
    ) -> BlockBody {
        // Match `0.27.5` `embed-synced-doc-block/styles.ts:193-213, 329-389`:
        // `.affine-embed-synced-doc-card:not(.surface).deleted` uses `horizontalThin` height
        // (80px), `background_secondary` fill, 12px content padding and gap, hidden date row,
        // and a 204×66 banner at the inline end.
        let width = width.max(0.0);
        let card_h = embed_card_size("horizontalThin").map_or(80.0, |(_, h)| h);
        let pad: f32 = 12.0;
        let inset = pad.min(width * 0.5);
        let banner_w = 204.0;
        let banner_h = 66.0;
        let show_banner = width >= banner_w + 3.0 * pad + 64.0;
        let content_w = if show_banner {
            (width - banner_w - 3.0 * pad).max(0.0)
        } else {
            (width - 2.0 * inset).max(0.0)
        };
        let is_rtl = self.direction == ui::Direction::Rtl;
        let (content_x, banner_x, align) = if is_rtl {
            (
                (width - inset - content_w).max(0.0),
                pad,
                InlineAlign::Right,
            )
        } else {
            (inset, (width - pad - banner_w).max(0.0), InlineAlign::Left)
        };
        let display = self
            .input
            .doc_directory
            .and_then(|dir| dir.doc_display(doc_id));
        let icon = DocLinkIcon::resolve(false, false, display.unwrap_or_default());

        let icon_size = 16.0_f32.min(content_w);
        let icon_gap = if content_w > icon_size {
            (content_w - icon_size).min(8.0)
        } else {
            0.0
        };
        let title_w = (content_w - icon_size - icon_gap).max(0.0);
        let (icon_x, title_x) = if is_rtl {
            (content_x + content_w - icon_size, content_x)
        } else {
            (content_x, content_x + icon_size + icon_gap)
        };
        let title_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            600.0,
            self.palette.text_primary,
        );
        let note_y = pad + 22.0 + 12.0;
        let note_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            400.0,
            self.palette.placeholder,
        );
        let note_text = Key::EditorEmbedLinkedDocDeleted.t(self.input.locale);

        let mut prims = vec![Prim::Quad {
            rect: FlowRect::new(0.0, 0.0, width, card_h),
            fill: Some(self.palette.background_secondary),
            border: Some(self.palette.card_border),
            radius: 8.0,
            dashed: false,
        }];
        if icon_size >= 1.0 {
            prims.push(Prim::Icon {
                rect: FlowRect::new(icon_x, pad + 3.0, icon_size, icon_size),
                icon: IconPaint::from_def(icon.def()),
                color: self.palette.brand,
            });
        }
        if title_w >= 1.0 {
            let truncated = truncate_to_width(self.window, resolved_title, &title_style, title_w);
            prims.push(Prim::Text {
                x: title_x,
                y: pad,
                layout: self.plain_inline(
                    truncated.text.as_ref(),
                    title_style,
                    title_w,
                    22.0,
                    align,
                ),
                clip: Some(FlowRect::new(title_x, pad, title_w, 22.0)),
            });
        }
        if content_w >= 1.0 {
            prims.push(Prim::Text {
                x: content_x,
                y: note_y,
                layout: self.plain_inline(note_text, note_style, content_w, 20.0, align),
                clip: Some(FlowRect::new(
                    content_x,
                    note_y,
                    content_w,
                    (card_h - pad - note_y).max(20.0),
                )),
            });
        }
        if show_banner
            && let Some(banner) = self
                .horizontal_deleted_banner_prim(FlowRect::new(banner_x, pad, banner_w, banner_h))
        {
            prims.push(banner);
        }

        let mut body = BlockBody {
            kind: FlowKind::EmbedSyncedDoc,
            deleted_embed_card: true,
            width,
            height: card_h,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: ui::SharedString::from(resolved_title),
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

    /// Renders the 204 × 66 deleted banner of a `horizontalThin` synced-doc card by scaling the
    /// 2:1 `linked_doc_large_banner` SVG to 204 × 102 and center-cropping to `rect`.
    ///
    /// Matches `0.27.5` `embed-synced-doc-block/utils.ts` where `SyncedDocDeletedBanner` varies
    /// only by light/dark theme and does not change for Edgeless documents.
    fn horizontal_deleted_banner_prim(&self, rect: FlowRect) -> Option<Prim> {
        if rect.w < 1.0 || rect.h < 1.0 {
            return None;
        }
        let dark = matches!(self.input.theme, PlaygroundTheme::Dark);
        let svg = linked_doc_large_banner(dark, false, true);
        let natural_h = rect.w * 0.5;
        let image = svg_render_image_at_size(svg, rect.w, natural_h, self.window.scale_factor())?;
        schedule_dropped_polychrome_svgs(self.window);
        let offset_y = (natural_h - rect.h) * 0.5;
        Some(Prim::Image {
            rect: FlowRect::new(rect.x, rect.y - offset_y, rect.w, natural_h),
            image,
            clip: Some(rect),
        })
    }
}
