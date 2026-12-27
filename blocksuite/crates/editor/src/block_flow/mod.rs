//! World-space page flow.
//!
//! [`BlockFlow`] lays a [`PageSnapshot`] out in document coordinates: the origin is the
//! top-left corner of the page column and `y` grows down the document, independent of the
//! window and of scrolling. A [`PageViewport`] then maps that world space onto the screen
//! (`screen = viewport origin + world - scroll`), and only the blocks intersecting the
//! viewport become elements.
//!
//! Block metrics follow BlockSuite's page styles as recorded in `tokens/style-oracle.json`:
//! sibling margins collapse the way CSS block margins do, list prefixes sit on the first
//! line, and nested children indent by [`CHILD_INDENT`]. Paragraph and list text is laid
//! out and painted by [`RichParagraph`]; single-style labels use the plain [`InlineLayout`].

mod attachment_block;
mod audio_player;
mod blocks;
mod body;
mod bookmark_block;
mod code_preview;
mod collapse;
mod display_sig;
mod embed_blocks;
mod image_relayout;
mod inline;
mod layout;
#[cfg(not(target_arch = "wasm32"))]
mod native_fonts;
#[cfg(not(target_arch = "wasm32"))]
mod native_pdf_provider;
#[cfg(not(target_arch = "wasm32"))]
mod native_providers;
mod page_paint;
mod pdf_preview;
mod presence_shift;
mod preview;
mod rich_blocks;
mod surface_ref;
mod table_block;
mod typography;
mod viewport;

pub use typography::{
    EDITOR_FONT_SIZE_DEFAULT, EDITOR_FONT_SIZE_MAX, EDITOR_FONT_SIZE_MIN, EditorFontStyle,
    EditorTypography,
};

pub use attachment_block::format_attachment_byte_size;
pub use audio_player::{
    AUDIO_CARD_HEIGHT, AUDIO_END_SNAP_SECS, AUDIO_PLAYBACK_RATES, AUDIO_WAVEFORM_PAD_X,
    AttachmentAudioControls, AudioMetadata, AudioPlayState, AudioPlaybackHost, AudioPlaybackKey,
    AudioPlaybackPaint, AudioPlaybackSnapshot, AudioProbeResult, AudioProbeViewState,
    AudioResourceKey, AudioWakeupSubscription, FailedDescriptionLayout, audio_playback_host,
    display_audio_position, fast_blob_content_hash, format_audio_time, format_playback_rate,
    has_audio_playback_host, notify_audio_wakeup, register_audio_playback_host, resample_waveform,
    subscribe_audio_wakeup,
};
pub use body::{
    AttachmentControls, AttachmentPdfControls, BlockBody, BodyArgs, EmbedCardState, EquationDraft,
    FlowBlock, FlowInput, FlowKind, FlowLayout, FlowLookup, FlowStats, FlowText, FlowTextLayout,
    FormFactor, TableCellHit, TableCells, paint_chevron,
};
pub use code_preview::{
    CodePreviewKind, CodePreviewProvider, CodePreviewResult, CodePreviewSlot,
    PreviewWakeupSubscription, bump_code_preview_revision, code_preview_revision,
    code_preview_supported, has_code_preview_provider, has_math_preview_provider,
    has_pdf_page_provider, notify_preview_wakeup, query_code_preview_provider,
    register_code_preview_provider, subscribe_preview_wakeup,
};
pub use display_sig::{
    SurfaceRefDocDependencies, block_drawn_link_snapshot, collect_image_affected_blocks,
    surface_ref_doc_dependencies,
};
pub use embed_blocks::civil_from_days;
#[cfg(not(target_family = "wasm"))]
pub use inline::decode_image;
pub use inline::{
    ImageHeader, ImageHeaderProbe, ImageSlot, InlineAlign, InlineBaseline, InlineLayout,
    InlineStyle, decode_image_async, image_slot_fingerprint, layout_inline, probe_image_header,
    probe_image_header_status,
};
pub use layout::BlockFlow;

/// One top-level page note structural edit eligible for incremental layout splicing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowStructuralSplice<'a> {
    /// `edited_id` at `slot` was split, inserting `new_id` at `slot + 1` under `parent_id`.
    Split {
        parent_id: &'a str,
        slot: usize,
        edited_id: &'a str,
        new_id: &'a str,
    },
    /// `removed_id` was merged into `target_id` at `slot` under `parent_id`.
    Merge {
        parent_id: &'a str,
        slot: usize,
        target_id: &'a str,
        removed_id: &'a str,
    },
    /// Contiguous `removed_ids` were deleted under `parent_id`.
    /// When `edited_id` is `Some(id)` and `edited_after` is `false`, `id` stays at `slot` and
    /// `removed_ids` followed it.
    /// When `edited_id` is `Some(id)` and `edited_after` is `true`, `removed_ids` started at
    /// `slot` and `id` followed `removed_ids` (shifting to `slot` after removal).
    /// When `edited_id` is `None`, `removed_ids` started at `slot`.
    DeleteRange {
        parent_id: &'a str,
        slot: usize,
        edited_id: Option<&'a str>,
        removed_ids: &'a [String],
        edited_after: bool,
    },
    /// Move `block_id` between the end of `inner_id` and the slot after it in the note.
    Reparent {
        note_id: &'a str,
        inner_id: &'a str,
        block_id: &'a str,
        inner_slot: usize,
        indented: bool,
    },
    /// Insert blocks at `slot` before the anchor, or at `slot + 1` after the anchor.
    /// In both cases, `slot` is the anchor's index before the edit.
    InsertBatch {
        parent_id: &'a str,
        slot: usize,
        anchor_id: &'a str,
        inserted_ids: &'a [String],
        before: bool,
    },
    /// The paragraph at `slot` under `parent_id` changed type.
    ParagraphKind {
        parent_id: &'a str,
        slot: usize,
        block_id: &'a str,
    },
    /// One top-level leaf block moved from `old_slot` to `new_slot` under `parent_id`.
    Reorder {
        parent_id: &'a str,
        old_slot: usize,
        new_slot: usize,
    },
}
#[cfg(not(target_arch = "wasm32"))]
pub use native_pdf_provider::{
    clear_native_pdf_scope, clear_staged_native_pdf_previews_for_source, flush_native_pdf_previews,
    native_pdf_completed_renders, native_pdf_is_idle, native_pdf_staged_bytes,
    native_pdf_staged_bytes_for_scope, prune_native_pdf_jobs_to_exact_keys,
    prune_unstarted_native_pdf_jobs_for_source, register_native_pdf_scope,
    retain_staged_native_pdf_previews_for_source,
};
#[cfg(not(target_arch = "wasm32"))]
pub use native_providers::{
    ensure_native_preview_providers_installed, flush_native_code_previews,
    restore_native_pdf_page_provider,
};
pub use page_paint::{BlockPaint, CodeScroll, PagePaint, ScrolledCode};
pub use presence_shift::{PreeditPresenceShift, PreeditRangeEdge};
pub use preview::{
    EmbeddedPdfDocument, MAX_SINGLE_PDF_PAGE_RGBA_BYTES, MathPreviewProvider, MathRenderResult,
    MathRenderSlot, PdfAsyncPageResult, PdfPageCount, PdfPageProvider, PdfParseResult,
    PdfPreviewPage, PdfStagingMailbox, bump_latex_formula_revision, bump_preview_revision,
    can_render_pdf_pages, clamp_pdf_raster_scale, document_preview_revision,
    downsample_rgba_2x_until_cap, fast_pdf_content_hash, hsla_to_css_hex, latex_formula_revision,
    node_has_math, parse_pdf_document, parse_pdf_document_arc, parse_pdf_document_scoped,
    parse_pdf_renderer, preview_revision, register_math_preview_provider,
    register_pdf_page_provider, render_math_cached, render_pdf_page, request_pdf_page_for_ui,
    rgba_pixels_to_render_image, snapshot_has_math,
};
pub use rich_blocks::{ContainerTextStyle, TextPreedit};
pub use surface_ref::surface_ref_target_bounds;
pub use viewport::{
    PAGE_SURFACE_ID, PageViewport, PresenceMark, RemotePoint, RemotePresence, RemoteSelection,
    page_elements,
};

pub(crate) use inline::truncate_to_width;
use inline::{
    InlinePiece, Prim, ScaledEdgelessTextPrim, ScaledNotePrim, baseline_in_line, paint_quad, shape,
};
use layout::FlowPass;

use blocksuite_playground_doc::schema::ParagraphType;
use ui::{Bounds, Pixels, Point, point, px, size};

use crate::theme::TYPOGRAPHY;

/// `--affine-editor-width`: maximum width of the page container.
pub const EDITOR_WIDTH: f32 = TYPOGRAPHY.editor_width_px;
/// Side padding of the page container on regular viewports.
pub const SIDE_PADDING: f32 = 96.0;
/// Side padding of the page container when `pageWidth = "fullWidth"` (matching Web `72px`).
pub const FULL_WIDTH_SIDE_PADDING: f32 = 72.0;
/// Side padding of the page container on viewports up to [`NARROW_VIEWPORT`] wide.
pub const SIDE_PADDING_NARROW: f32 = 24.0;
/// Viewport width at or below which the narrow side padding applies.
pub const NARROW_VIEWPORT: f32 = 640.0;
/// Vertical padding above and below the page title.
pub const TITLE_PADDING_Y: f32 = 38.0;
/// Padding below the last block of the page.
pub const BOTTOM_PADDING: f32 = 96.0;
/// Left indent of a block's children.
pub const CHILD_INDENT: f32 = 24.0;
/// Width reserved for a list prefix; the list text starts here.
pub const LIST_PREFIX_WIDTH: f32 = 24.0;
/// Vertical margin of paragraph and list blocks.
pub const TEXT_BLOCK_MARGIN: f32 = 10.0;
/// Vertical margin of code, image, bookmark and card blocks.
pub const CARD_BLOCK_MARGIN: f32 = 18.0;
/// Height of a horizontal bookmark card.
pub const BOOKMARK_HEIGHT: f32 = 116.0;

/// `EMBED_CARD_WIDTH.vertical` × `EMBED_CARD_HEIGHT.vertical`.
pub const EMBED_CARD_VERTICAL: (f32, f32) = (364.0, 390.0);
/// `EMBED_CARD_WIDTH.syncedDoc` × `EMBED_CARD_HEIGHT.syncedDoc`.
pub const EMBED_CARD_SYNCED_DOC: (f32, f32) = (800.0, 455.0);

/// Canvas size `(width, height)` of an embed card by its `prop:style`, as BlockSuite's
/// `EMBED_CARD_WIDTH` / `EMBED_CARD_HEIGHT` define it.
pub fn embed_card_size(style: &str) -> Option<(f32, f32)> {
    Some(match style {
        "horizontal" => (752.0, BOOKMARK_HEIGHT),
        "list" => (752.0, 46.0),
        "horizontalThin" => (752.0, 80.0),
        "vertical" => EMBED_CARD_VERTICAL,
        "cube" => (170.0, 114.0),
        "cubeThick" => (170.0, 132.0),
        "video" | "figma" | "html" => (752.0, 544.0),
        "syncedDoc" => EMBED_CARD_SYNCED_DOC,
        _ => return None,
    })
}
/// Gap between a captioned block's content and its caption slot.
pub const CAPTION_GAP: f32 = 4.0;
/// Height of the divider block container.
pub const DIVIDER_HEIGHT: f32 = 36.0;
/// Vertical and horizontal padding of the code block container.
pub const CODE_PADDING: (f32, f32) = (32.0, 20.0);
/// Corner radius of the code block container.
pub const CODE_RADIUS: f32 = 10.0;
/// Width of the code line-number column, including its gap to the code.
pub const CODE_GUTTER: f32 = 32.0;

/// Default visibility of code block line numbers: on for Desktop, off for Phone and Tablet.
pub const fn code_line_number_default(form_factor: FormFactor) -> bool {
    matches!(form_factor, FormFactor::Desktop)
}

/// Effective default visibility of code block line numbers, honoring an explicit host setting
/// before falling back to [`code_line_number_default`].
pub const fn resolve_code_line_number_default(
    default_override: Option<bool>,
    form_factor: FormFactor,
) -> bool {
    match default_override {
        Some(show) => show,
        None => code_line_number_default(form_factor),
    }
}

/// Vertical and horizontal padding `(pad_y, pad_x)` of a code block for `form_factor`.
pub const fn code_padding_for_form_factor(form_factor: FormFactor) -> (f32, f32) {
    match form_factor {
        FormFactor::Desktop => CODE_PADDING,
        FormFactor::Phone | FormFactor::Tablet => (12.0, 12.0),
    }
}

/// Transient in-place caption editing state for a single captioned block.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CaptionDraft {
    pub block_id: String,
    pub text: String,
}

/// Laid-out caption slot at the bottom of a captioned block, relative to the block.
#[derive(Clone)]
pub struct CaptionSlot {
    pub rect: FlowRect,
    pub text_origin: (f32, f32),
    pub layout: std::rc::Rc<InlineLayout>,
    pub is_placeholder: bool,
}

impl CaptionSlot {
    /// Hit-test block-local `(x, y)` against this caption slot's laid-out text.
    pub fn hit_text(
        &self,
        local_x: f32,
        local_y: f32,
        plain: &str,
    ) -> crate::rich_text::CaretPosition {
        if self.is_placeholder || plain.is_empty() {
            return crate::rich_text::CaretPosition {
                utf16_offset: 0,
                affinity: crate::rich_text::WrapAffinity::Downstream,
            };
        }
        let x = local_x - self.text_origin.0;
        let y = local_y - self.text_origin.1;
        let p = &self.layout;
        let line =
            ((y / p.line_height).floor().max(0.0) as usize).min(p.line_count.saturating_sub(1));
        let index = crate::rich_text::TextBiIndex::new(plain);
        let mut offset = 0;
        let mut best = (usize::MAX, f32::MAX, 0);
        loop {
            let (at, row) = p.caret(offset as usize);
            let distance = (line.abs_diff(row), (at - x).abs(), offset);
            if distance < best {
                best = distance;
            }
            if offset == index.utf16_len() {
                break;
            }
            offset = index.next_grapheme_utf16(offset);
        }
        crate::rich_text::CaretPosition {
            utf16_offset: best.2,
            affinity: crate::rich_text::WrapAffinity::Downstream,
        }
    }
}

pub(super) const COLLAPSED_MARKER_SIZE: f32 = 16.0;

/// Box of a heading's collapse marker in the gutter left of the heading, on its first
/// line of `line_height`, relative to the heading block.
pub fn heading_marker_rect(line_height: f32) -> FlowRect {
    FlowRect::new(
        -COLLAPSED_MARKER_SIZE - 4.0,
        ((line_height - COLLAPSED_MARKER_SIZE) / 2.0).floor(),
        COLLAPSED_MARKER_SIZE,
        COLLAPSED_MARKER_SIZE,
    )
}

/// Box of a heading's collapse marker placed in the logical inline-start gutter.
pub fn heading_marker_rect_for_direction(
    line_height: f32,
    block_width: f32,
    direction: ui::Direction,
) -> FlowRect {
    let rect = heading_marker_rect(line_height);
    match direction {
        ui::Direction::Ltr => rect,
        ui::Direction::Rtl => FlowRect::new(block_width + 4.0, rect.y, rect.w, rect.h),
    }
}

/// Mirrors a local `x` coordinate within `container_width` when `direction` is RTL.
pub(super) fn mirror_x_in_width(
    x: f32,
    item_width: f32,
    container_width: f32,
    direction: ui::Direction,
) -> f32 {
    match direction {
        ui::Direction::Ltr => x,
        ui::Direction::Rtl => container_width - x - item_width,
    }
}
pub(super) const PRESENCE_LABEL_HEIGHT: f32 = 18.0;

/// Typography and vertical margins of a text block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSpec {
    pub font_size: f32,
    pub font_weight: f32,
    pub line_height: f32,
    /// Distance from the top of a line to the alphabetic baseline, as the browser places it.
    pub baseline: f32,
    /// Tracking in pixels (`letter-spacing`).
    pub letter_spacing: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
}

/// Page title typography (`.doc-title-container`).
pub const TITLE_SPEC: TextSpec = TextSpec {
    font_size: 40.0,
    font_weight: 700.0,
    line_height: 50.0,
    baseline: 40.0,
    letter_spacing: 0.0,
    margin_top: TITLE_PADDING_Y,
    margin_bottom: TITLE_PADDING_Y,
};

/// Mobile narrow page title typography (`mobile-detail-page.css.ts` `@container viewport (width <= 640px)`).
pub const MOBILE_NARROW_TITLE_SPEC: TextSpec = TextSpec {
    font_size: TYPOGRAPHY.font_h1_px,
    font_weight: 700.0,
    line_height: 38.0,
    baseline: 30.0,
    letter_spacing: 0.0,
    margin_top: 10.0,
    margin_bottom: 10.0,
};

/// Mobile wide page title typography (`mobile-detail-page.css.ts` `fontSize: cssVar('fontH1')`).
pub const MOBILE_WIDE_TITLE_SPEC: TextSpec = TextSpec {
    font_size: TYPOGRAPHY.font_h1_px,
    font_weight: 700.0,
    line_height: 50.0,
    baseline: 35.0,
    letter_spacing: 0.0,
    margin_top: TITLE_PADDING_Y,
    margin_bottom: TITLE_PADDING_Y,
};

/// Resolve page title typography for the active form factor and viewport width.
pub const fn title_spec(form_factor: FormFactor, viewport_width: f32) -> TextSpec {
    match form_factor {
        FormFactor::Desktop => TITLE_SPEC,
        FormFactor::Phone | FormFactor::Tablet => {
            if viewport_width <= NARROW_VIEWPORT {
                MOBILE_NARROW_TITLE_SPEC
            } else {
                MOBILE_WIDE_TITLE_SPEC
            }
        }
    }
}

/// Typography of an `affine:paragraph` by type. Margins are the block's effective margins:
/// the 10px block container margin collapsed with the heading wrapper's own margin.
pub fn paragraph_spec(kind: ParagraphType) -> TextSpec {
    // (font size, weight, line height, baseline, letter spacing, wrapper margin top)
    let (font_size, font_weight, line_height, baseline, letter_spacing, margin_top) = match kind {
        ParagraphType::Text => (
            TYPOGRAPHY.font_base_px,
            400.0,
            TYPOGRAPHY.line_height_base_px,
            17.0,
            0.0,
            0.0,
        ),
        ParagraphType::H1 => (TYPOGRAPHY.font_h1_px, 700.0, 36.0, 29.0, -0.56, 18.0),
        ParagraphType::H2 => (TYPOGRAPHY.font_h2_px, 600.0, 36.0, 28.0, -0.52, 14.0),
        ParagraphType::H3 => (TYPOGRAPHY.font_h3_px, 600.0, 32.0, 25.0, -0.48, 12.0),
        ParagraphType::H4 => (TYPOGRAPHY.font_h4_px, 600.0, 30.0, 24.0, -0.33, 12.0),
        ParagraphType::H5 => (TYPOGRAPHY.font_h5_px, 600.0, 28.0, 21.0, -0.30, 12.0),
        ParagraphType::H6 => (TYPOGRAPHY.font_h6_px, 600.0, 26.0, 20.0, -0.27, 12.0),
        ParagraphType::Quote => (
            TYPOGRAPHY.font_base_px,
            400.0,
            26.0,
            19.0,
            0.0,
            TYPOGRAPHY.paragraph_space_px,
        ),
    };
    TextSpec {
        font_size,
        font_weight,
        line_height,
        baseline,
        letter_spacing,
        margin_top: margin_top.max(TEXT_BLOCK_MARGIN),
        margin_bottom: TEXT_BLOCK_MARGIN,
    }
}

/// Padding (`left`, `top`, `bottom`) of a quote paragraph around its text.
pub const QUOTE_PADDING: (f32, f32, f32) = (17.0, 10.0, 10.0);
/// Width of the quote accent bar.
pub const QUOTE_BAR_WIDTH: f32 = 2.0;

/// Ordered-list prefix for a 1-based `index` at list nesting `depth`: numbers, then
/// letters, then roman numerals, repeating every three levels.
pub fn number_prefix(index: u32, depth: usize) -> String {
    let index = index.max(1);
    let body = match depth % 3 {
        0 => index.to_string(),
        1 => {
            let mut n = i64::from(index) - 1;
            let mut letters = Vec::new();
            while n >= 0 {
                letters.push(b'a' + (n % 26) as u8);
                n = n / 26 - 1;
            }
            letters.reverse();
            String::from_utf8(letters).unwrap_or_default()
        }
        _ => {
            const ROMAN: [(u32, &str); 13] = [
                (1000, "M"),
                (900, "CM"),
                (500, "D"),
                (400, "CD"),
                (100, "C"),
                (90, "XC"),
                (50, "L"),
                (40, "XL"),
                (10, "X"),
                (9, "IX"),
                (5, "V"),
                (4, "IV"),
                (1, "I"),
            ];
            let mut rest = index;
            let mut roman = String::new();
            for (value, symbol) in ROMAN {
                while rest >= value {
                    roman.push_str(symbol);
                    rest -= value;
                }
            }
            roman
        }
    };
    format!("{body}.")
}

/// Horizontal placement of the page container and its content column in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageGeometry {
    pub viewport_width: f32,
    pub side_padding: f32,
    /// Screen x of the content column's left edge.
    pub column_x: f32,
    /// Width of the content column (the world-space width of the flow).
    pub column_width: f32,
}

/// Resolve the page container for a viewport width: at most [`EDITOR_WIDTH`] wide when
/// `full_width` is `false`, or full viewport width with [`FULL_WIDTH_SIDE_PADDING`] when `true`.
pub fn page_geometry_with_full_width(viewport_width: f32, full_width: bool) -> PageGeometry {
    let viewport_width = viewport_width.max(0.0).floor();
    let (container_width, side_padding) = if full_width {
        let pad = if viewport_width <= NARROW_VIEWPORT {
            SIDE_PADDING_NARROW
        } else {
            FULL_WIDTH_SIDE_PADDING
        };
        (viewport_width, pad)
    } else {
        let pad = if viewport_width <= NARROW_VIEWPORT {
            SIDE_PADDING_NARROW
        } else {
            SIDE_PADDING
        };
        (viewport_width.min(EDITOR_WIDTH), pad)
    };
    let column_width = (container_width - 2.0 * side_padding).max(0.0);
    let container_x = ((viewport_width - container_width) / 2.0).floor();
    PageGeometry {
        viewport_width,
        side_padding,
        column_x: container_x + side_padding,
        column_width,
    }
}

/// Resolve the page container for a viewport width: at most [`EDITOR_WIDTH`] wide,
/// centered, with side padding that narrows on small viewports.
pub fn page_geometry(viewport_width: f32) -> PageGeometry {
    page_geometry_with_full_width(viewport_width, false)
}

/// Axis-aligned rectangle in flow units (logical pixels).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlowRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl FlowRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Whether the point lies inside the rectangle (right and bottom edges excluded).
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// The rectangle moved by `(dx, dy)`.
    pub fn translated(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    /// The rectangle as pixel bounds relative to `origin`.
    pub fn bounds(&self, origin: Point<Pixels>) -> Bounds<Pixels> {
        Bounds::new(
            point(origin.x + px(self.x), origin.y + px(self.y)),
            size(px(self.w), px(self.h)),
        )
    }
}

pub(super) fn node_has_gutter_chevron(
    kind: FlowKind,
    node: &blocksuite_playground_doc::read::BlockNode,
    next_sibling: Option<&blocksuite_playground_doc::read::BlockNode>,
) -> bool {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{ListType, ParagraphType},
    };
    if let Some(level) = node.heading_level() {
        let collapsed = matches!(
            node.content,
            BlockContent::Paragraph {
                collapsed: true,
                ..
            }
        );
        return collapsed
            || !node.children.is_empty()
            || next_sibling.is_some_and(|next| next.heading_level().is_none_or(|n| n > level));
    }
    if matches!(
        kind,
        FlowKind::Paragraph(ParagraphType::Text | ParagraphType::Quote)
    ) {
        // Release the 24px gutter slot whenever a non-heading Paragraph/Quote has no children.
        return !node.children.is_empty();
    }
    let supports_fold = matches!(
        kind,
        FlowKind::List(ListType::Bulleted | ListType::Numbered | ListType::Todo)
    );
    supports_fold
        && (!node.children.is_empty()
            || matches!(
                node.content,
                BlockContent::List {
                    collapsed: true,
                    ..
                }
            ))
}

/// Report whether any visible direct child of a callout shows a gutter disclosure chevron.
/// When true, the callout reserves `CALLOUT_CHEVRON_GUTTER` between its icon and children.
pub(super) fn callout_has_child_gutter_chevron(
    children: &[blocksuite_playground_doc::read::BlockNode],
) -> bool {
    let mut visible = children
        .iter()
        .filter(|child| !child.is_edgeless_only())
        .peekable();
    while let Some(child) = visible.next() {
        let kind = match &child.content {
            blocksuite_playground_doc::read::BlockContent::Paragraph { kind, .. } => {
                FlowKind::Paragraph(*kind)
            }
            blocksuite_playground_doc::read::BlockContent::List { kind, .. } => {
                FlowKind::List(*kind)
            }
            _ => continue,
        };
        if node_has_gutter_chevron(kind, child, visible.peek().copied()) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{bookmark_block::host_name, inline::inline_segments, *};

    #[test]
    fn number_prefix_cycles_numbers_letters_and_roman_numerals() {
        assert_eq!(number_prefix(1, 0), "1.");
        assert_eq!(number_prefix(12, 0), "12.");
        assert_eq!(number_prefix(1, 1), "a.");
        assert_eq!(number_prefix(26, 1), "z.");
        assert_eq!(number_prefix(27, 1), "aa.");
        assert_eq!(number_prefix(1, 2), "I.");
        assert_eq!(number_prefix(4, 2), "IV.");
        assert_eq!(number_prefix(14, 2), "XIV.");
        assert_eq!(number_prefix(3, 3), "3.");
        assert_eq!(number_prefix(0, 0), "1.");
    }

    #[test]
    fn title_spec_aligns_mobile_without_changing_desktop() {
        for width in [390.0, 640.0, 1280.0] {
            let desktop = title_spec(FormFactor::Desktop, width);
            assert_eq!(desktop, TITLE_SPEC);
            assert_eq!(desktop.font_size, 40.0);
            assert_eq!(desktop.line_height, 50.0);
            assert_eq!(desktop.margin_top, 38.0);
            assert_eq!(desktop.margin_bottom, 38.0);
        }

        for (ff, width) in [
            (FormFactor::Phone, 390.0),
            (FormFactor::Phone, 640.0),
            (FormFactor::Tablet, 640.0),
        ] {
            let spec = title_spec(ff, width);
            assert_eq!(spec, MOBILE_NARROW_TITLE_SPEC, "{ff:?} {width}");
            assert_eq!(spec.font_size, 28.0);
            assert_eq!(spec.font_weight, 700.0);
            assert_eq!(spec.line_height, 38.0);
            assert_eq!(spec.margin_top, 10.0);
            assert_eq!(spec.margin_bottom, 10.0);
        }

        for (ff, width) in [(FormFactor::Phone, 641.0), (FormFactor::Tablet, 768.0)] {
            let spec = title_spec(ff, width);
            assert_eq!(spec, MOBILE_WIDE_TITLE_SPEC, "{ff:?} {width}");
            assert_eq!(spec.font_size, 28.0);
            assert_eq!(spec.line_height, 50.0);
            assert_eq!(spec.margin_top, 38.0);
            assert_eq!(spec.margin_bottom, 38.0);
        }
    }

    #[test]
    fn page_geometry_centers_the_column_and_narrows_on_small_viewports() {
        let wide = page_geometry(1280.0);
        assert_eq!(wide.column_width, 752.0);
        assert_eq!(wide.column_x, 264.0);
        assert_eq!(wide.side_padding, SIDE_PADDING);

        // Between the narrow breakpoint and the editor width the column fills the viewport.
        let medium = page_geometry(800.0);
        assert_eq!(medium.column_x, SIDE_PADDING);
        assert_eq!(medium.column_width, 800.0 - 2.0 * SIDE_PADDING);

        for width in [640.0, 390.0, 320.0] {
            let narrow = page_geometry(width);
            assert_eq!(narrow.side_padding, SIDE_PADDING_NARROW);
            assert_eq!(narrow.column_x, SIDE_PADDING_NARROW);
            assert_eq!(narrow.column_width, width - 2.0 * SIDE_PADDING_NARROW);
            assert!(narrow.column_x + narrow.column_width <= width);
        }
        assert_eq!(page_geometry(0.0).column_width, 0.0);
    }

    #[test]
    fn inline_segments_keep_trailing_whitespace_and_hard_breaks() {
        assert_eq!(
            inline_segments("two  words\nnext"),
            vec![Some("two  "), Some("words"), None, Some("next")]
        );
        assert_eq!(inline_segments(""), Vec::<Option<&str>>::new());
        assert_eq!(inline_segments("a\n"), vec![Some("a"), None]);
        assert_eq!(inline_segments(" lead"), vec![Some(" "), Some("lead")]);
    }

    #[test]
    fn host_name_strips_scheme_credentials_port_and_path() {
        assert_eq!(host_name("https://affine.pro/blog?x=1"), "affine.pro");
        assert_eq!(
            host_name("http://user:pw@example.com:8080/a"),
            "example.com"
        );
        assert_eq!(host_name("example.org"), "example.org");
        assert_eq!(host_name(""), "");
    }

    #[test]
    fn block_flow_mirrors_prefixes_quote_heading_marker_and_child_indent_in_rtl() {
        use std::collections::{BTreeMap, HashMap};

        use blocksuite_playground_doc::{
            read::{BlockContent, BlockNode, PageSnapshot, RichText},
            schema::{ListType, ParagraphType},
        };
        use ui::{
            AppContext, Application, Direction, HeadlessPlatform, LayoutDirection, WindowOptions,
        };

        let plain = |s: &str| RichText {
            plain: s.to_string(),
            delta: vec![y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(s.to_string()),
                format: None,
            }],
        };

        let make_node =
            |id: &str, flavour: &str, content: BlockContent, children: Vec<BlockNode>| BlockNode {
                id: id.to_string(),
                flavour: flavour.to_string(),
                version: None,
                content,
                props: BTreeMap::new(),
                children,
            };

        let child_para = make_node(
            "child-para",
            "affine:paragraph",
            BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: plain("Nested"),
                collapsed: false,
                text_align: None,
            },
            vec![],
        );

        let note = make_node(
            "note-1",
            "affine:note",
            BlockContent::Note {
                xywh: String::new(),
                background: serde_json::Value::String(String::new()),
                hidden: false,
                display_mode: blocksuite_playground_doc::read::NoteDisplayMode::Both,
            },
            vec![
                make_node(
                    "quote-1",
                    "affine:paragraph",
                    BlockContent::Paragraph {
                        kind: ParagraphType::Quote,
                        text: plain("Quoted text"),
                        collapsed: false,
                        text_align: None,
                    },
                    vec![],
                ),
                make_node(
                    "bullet-1",
                    "affine:list",
                    BlockContent::List {
                        kind: ListType::Bulleted,
                        checked: false,
                        collapsed: false,
                        text: plain("Bullet item"),
                        order: None,
                        numbered_index: None,
                        text_align: None,
                    },
                    vec![child_para],
                ),
                make_node(
                    "numbered-1",
                    "affine:list",
                    BlockContent::List {
                        kind: ListType::Numbered,
                        checked: false,
                        collapsed: false,
                        text: plain("Numbered item"),
                        order: Some(1),
                        numbered_index: Some(1),
                        text_align: None,
                    },
                    vec![],
                ),
                make_node(
                    "todo-1",
                    "affine:list",
                    BlockContent::List {
                        kind: ListType::Todo,
                        checked: true,
                        collapsed: false,
                        text: plain("Todo item"),
                        order: None,
                        numbered_index: None,
                        text_align: None,
                    },
                    vec![],
                ),
                make_node(
                    "toggle-1",
                    "affine:list",
                    BlockContent::List {
                        kind: ListType::Toggle,
                        checked: false,
                        collapsed: true,
                        text: plain("Toggle item"),
                        order: None,
                        numbered_index: None,
                        text_align: None,
                    },
                    vec![make_node(
                        "toggle-child",
                        "affine:paragraph",
                        BlockContent::Paragraph {
                            kind: ParagraphType::Text,
                            text: plain("Hidden"),
                            collapsed: false,
                            text_align: None,
                        },
                        vec![],
                    )],
                ),
                make_node(
                    "heading-1",
                    "affine:paragraph",
                    BlockContent::Paragraph {
                        kind: ParagraphType::H2,
                        text: plain("Collapsed heading"),
                        collapsed: true,
                        text_align: None,
                    },
                    vec![],
                ),
            ],
        );

        let snapshot = PageSnapshot {
            doc_id: "doc:rtl-test".to_string(),
            surface_ref_registration: Default::default(),
            root: Some(make_node(
                "page-1",
                "affine:page",
                BlockContent::Page {
                    title: plain("RTL Symmetry"),
                },
                vec![note],
            )),
            detached: vec![],
            lookup: Default::default(),
        };

        let page_width = 600.0;
        let titles = BTreeMap::new();
        let images = HashMap::new();
        let ltr_input = FlowInput {
            typography: Default::default(),
            snapshot: &snapshot,
            width: page_width,
            theme: crate::theme::PlaygroundTheme::Light,
            page_titles: &titles,
            images: &images,
            pdf_previews: None,
            doc_directory: None,
            equation_draft: None,
            env_rev: 0,
            direction: Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Desktop,
            default_code_line_numbers: None,
            utc_offset_minutes: 0,
            utc_offset_at: None,
        };
        let rtl_input = FlowInput {
            typography: Default::default(),
            direction: Direction::Rtl,
            locale: ui_i18n::Locale::En,
            ..ltr_input
        };

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");

        let (ltr, rtl, rtl_window_explicit_ltr) = app.update(|cx| {
            win.update(cx, |_, window, _| {
                let mut flow = BlockFlow::new();
                let ltr = flow.layout(&ltr_input, window);
                let rtl = flow.layout(&rtl_input, window);
                let rtl_window_explicit_ltr = window
                    .with_layout_direction(LayoutDirection::Rtl, |window| {
                        flow.layout(&ltr_input, window)
                    });
                (ltr, rtl, rtl_window_explicit_ltr)
            })
            .expect("layout")
        });

        // 0. Explicit Direction::Ltr overrides an RTL root window byte-for-byte.
        assert_eq!(rtl_window_explicit_ltr.direction, Direction::Ltr);
        let coords = |layout: &FlowLayout| -> Vec<(String, f32, f32, f32, f32)> {
            layout
                .blocks
                .iter()
                .map(|b| (b.block_id.clone(), b.x, b.y, b.body.width, b.body.height))
                .collect()
        };
        assert_eq!(coords(&rtl_window_explicit_ltr), coords(&ltr));

        // 1. Child 24px indent mirrors from left edge (LTR) to right edge (RTL).
        let child_ltr = ltr.block("child-para").expect("child ltr");
        let child_rtl = rtl.block("child-para").expect("child rtl");
        assert_eq!(child_ltr.x, CHILD_INDENT);
        assert_eq!(child_rtl.x, 0.0);
        assert_eq!(child_ltr.body.width, page_width - CHILD_INDENT);
        assert_eq!(child_rtl.body.width, page_width - CHILD_INDENT);
        assert_eq!(child_rtl.x + child_rtl.body.width, page_width - child_ltr.x);

        // 2. Quote accent bar and text mirror horizontally.
        let quote_ltr = ltr.block("quote-1").expect("quote ltr");
        let quote_rtl = rtl.block("quote-1").expect("quote rtl");
        let bar_ltr = match quote_ltr.body.prims[0] {
            Prim::Quad { rect, .. } => rect,
            _ => panic!("expected quote bar quad"),
        };
        let bar_rtl = match quote_rtl.body.prims[0] {
            Prim::Quad { rect, .. } => rect,
            _ => panic!("expected quote bar quad"),
        };
        assert_eq!(bar_ltr.x, 0.0);
        assert_eq!(bar_rtl.x, quote_rtl.body.width - QUOTE_BAR_WIDTH);
        assert_eq!(quote_ltr.body.text.as_ref().unwrap().x, QUOTE_PADDING.0);
        assert_eq!(quote_rtl.body.text.as_ref().unwrap().x, 0.0);

        // 3. Collapsed heading chevron sits in the right gutter under RTL.
        let heading_ltr = heading_marker_rect_for_direction(36.0, page_width, Direction::Ltr);
        let heading_rtl = heading_marker_rect_for_direction(36.0, page_width, Direction::Rtl);
        assert!(heading_ltr.x < 0.0);
        assert_eq!(heading_rtl.x, page_width + 4.0);

        // 4. All four list prefix types mirror horizontally across block width.
        for id in ["bullet-1", "numbered-1", "todo-1", "toggle-1"] {
            let b_ltr = ltr.block(id).expect("list ltr");
            let b_rtl = rtl.block(id).expect("list rtl");
            let p_ltr = b_ltr.body.prefix.expect("prefix ltr");
            let p_rtl = b_rtl.body.prefix.expect("prefix rtl");
            assert!(
                (p_rtl.x - (b_rtl.body.width - p_ltr.x - p_ltr.w)).abs() < 0.01,
                "list {id} prefix not mirrored: ltr={p_ltr:?} rtl={p_rtl:?}"
            );
            assert!(b_ltr.body.text.as_ref().unwrap().x >= LIST_PREFIX_WIDTH);
            assert_eq!(b_rtl.body.text.as_ref().unwrap().x, 0.0);
        }
    }

    #[test]
    fn full_width_page_geometry_and_multiline_embed_card_sanitize_newlines() {
        let normal = page_geometry_with_full_width(1280.0, false);
        assert_eq!(normal.column_width, 752.0);
        let full = page_geometry_with_full_width(1280.0, true);
        assert_eq!(full.side_padding, FULL_WIDTH_SIDE_PADDING);
        assert_eq!(full.column_width, 1136.0);
        assert_eq!(full.column_x, 72.0);
        let narrow_full = page_geometry_with_full_width(390.0, true);
        assert_eq!(narrow_full.side_padding, SIDE_PADDING_NARROW);
        assert_eq!(narrow_full.column_width, 342.0);

        let sanitized = inline::sanitize_single_line("Line 1\r\nLine 2\nLine 3\rLine 4");
        assert_eq!(sanitized.as_ref(), "Line 1 Line 2 Line 3 Line 4");
        assert!(!sanitized.contains(['\r', '\n']));
    }
}
