//! Layout and paint builders for `affine:callout` and Page-mode `block_body` dispatch.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{BuildHasher, BuildHasherDefault},
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, RichText, TextAlign as BlockAlign};

use crate::theme::{IconPaint, TYPOGRAPHY};

use super::{
    BlockBody, FlowKind, FlowPass, FlowRect, InlineAlign, InlineStyle, Prim, mirror_x_in_width,
};

#[derive(Clone, Copy)]
pub(super) struct FlowEnvironment {
    fingerprint: u64,
    pub(super) phone_calendar_can_add: bool,
}

/// Optional container-level text style inherited by child blocks (used by `affine:edgeless-text`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContainerTextStyle {
    pub font_family: Option<String>,
    pub font_weight: Option<f32>,
    pub italic: bool,
    pub default_align: Option<BlockAlign>,
}

/// Text that an input method composes in one leaf block of the main page pass. The pass lays
/// the block out with this text in place of its stored text, keeps the structure, properties
/// and children of the stored node, and skips any sibling blocks listed in `hidden_blocks`.
#[derive(Clone, Debug, PartialEq)]
pub struct TextPreedit {
    pub block_id: String,
    pub text: RichText,
    pub hidden_blocks: Vec<String>,
}

impl TextPreedit {
    /// Report whether `id` is hidden by a cross-block composition preview.
    pub fn is_hidden(&self, id: &str) -> bool {
        !self.hidden_blocks.is_empty() && self.hidden_blocks.iter().any(|h| h == id)
    }
}

impl<'a> FlowPass<'a> {
    /// The composed text that this pass shows in place of the stored text of `node`.
    pub(super) fn preedit_text(&self, node: &BlockNode) -> Option<&'a RichText> {
        self.text_preedit
            .filter(|preedit| preedit.block_id == node.id)
            .map(|preedit| &preedit.text)
    }
}

impl FlowEnvironment {
    pub(super) fn new(fingerprint: u64, phone_calendar_can_add: bool) -> Self {
        Self {
            fingerprint,
            phone_calendar_can_add,
        }
    }

    pub(super) fn fingerprint_for(self, content: &BlockContent) -> u64 {
        if self.phone_calendar_can_add && matches!(content, BlockContent::Database(_)) {
            BuildHasherDefault::<DefaultHasher>::default()
                .hash_one((self.fingerprint, self.phone_calendar_can_add))
        } else {
            self.fingerprint
        }
    }
}

pub(super) const CALLOUT_MARGIN_Y: f32 = 8.0;
pub(super) const CALLOUT_PAD_X: f32 = 10.0;
pub(super) const CALLOUT_PAD_Y: f32 = 5.0;
pub(super) const CALLOUT_ICON_SLOT: f32 = 24.0;
pub(super) const CALLOUT_CONTENT_GAP: f32 = 10.0;
/// Gutter between the callout icon slot and its children when a direct child shows a chevron.
/// Equals `CONTROL_HIT_SIZE` (24 px), so the 16 px chevron and its hit target clear the icon.
pub(super) const CALLOUT_CHEVRON_GUTTER: f32 = 24.0;
pub(super) const CALLOUT_MIN_HEIGHT: f32 = 34.0;

/// Resolves BlockSuite callout background color names directly to the 9 semantic
/// `--affine-v2-block-callout-background-*` tokens (`callout-block.ts:212-238`).
///
/// Empty / `"default"` normalizes to `"grey"`; unknown names fall back to `None` (transparent).
fn semantic_callout_background(
    raw: Option<&str>,
    theme: crate::theme::PlaygroundTheme,
) -> Option<ui::Hsla> {
    let key = raw.map(str::trim).unwrap_or("");
    let normalized = if key.is_empty() || key.eq_ignore_ascii_case("default") {
        "grey"
    } else {
        key
    };
    let var = match normalized.to_ascii_lowercase().as_str() {
        "blue" => "--affine-v2-block-callout-background-blue",
        "green" => "--affine-v2-block-callout-background-green",
        "grey" | "gray" => "--affine-v2-block-callout-background-grey",
        "magenta" => "--affine-v2-block-callout-background-magenta",
        "orange" => "--affine-v2-block-callout-background-orange",
        "purple" => "--affine-v2-block-callout-background-purple",
        "red" => "--affine-v2-block-callout-background-red",
        "teal" => "--affine-v2-block-callout-background-teal",
        "yellow" => "--affine-v2-block-callout-background-yellow",
        _ => return None,
    };
    theme.css_var(var)
}

impl FlowPass<'_> {
    pub(super) fn callout_body(
        &mut self,
        icon: &str,
        text: &str,
        background_color: Option<&str>,
        node: &blocksuite_playground_doc::read::BlockNode,
        first_child_heading_level: Option<u8>,
        width: f32,
    ) -> BlockBody {
        let fill = semantic_callout_background(background_color, self.input.theme);

        let icon_trimmed = icon.trim();
        let has_icon = !icon_trimmed.is_empty();
        let icon_prim = if has_icon {
            let icon_x = mirror_x_in_width(CALLOUT_PAD_X, CALLOUT_ICON_SLOT, width, self.direction);
            // Shift emoji down to match first-line heading baseline when first child is H1–H3.
            let heading_shift = match first_child_heading_level {
                Some(1) => 8.0,
                Some(2) => 5.0,
                Some(3) => 3.0,
                _ => 0.0,
            };
            let icon_y = CALLOUT_PAD_Y + heading_shift;
            let glyph = node.props.get("prop:icon").filter(|value| {
                value.get("type").and_then(serde_json::Value::as_str) == Some("affine-icon")
            });
            if let Some(glyph) = glyph {
                let color = glyph
                    .get("color")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|color| self.input.theme.css_color(color))
                    .unwrap_or(self.palette.icon);
                let icon = ui_tokens::icons::icon_by_name(&format!("{icon_trimmed}Icon"))
                    .unwrap_or(&ui_tokens::icons::QUOTE);
                Some(Prim::Icon {
                    rect: FlowRect::new(icon_x + 2.0, icon_y + 2.0, 20.0, 20.0),
                    icon: IconPaint::from_def(icon),
                    color,
                })
            } else {
                let icon_style = InlineStyle::new(
                    ".SystemUIFont",
                    (TYPOGRAPHY.font_base_px * 1.2).round(),
                    400.0,
                    self.palette.text_primary,
                );
                let icon_layout = self.plain_inline(
                    icon_trimmed,
                    icon_style,
                    CALLOUT_ICON_SLOT,
                    CALLOUT_ICON_SLOT,
                    InlineAlign::Center,
                );
                let mut glyph_count = 0usize;
                let mut has_notdef = false;
                for piece in &icon_layout.pieces {
                    for run in &piece.shaped.runs {
                        #[cfg(target_arch = "wasm32")]
                        let is_web_canvas_fallback =
                            (run.font_id.0 & (1usize << (usize::BITS - 1))) != 0;
                        #[cfg(not(target_arch = "wasm32"))]
                        let is_web_canvas_fallback = false;
                        for glyph in &run.glyphs {
                            glyph_count += 1;
                            if glyph.id.0 == 0 && !glyph.is_emoji && !is_web_canvas_fallback {
                                has_notdef = true;
                            }
                        }
                    }
                }
                Some(if glyph_count > 0 && !has_notdef {
                    Prim::Text {
                        x: icon_x,
                        y: icon_y,
                        layout: icon_layout,
                        clip: None,
                    }
                } else {
                    let fallback_name = match icon_trimmed {
                        "\u{1F4A1}" | "info" | "tip" | "bulb" | "\u{2139}" | "\u{2139}\u{FE0F}" => {
                            "InformationIcon"
                        }
                        "\u{26A0}" | "\u{26A0}\u{FE0F}" | "\u{1F525}" | "\u{2757}" | "warn"
                        | "warning" => "WarningIcon",
                        _ => "QuoteIcon",
                    };
                    Prim::Icon {
                        rect: FlowRect::new(icon_x + 2.0, icon_y + 2.0, 20.0, 20.0),
                        icon: IconPaint::named(fallback_name),
                        color: self.palette.icon,
                    }
                })
            }
        } else {
            None
        };

        let title_trimmed = text.trim();
        let content_offset_x = if has_icon {
            CALLOUT_PAD_X + CALLOUT_ICON_SLOT + CALLOUT_CONTENT_GAP
        } else {
            CALLOUT_PAD_X
        };
        let text_w = (width - content_offset_x - CALLOUT_PAD_X).max(1.0);
        let title_x = match self.direction {
            ui::Direction::Ltr => content_offset_x,
            ui::Direction::Rtl => CALLOUT_PAD_X,
        };
        let mut prims = vec![Prim::Quad {
            rect: FlowRect::new(0.0, 0.0, width, CALLOUT_MIN_HEIGHT),
            fill,
            border: None,
            radius: 8.0,
            dashed: false,
        }];
        if let Some(ip) = icon_prim {
            prims.push(ip);
        }
        let content_h = if !title_trimmed.is_empty() {
            let spec = self.input.typography.as_ref().map_or_else(
                || super::paragraph_spec(blocksuite_playground_doc::schema::ParagraphType::Text),
                |typography| {
                    typography
                        .paragraph_spec(blocksuite_playground_doc::schema::ParagraphType::Text)
                },
            );
            let title_style = InlineStyle::new(
                self.input.font_family(),
                spec.font_size,
                400.0,
                self.palette.text_primary,
            );
            let align = match self.direction {
                ui::Direction::Ltr => InlineAlign::Left,
                ui::Direction::Rtl => InlineAlign::Right,
            };
            let title_layout =
                self.plain_inline(title_trimmed, title_style, text_w, spec.line_height, align);
            let h = title_layout.height().max(CALLOUT_ICON_SLOT);
            prims.push(Prim::Text {
                x: title_x,
                y: CALLOUT_PAD_Y,
                layout: title_layout,
                clip: None,
            });
            h
        } else {
            CALLOUT_ICON_SLOT
        };
        let height = (content_h + 2.0 * CALLOUT_PAD_Y).max(CALLOUT_MIN_HEIGHT);
        if let Some(Prim::Quad { rect, .. }) = prims.first_mut() {
            rect.h = height;
        }

        BlockBody {
            kind: FlowKind::Callout,
            deleted_embed_card: false,
            width,
            height,
            margin_top: CALLOUT_MARGIN_Y,
            margin_bottom: if node.children.is_empty() {
                CALLOUT_MARGIN_Y
            } else {
                0.0
            },
            plain: match (has_icon, title_trimmed.is_empty()) {
                (true, true) => ui::SharedString::from(icon_trimmed),
                (true, false) => format!("{icon_trimmed} {title_trimmed}").into(),
                (false, _) => ui::SharedString::from(title_trimmed),
            },
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        }
    }

    pub(super) fn has_canvas_frame(
        &self,
        node: &blocksuite_playground_doc::read::BlockNode,
    ) -> bool {
        self.input.typography.is_none()
            && node
                .props
                .get("prop:xywh")
                .and_then(|v| v.as_str())
                .and_then(crate::edgeless::parse_xywh)
                .is_some_and(|frame| frame.w > 0.0 && frame.h > 0.0)
    }

    pub(super) fn block_body(
        &mut self,
        node: &blocksuite_playground_doc::read::BlockNode,
        width: f32,
        list_depth: usize,
        align: blocksuite_playground_doc::read::TextAlign,
        phone_calendar_can_add: bool,
    ) -> BlockBody {
        use super::{CodePreviewKind, EquationDraft, body};
        match &node.content {
            BlockContent::Paragraph { kind, text, .. } => {
                let text = self.preedit_text(node).unwrap_or(text);
                let effective_collapsed = self.folded(node);
                if let Some(EquationDraft::Inline {
                    block_id,
                    utf16_offset,
                    latex,
                }) = self.input.equation_draft
                    && block_id == &node.id
                {
                    let patched = body::patch_inline_latex_draft(text, *utf16_offset, latex);
                    return self.paragraph_body(*kind, &patched, effective_collapsed, width, align);
                }
                self.paragraph_body(*kind, text, effective_collapsed, width, align)
            }
            BlockContent::List {
                kind,
                checked,
                text,
                numbered_index,
                ..
            } => {
                let text = self.preedit_text(node).unwrap_or(text);
                let collapsed = self.folded(node) && !node.children.is_empty();
                if let Some(EquationDraft::Inline {
                    block_id,
                    utf16_offset,
                    latex,
                }) = self.input.equation_draft
                    && block_id == &node.id
                {
                    let patched = body::patch_inline_latex_draft(text, *utf16_offset, latex);
                    return self.list_body(
                        *kind,
                        *checked,
                        collapsed,
                        &patched,
                        numbered_index.unwrap_or(1),
                        list_depth,
                        width,
                        align,
                    );
                }
                self.list_body(
                    *kind,
                    *checked,
                    collapsed,
                    text,
                    numbered_index.unwrap_or(1),
                    list_depth,
                    width,
                    align,
                )
            }
            BlockContent::Divider => self.divider_body(width),
            BlockContent::Code {
                language,
                wrap,
                text,
                caption,
            } => {
                let text = self
                    .preedit_text(node)
                    .map_or(text.as_str(), |preedit| preedit.plain.as_str());
                if self.code_preview_blocks.contains(&node.id)
                    && let Some(kind) = CodePreviewKind::from_language(language)
                    && super::code_preview::code_preview_supported(kind)
                {
                    return self.code_preview_body(&node.id, kind, language, text, caption, width);
                }
                let explicit_line_number =
                    node.props.get("prop:lineNumber").and_then(|v| v.as_bool());
                let collapsed = node
                    .props
                    .get("prop:collapsed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.code_body(
                    &node.id,
                    language,
                    *wrap,
                    explicit_line_number,
                    collapsed,
                    text,
                    caption,
                    width,
                )
            }
            BlockContent::Image {
                source_id,
                width: image_width,
                height: image_height,
                caption,
                text_align,
            } => self.image_body(
                &node.id,
                source_id,
                *image_width,
                *image_height,
                *text_align,
                caption,
                width,
            ),
            BlockContent::Bookmark {
                url,
                title,
                description,
                caption,
            } => {
                let style = node.props.get("prop:style").and_then(|v| v.as_str());
                self.bookmark_body(
                    &node.id,
                    url,
                    title.as_deref(),
                    description.as_deref(),
                    style,
                    caption,
                    width,
                )
            }
            BlockContent::Latex { latex } => {
                let effective = match self.input.equation_draft {
                    Some(EquationDraft::Block {
                        block_id,
                        latex: draft,
                    }) if block_id == &node.id => draft.as_str(),
                    _ => latex.as_str(),
                };
                self.latex_body(effective, width)
            }
            BlockContent::Callout {
                icon,
                text,
                background_color,
            } => {
                let first_heading = node.children.first().and_then(|c| match &c.content {
                    BlockContent::Paragraph { kind, .. } => match kind {
                        blocksuite_playground_doc::schema::ParagraphType::H1 => Some(1),
                        blocksuite_playground_doc::schema::ParagraphType::H2 => Some(2),
                        blocksuite_playground_doc::schema::ParagraphType::H3 => Some(3),
                        _ => None,
                    },
                    _ => None,
                });
                self.callout_body(
                    icon,
                    &text.plain,
                    background_color.as_deref(),
                    node,
                    first_heading,
                    width,
                )
            }
            BlockContent::Table(table) => self.table_body(
                table,
                width,
                self.focused_table_block == Some(node.id.as_str()),
            ),
            BlockContent::Attachment {
                name,
                size,
                mime_type,
                source_id,
                caption,
                embed,
            } => self.attachment_body(
                &node.id,
                name,
                *size,
                mime_type,
                source_id,
                caption,
                *embed,
                node.props
                    .get("prop:style")
                    .and_then(|v| v.as_str())
                    .filter(|_| self.has_canvas_frame(node)),
                width,
            ),
            BlockContent::EmbedLinkedDoc {
                page_id,
                style,
                caption,
            } => self.embed_linked_doc_body(
                node,
                page_id,
                (self.has_canvas_frame(node) || matches!(style.as_str(), "list" | "vertical"))
                    .then_some(style.as_str()),
                caption,
                width,
            ),
            BlockContent::EmbedSyncedDoc { page_id, caption } => {
                self.embed_synced_doc_body(&node.id, page_id, caption, width)
            }
            BlockContent::SurfaceRef {
                reference,
                ref_flavour,
                caption,
            } => self.surface_ref_body(&node.id, reference, ref_flavour, caption, width),
            BlockContent::ExternalEmbed {
                kind,
                url,
                title,
                description,
                html,
                caption,
            } => {
                let effective = self.effective_embed_state(&node.id);
                self.external_embed_body(
                    &node.id,
                    *kind,
                    url,
                    title.as_deref(),
                    description.as_deref(),
                    html.as_deref(),
                    caption,
                    effective,
                    width,
                )
            }
            BlockContent::Database(db) => {
                self.database_body(&node.id, db, &node.children, width, phone_calendar_can_add)
            }
            _ => self.unknown_body(&node.flavour, &node.id, width),
        }
    }
}
