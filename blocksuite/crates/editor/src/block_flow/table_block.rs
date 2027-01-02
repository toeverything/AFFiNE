//! Layout and paint builder for `affine:table` blocks (BlockSuite `table/src/consts.ts` &
//! `table-cell.ts:535-543` parity).
//!
//! - Unset `column.width` auto-sizes per column in `[120.0, 240.0]` (`DefaultColumnWidth`..`ColumnMaxWidth`)
//!   based on intrinsic cell text widths; explicit `column.width` uses `w.max(60.0)` (`ColumnMinWidth`).
//! - Total table width is `max-content` (sum of column widths), never stretched to fill the column.
//! - Zero automatic header row grey background or bold weight; cell background priority is
//!   `column.background_color ?? row.background_color ?? default`.
//! - Tables wider than the available container width expose horizontal scrolling via `code_scroll`.

use std::{
    cell::{Ref, RefCell},
    rc::Rc,
    sync::Arc,
};

use blocksuite_playground_doc::read::{RichText, TableData, TextAlign as BlockAlign};
use ui::{FontWeight, Hsla, TextAlign};

use crate::{
    rich_text::{LaidOutRichParagraph, PreparedRichParagraph, RichParagraph, RichParagraphStyle},
    theme::TYPOGRAPHY,
};

use super::{
    BlockBody, CARD_BLOCK_MARGIN, CodeScroll, EditorTypography, FlowKind, FlowPass, FlowRect,
    FlowTextLayout, InlineAlign, InlineBaseline, InlineStyle, Prim, TableCells, TextSpec,
    blocks::plain_cache::{PlainCacheLookup, PlainParagraphCache, PlainParagraphStyleBits},
    body::TableCellHit,
    layout_inline,
};

type BaseFontKey = (ui::SharedString, u32, ui::FontStyle);
type BaseFontEntry = (BaseFontKey, ui::ResolvedFont);

#[derive(Default)]
pub(super) struct PassTextCache {
    fonts: [Option<BaseFontEntry>; 6],
    text_template: Option<(RichParagraphStyle, bool)>,
    plain_cache: Option<Box<PlainParagraphCache>>,
}

impl PassTextCache {
    fn ensure_style_template(
        &mut self,
        input: &super::FlowInput<'_>,
        container_text_style: &super::ContainerTextStyle,
        dpr: f32,
    ) -> (&RichParagraphStyle, bool) {
        let (template, has_workspace_index) = self.text_template.get_or_insert_with(|| {
            let family = container_text_style
                .font_family
                .as_ref()
                .map_or_else(|| input.font_family(), |family| family.clone().into());
            let has_workspace_index =
                !input.page_titles.is_empty() || input.doc_directory.is_some();
            let mut style = RichParagraphStyle::from_theme(input.theme.mode());
            style.font_family = family;
            style.base_italic = container_text_style.italic;
            style.dpr = dpr;
            (style, has_workspace_index)
        });
        (template, *has_workspace_index)
    }

    #[cfg(test)]
    pub(super) fn plain_cache_len(&self) -> usize {
        self.plain_cache.as_ref().map_or(0, |c| c.len())
    }

    #[cfg(test)]
    pub(super) fn lookup_plain_with_style(
        &mut self,
        plain: &str,
        width_bits: u32,
        block_align: BlockAlign,
        style: &RichParagraphStyle,
        font_cache_key: (u64, usize),
        text_system_ptr: usize,
    ) -> PlainCacheLookup {
        let bits = PlainParagraphStyleBits::from_style(
            style,
            width_bits,
            block_align,
            font_cache_key,
            text_system_ptr,
        );
        self.plain_cache
            .get_or_insert_with(|| Box::new(PlainParagraphCache::new()))
            .lookup_or_mark_seen(plain, &style.font_family, bits)
    }
}

fn apply_block_text_spec_from_template(
    template: &RichParagraphStyle,
    style: &mut RichParagraphStyle,
    container_weight: Option<f32>,
    spec: &TextSpec,
    ink: Hsla,
    align: BlockAlign,
) {
    if spec.font_size.to_bits() != template.font_size.to_bits() {
        // Inline code is 3px smaller than the block text and scales its box
        // from the clean theme template (never compounding in place).
        let code_font_size = (spec.font_size - 3.0).max(8.0);
        let code_scale = code_font_size / template.code_font_size;
        style.code_font_size = code_font_size;
        style.code_baseline = template.code_baseline * code_scale;
        style.code_descent = template.code_descent * code_scale;
    } else {
        style.code_font_size = template.code_font_size;
        style.code_baseline = template.code_baseline;
        style.code_descent = template.code_descent;
    }
    let base_weight = match container_weight {
        Some(weight) if spec.font_weight <= 400.0 => weight,
        _ => spec.font_weight,
    };
    style.font_size = spec.font_size;
    style.base_weight = FontWeight(base_weight);
    style.line_height = spec.line_height;
    style.baseline_offset = Some(spec.baseline);
    style.letter_spacing = spec.letter_spacing;
    style.align = match align {
        BlockAlign::Left => TextAlign::Left,
        BlockAlign::Center => TextAlign::Center,
        BlockAlign::Right => TextAlign::Right,
    };
    style.text_color = ink;
}

#[derive(Default)]
pub(super) struct PassFonts {
    pub(super) cache: RefCell<PassTextCache>,
    scratch_style: RefCell<Option<RichParagraphStyle>>,
}

impl PassFonts {
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lookup_plain_paragraph(
        &self,
        input: &super::FlowInput<'_>,
        container_text_style: &super::ContainerTextStyle,
        dpr: f32,
        spec: &TextSpec,
        ink: Hsla,
        width_bits: u32,
        block_align: BlockAlign,
        font_cache_key: (u64, usize),
        text_system_ptr: usize,
        plain: &str,
    ) -> Option<(PlainCacheLookup, PlainParagraphStyleBits)> {
        let mut cache = self.cache.borrow_mut();
        let (template, _) = cache.ensure_style_template(input, container_text_style, dpr);
        if template.gfx_per_delta_rtl {
            return None;
        }
        let bits = PlainParagraphStyleBits::from_template_and_spec(
            template,
            container_text_style.font_weight,
            spec,
            ink,
            width_bits,
            block_align,
            dpr,
            font_cache_key,
            text_system_ptr,
        );
        let family = template.font_family.clone();
        let plain_cache = cache
            .plain_cache
            .get_or_insert_with(|| Box::new(PlainParagraphCache::new()));
        let lookup = plain_cache.lookup_or_mark_seen(plain, &family, bits);
        Some((lookup, bits))
    }

    #[inline]
    pub(super) fn store_plain_paragraph(
        &self,
        fingerprint: u64,
        text: ui::SharedString,
        font_family: ui::SharedString,
        bits: PlainParagraphStyleBits,
        plain_utf16_len: usize,
        layout: Arc<LaidOutRichParagraph>,
    ) {
        let mut cache = self.cache.borrow_mut();
        if let Some(plain_cache) = cache.plain_cache.as_mut() {
            plain_cache.store(
                fingerprint,
                text,
                font_family,
                bits,
                plain_utf16_len,
                layout,
            );
        }
    }

    #[inline]
    pub(super) fn prepare_style(
        &self,
        input: &super::FlowInput<'_>,
        container_text_style: &super::ContainerTextStyle,
        dpr: f32,
        spec: &TextSpec,
        ink: Hsla,
        align: BlockAlign,
    ) -> Option<(Ref<'_, RichParagraphStyle>, bool)> {
        let has_workspace_index = {
            let mut cache = self.cache.borrow_mut();
            let (template, has_workspace_index) =
                cache.ensure_style_template(input, container_text_style, dpr);
            let mut scratch_slot = self.scratch_style.borrow_mut();
            let style = scratch_slot.get_or_insert_with(|| template.clone());
            apply_block_text_spec_from_template(
                template,
                style,
                container_text_style.font_weight,
                spec,
                ink,
                align,
            );
            has_workspace_index
        };
        Ref::filter_map(self.scratch_style.borrow(), Option::as_ref)
            .ok()
            .map(|style| (style, has_workspace_index))
    }
}

const DEFAULT_COLUMN_WIDTH: f32 = 120.0;
const COLUMN_MAX_WIDTH: f32 = 240.0;
const COLUMN_MIN_WIDTH: f32 = 60.0;
const TABLE_PAD_TOP: f32 = 10.0;
const TABLE_PAD_BOTTOM: f32 = 18.0;
const TABLE_PAD_LEFT: f32 = 10.0;
const CELL_PAD_X: f32 = 10.0;
const CELL_PAD_Y: f32 = 8.0;
const CELL_LINE_H: f32 = 20.0;
const CELL_MEASURE_WIDTH: f32 = COLUMN_MAX_WIDTH - 2.0 * CELL_PAD_X;

fn reuse_cell_measurement(
    measured: &mut FlowTextLayout,
    short_graphemes: bool,
    inner_w: f32,
    align: BlockAlign,
) -> bool {
    if inner_w.to_bits() == CELL_MEASURE_WIDTH.to_bits() {
        return true;
    }
    if align != BlockAlign::Left || measured.line_count() > 1 || measured.natural_width() > inner_w
    {
        return false;
    }
    match measured {
        FlowTextLayout::Rich(layout) => {
            // Longer lines can use the prefix search even when their full width fits.
            short_graphemes
                && layout
                    .lines()
                    .first()
                    .is_none_or(|line| line.x == ui::Pixels::ZERO)
        }
        FlowTextLayout::Plain(layout) => {
            if let Some(layout) = Rc::get_mut(layout)
                && layout.line_count == 1
            {
                layout.width = inner_w;
                true
            } else {
                false
            }
        }
    }
}

fn resolve_table_bg(raw: Option<&str>, theme: crate::theme::PlaygroundTheme) -> Option<ui::Hsla> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    theme.css_color(raw).or_else(|| theme.css_var(raw))
}

impl FlowPass<'_> {
    pub(super) fn prepare_block_text<'a>(
        &self,
        text: &'a RichText,
        spec: &TextSpec,
        ink: Hsla,
        align: BlockAlign,
    ) -> Option<(PreparedRichParagraph<'a>, Ref<'_, RichParagraphStyle>)> {
        let (style, has_workspace_index) = self.resolved_fonts.prepare_style(
            self.input,
            self.container_text_style,
            self.window.scale_factor(),
            spec,
            ink,
            align,
        )?;
        let paragraph = RichParagraph::prepare_from_delta(
            &text.delta,
            self.input.locale,
            |page_id| {
                let id = crate::directory::EditorDocId::from(page_id);
                let dir = self.input.doc_directory;
                let display = || dir.and_then(|d| d.doc_display(&id)).unwrap_or_default();
                if let Some(preview) = dir.and_then(|d| d.doc_preview(&id)) {
                    crate::rich_text::ReferenceResolution::Found(preview.title, display())
                } else if let Some(title) = self.input.page_titles.get(page_id) {
                    crate::rich_text::ReferenceResolution::Found(title.clone(), display())
                } else if has_workspace_index {
                    crate::rich_text::ReferenceResolution::Deleted
                } else {
                    crate::rich_text::ReferenceResolution::Unknown
                }
            },
            |user_id| {
                self.input
                    .doc_directory
                    .map_or(crate::directory::MentionUserState::Unknown, |d| {
                        d.resolve_mention_user(user_id)
                    })
            },
        )
        .ok()?;
        Some((paragraph, style))
    }

    pub(super) fn resolved_base_font(
        &self,
        paragraph: &PreparedRichParagraph<'_>,
        style: &RichParagraphStyle,
    ) -> Option<ui::ResolvedFont> {
        if style.gfx_per_delta_rtl || !paragraph.has_plain_span() {
            return None;
        }
        let family = &style.font_family;
        let weight = style.base_weight.0.to_bits();
        let slant = if style.base_italic {
            ui::FontStyle::Italic
        } else {
            ui::FontStyle::Normal
        };
        if let Some((_, handle)) = self
            .resolved_fonts
            .cache
            .borrow()
            .fonts
            .iter()
            .map_while(Option::as_ref)
            .find(|((name, w, s), _)| {
                *w == weight
                    && *s == slant
                    && (std::ptr::eq(name.as_str(), family.as_str()) || name == family)
            })
        {
            return Some(*handle);
        }
        let mut font = ui::font(family);
        font.weight = style.base_weight;
        font.style = slant;
        font.fallbacks = Some(crate::default_font_fallbacks());
        let handle = self.window.text_system().resolve_font_handle(&font)?;
        if let Some(slot) = self
            .resolved_fonts
            .cache
            .borrow_mut()
            .fonts
            .iter_mut()
            .find(|slot| slot.is_none())
        {
            *slot = Some(((family.clone(), weight, slant), handle));
        }
        Some(handle)
    }

    pub(super) fn layout_block_text(
        &self,
        prepared: Option<(PreparedRichParagraph<'_>, Ref<'_, RichParagraphStyle>)>,
        plain: &str,
        spec: &TextSpec,
        ink: Hsla,
        width: f32,
        align: BlockAlign,
    ) -> FlowTextLayout {
        let width = width.max(1.0);
        if let Some((paragraph, style)) = prepared {
            let font = self.resolved_base_font(&paragraph, &style);
            return FlowTextLayout::Rich(Arc::new(paragraph.into_layout_with_font(
                self.window.text_system(),
                &style,
                width,
                font,
            )));
        }
        let family = self.input.font_family();
        FlowTextLayout::Plain(Rc::new(layout_inline(
            plain,
            &InlineStyle::new(family, spec.font_size, spec.font_weight, ink),
            width,
            spec.line_height,
            InlineBaseline::At(spec.baseline),
            match align {
                BlockAlign::Left => InlineAlign::Left,
                BlockAlign::Center => InlineAlign::Center,
                BlockAlign::Right => InlineAlign::Right,
            },
            self.window,
        )))
    }

    pub(super) fn table_body(
        &mut self,
        data: &TableData,
        width: f32,
        is_focused: bool,
    ) -> BlockBody {
        let axis = crate::database::InlineAxis::new(self.direction, width);
        let ordered_cols = axis.order_indices(data.columns.len());
        let spec = self
            .input
            .typography
            .as_ref()
            .unwrap_or(&EditorTypography::default())
            .scale_spec(TextSpec {
                font_size: TYPOGRAPHY.font_sm_px,
                font_weight: 400.0,
                line_height: CELL_LINE_H,
                baseline: 15.0,
                letter_spacing: 0.0,
                margin_top: 0.0,
                margin_bottom: 0.0,
            });
        let empty_rich = RichText::default();
        let block_align = match self.direction {
            ui::Direction::Ltr => BlockAlign::Left,
            ui::Direction::Rtl => BlockAlign::Right,
        };

        let ink = self.palette.text_primary;
        let row_count = data.rows.len();
        let cell_count = row_count * ordered_cols.len();
        let mut key = (String::new(), String::new());
        let mut col_widths = Vec::with_capacity(ordered_cols.len());
        let mut measured_columns = Vec::with_capacity(ordered_cols.len());
        let mut plain_len = row_count.saturating_sub(1)
            + row_count * ordered_cols.len().saturating_sub(1) * " | ".len();

        for &c_idx in &ordered_cols {
            let col = &data.columns[c_idx];
            let mut measurements = Vec::new();
            let col_w = if let Some(explicit) = col.width {
                (explicit as f32).max(COLUMN_MIN_WIDTH).round()
            } else {
                key.1.clear();
                key.1.push_str(&col.column_id);
                let mut widest = DEFAULT_COLUMN_WIDTH;
                for (row_idx, row) in data.rows.iter().enumerate() {
                    key.0.clear();
                    key.0.push_str(&row.row_id);
                    let Some(cell) = data.cells.get(&key) else {
                        continue;
                    };
                    let rich = &cell.text;
                    if rich.plain.is_empty() {
                        continue;
                    }
                    let prepared = self.prepare_block_text(rich, &spec, ink, block_align);
                    let short_graphemes = prepared
                        .as_ref()
                        .is_some_and(|(paragraph, _)| paragraph.index().grapheme_count() <= 256);
                    let measured = self.layout_block_text(
                        prepared,
                        &rich.plain,
                        &spec,
                        ink,
                        CELL_MEASURE_WIDTH,
                        block_align,
                    );
                    let needed = measured.content_width().ceil() + 2.0 * CELL_PAD_X + 2.0;
                    widest = widest.max(needed);
                    plain_len += rich.plain.len();
                    measurements.push((row_idx, rich, measured, short_graphemes));
                    if widest >= COLUMN_MAX_WIDTH {
                        break;
                    }
                }
                widest.clamp(DEFAULT_COLUMN_WIDTH, COLUMN_MAX_WIDTH).ceil()
            };
            col_widths.push(col_w);
            measured_columns.push(measurements.into_iter());
        }

        let table_content_w: f32 = col_widths.iter().sum::<f32>().max(DEFAULT_COLUMN_WIDTH);
        let mut prims = Vec::with_capacity((2 * cell_count).max(usize::from(row_count == 0)));
        let mut table_cells = Vec::with_capacity(cell_count);
        let mut y = TABLE_PAD_TOP;
        let mut plain = String::with_capacity(plain_len);
        let mut glyphs = crate::rich_text::GlyphInkSpan::new(self.window.text_system());
        let mut ink_reach = 0.0_f32;

        // Paint in row order and release each column after its last measurement.
        let mut row_layouts = Vec::with_capacity(ordered_cols.len());
        for (row_idx, row) in data.rows.iter().enumerate() {
            if row_idx > 0 {
                plain.push('\n');
            }
            let row_bg = resolve_table_bg(row.background_color.as_deref(), self.input.theme);
            let mut row_h = spec.line_height + 2.0 * CELL_PAD_Y;
            key.0.clear();
            key.0.push_str(&row.row_id);
            for (visual_col, &c_idx) in ordered_cols.iter().enumerate() {
                let col = &data.columns[c_idx];
                let col_w = col_widths[visual_col];
                let col_bg = resolve_table_bg(col.background_color.as_deref(), self.input.theme);
                let inner_w = (col_w - 2.0 * CELL_PAD_X).max(1.0);
                let column = &mut measured_columns[visual_col];
                let measured = column
                    .as_slice()
                    .first()
                    .is_some_and(|cell| cell.0 == row_idx)
                    .then(|| column.next())
                    .flatten();
                let (rich, layout) =
                    if let Some((_, rich, mut measured, short_graphemes)) = measured {
                        if column.as_slice().is_empty() {
                            *column = Vec::new().into_iter();
                        }
                        let layout = if reuse_cell_measurement(
                            &mut measured,
                            short_graphemes,
                            inner_w,
                            block_align,
                        ) {
                            measured
                        } else {
                            drop(measured);
                            self.block_text(rich, &spec, ink, inner_w, block_align)
                        };
                        (rich, layout)
                    } else {
                        key.1.clear();
                        key.1.push_str(&col.column_id);
                        let rich = data.cells.get(&key).map_or(&empty_rich, |cell| &cell.text);
                        let layout = self.block_text(rich, &spec, ink, inner_w, block_align);
                        (rich, layout)
                    };
                if visual_col > 0 {
                    plain.push_str(" | ");
                }
                plain.push_str(&rich.plain);
                row_h = row_h.max(layout.height() + 2.0 * CELL_PAD_Y);
                row_layouts.push((&col.column_id, col_w, col_bg.or(row_bg), layout));
            }

            let mut cell_x = TABLE_PAD_LEFT;
            for (col_id, col_w, cell_bg, layout) in row_layouts.drain(..) {
                let cell_rect = FlowRect::new(cell_x, y, col_w, row_h);
                prims.push(Prim::Quad {
                    rect: cell_rect,
                    fill: Some(cell_bg.unwrap_or(self.palette.background)),
                    border: Some(self.palette.border),
                    radius: 0.0,
                    dashed: false,
                });
                let text_x = cell_x + CELL_PAD_X;
                let text_y = y + CELL_PAD_Y;
                let (ink_top, ink_bottom) = layout.ink_extent(&mut glyphs);
                ink_reach = ink_reach
                    .max(y - (text_y + ink_top))
                    .max(text_y + ink_bottom - (y + row_h));
                prims.push(layout.prim(text_x, text_y));
                table_cells.push(TableCellHit {
                    row_id: row.row_id.clone(),
                    column_id: col_id.clone(),
                    rect: cell_rect,
                    text_origin: (text_x, text_y),
                    text: layout,
                });
                cell_x += col_w;
            }
            y += row_h;
        }

        if data.rows.is_empty() {
            let empty_h = 36.0;
            prims.push(Prim::Quad {
                rect: FlowRect::new(TABLE_PAD_LEFT, TABLE_PAD_TOP, table_content_w, empty_h),
                fill: Some(self.palette.background),
                border: Some(self.palette.border),
                radius: 0.0,
                dashed: false,
            });
            y += empty_h;
        }

        // On desktop, reserve a bottom toolbar slot ONLY while this editable table block is
        // actively focused and too wide for a side toolbar. On touch/mobile form factors, the
        // table 4-key bar lives in the single exclusive viewport bottom context slot, so focusing
        // a table cell never jumps document layout height by 52pt.
        const TABLE_TOOLBAR_RESERVE_H: f32 = 52.0;
        let is_touch = self.input.form_factor != super::FormFactor::Desktop;
        let fits_side_toolbar = TABLE_PAD_LEFT + table_content_w + 10.0 + 236.0 <= width + 24.0;
        let bottom_pad = if is_touch || !is_focused || fits_side_toolbar {
            TABLE_PAD_BOTTOM
        } else {
            TABLE_PAD_BOTTOM + TABLE_TOOLBAR_RESERVE_H
        };
        let height = (y + bottom_pad).max(TABLE_PAD_TOP + 36.0 + bottom_pad);
        let total_needed_w = TABLE_PAD_LEFT + table_content_w + TABLE_PAD_LEFT;
        let max_scroll_x = (total_needed_w - width).max(0.0).ceil();
        let code_scroll = (max_scroll_x > 0.0).then(|| CodeScroll {
            area: FlowRect::new(0.0, 0.0, width, (y + TABLE_PAD_BOTTOM).min(height)),
            max_x: max_scroll_x,
            initial_x: 0.0,
        });

        BlockBody {
            kind: FlowKind::Table,
            deleted_embed_card: false,
            width,
            height,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: plain.into(),
            prims,
            text: None,
            prefix: None,
            code_scroll,
            attachment_controls: None,
            // Device pixel snapping of the content mask and of the cell box edges adds at
            // most one pixel each beyond what the cells measure.
            table_cells: TableCells::new(table_cells, ink_reach + 2.0),
            caption_slot: None,
        }
    }

    pub(super) fn database_body(
        &mut self,
        block_id: &str,
        data: &blocksuite_playground_doc::read::DatabaseData,
        row_blocks: &[blocksuite_playground_doc::read::BlockNode],
        width: f32,
        phone_calendar_can_add: bool,
    ) -> BlockBody {
        let ui_state = self.database_state.state_for(block_id);
        let offset_at = |ms: i64| self.input.utc_offset_for(ms);
        let cache = self.database_state.cell_cache(block_id);
        let output = crate::database::layout_database_block_cached(
            data,
            row_blocks,
            &ui_state,
            width,
            self.input.theme,
            self.direction,
            self.input.locale,
            self.input.form_factor,
            self.database_state.mobile_readonly,
            self.database_state.write_readonly,
            phone_calendar_can_add,
            self.database_state.clock_ms,
            &offset_at,
            &self.input.page_titles,
            self.window,
            Some((&cache, self.input.env_rev)),
        );
        self.database_hits.insert(block_id.to_string(), output.hits);
        if let Some(accessibility) = output.accessibility {
            self.database_accessibility
                .insert(block_id.to_string(), accessibility);
        } else {
            self.database_accessibility.remove(block_id);
        }
        self.database_authoring_hits
            .insert(block_id.to_string(), output.authoring_hits);
        if let Some(anchor) = output.popover_anchor {
            self.database_popover_anchors
                .insert(block_id.to_string(), anchor);
        } else {
            self.database_popover_anchors.remove(block_id);
        }
        if let Some(cell) = output.active_cell {
            self.database_active_cells
                .insert(block_id.to_string(), cell);
        } else {
            self.database_active_cells.remove(block_id);
        }
        if output.overflow_tabs.is_empty() {
            self.database_overflow_tabs.remove(block_id);
        } else {
            self.database_overflow_tabs
                .insert(block_id.to_string(), output.overflow_tabs);
        }
        self.database_view_tabs_max_scroll.insert(
            block_id.to_string(),
            (output.view_tabs_scroll_px, output.view_tabs_max_scroll_px),
        );
        self.database_state
            .snapshots
            .store(block_id, output.snapshots);
        let prims_base = 0usize;
        let sticky_prim_ranges: Vec<_> = output
            .sticky_prim_ranges
            .into_iter()
            .map(|r| (r.start + prims_base)..(r.end + prims_base))
            .collect();
        let prims = output
            .prims
            .into_iter()
            .map(|p| match p {
                crate::database::DatabasePrim::Quad {
                    rect,
                    fill,
                    border,
                    radius,
                    dashed,
                } => Prim::Quad {
                    rect,
                    fill,
                    border,
                    radius,
                    dashed,
                },
                crate::database::DatabasePrim::Text { x, y, layout, clip } => {
                    Prim::Text { x, y, layout, clip }
                }
                crate::database::DatabasePrim::Rich { x, y, layout, clip } => {
                    Prim::Rich { x, y, layout, clip }
                }
                crate::database::DatabasePrim::Icon { rect, icon, color } => {
                    Prim::Icon { rect, icon, color }
                }
                crate::database::DatabasePrim::Chevron {
                    rect,
                    collapsed,
                    color,
                } => Prim::Chevron {
                    rect,
                    collapsed,
                    color,
                },
            })
            .collect();
        BlockBody {
            kind: FlowKind::Database,
            deleted_embed_card: false,
            width,
            height: output.height,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: output.plain.into(),
            prims,
            text: None,
            prefix: None,
            code_scroll: output.code_scroll,
            attachment_controls: None,
            table_cells: TableCells::sticky_prim_ranges(sticky_prim_ranges),
            caption_slot: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use blocksuite_playground_doc::read::{
        BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText, TableCell, TableColumn,
        TableData, TableRow,
    };
    use ui::{
        AppContext as _, Application, Bounds, ContentMask, Direction, HeadlessPlatform,
        IntoElement, Styled as _, Window, WindowBounds, WindowOptions, canvas, point, px, size,
    };
    use y_octo::{Any, TextDeltaOp, TextInsert};

    use crate::block_flow::{
        BlockBody, BlockFlow, BlockPaint, FlowInput, FlowRect, FormFactor, Prim, TableCellHit,
        TableCells,
    };
    use crate::theme::{PlaygroundTheme, register_bundled_fonts};

    /// Combining marks stacked far above and below their base letters.
    const STACKED_MARKS: &str = "Z\u{0351}\u{0352}\u{0357}\u{030d}\u{0310}\u{0346}\u{0300}\u{0301}\u{030b}\u{030f}\u{0312}\u{0313}\u{0314}\u{033d}\u{0309}\u{0363}\u{0364}\u{0365}\u{0366}\u{0367}\u{0368}\u{0369}\u{036a}a\u{0316}\u{0317}\u{0318}\u{0319}\u{031c}\u{031d}\u{031e}\u{031f}\u{0320}\u{0324}\u{0325}\u{0326}\u{0329}\u{032a}\u{032b}\u{032c}l\u{0330} 😀 汉字";

    fn text(text: &str) -> RichText {
        marked(text, None)
    }

    fn marked(text: &str, mark: Option<(&str, Any)>) -> RichText {
        RichText {
            plain: text.into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(text.into()),
                format: mark.map(|(key, value)| [(key.into(), value)].into()),
            }],
        }
    }

    fn plain_rows(count: usize) -> Vec<Vec<RichText>> {
        (0..count)
            .map(|r| (0..3).map(|c| text(&format!("row {r} col {c}"))).collect())
            .collect()
    }

    /// A page with one `affine:table` that holds `rows`, with the given row and column
    /// background colors.
    fn table_page(
        rows: Vec<Vec<RichText>>,
        row_backgrounds: &[(usize, &str)],
        column_backgrounds: &[(usize, &str)],
    ) -> PageSnapshot {
        let background = |list: &[(usize, &str)], at: usize| {
            list.iter()
                .find(|(index, _)| *index == at)
                .map(|(_, color)| color.to_string())
        };
        let columns = rows.first().map_or(0, Vec::len);
        let mut data = TableData {
            rows: Vec::new(),
            columns: (0..columns)
                .map(|c| TableColumn {
                    column_id: format!("c{c}"),
                    order: format!("{c:04}"),
                    width: None,
                    background_color: background(column_backgrounds, c),
                })
                .collect(),
            cells: BTreeMap::new(),
        };
        for (r, row) in rows.into_iter().enumerate() {
            data.rows.push(TableRow {
                row_id: format!("r{r}"),
                order: format!("{r:06}"),
                background_color: background(row_backgrounds, r),
            });
            for (c, text) in row.into_iter().enumerate() {
                data.cells
                    .insert((format!("r{r}"), format!("c{c}")), TableCell { text });
            }
        }
        let node = |id: &str, content, children| BlockNode {
            id: id.into(),
            flavour: format!("affine:{id}"),
            version: None,
            content,
            props: BTreeMap::new(),
            children,
        };
        let table = node("table", BlockContent::Table(data), Vec::new());
        let note = node(
            "note",
            BlockContent::Note {
                display_mode: NoteDisplayMode::Both,
                xywh: String::new(),
                background: serde_json::Value::Null,
                hidden: false,
            },
            vec![table],
        );
        let root = node(
            "page",
            BlockContent::Page {
                title: RichText::default(),
            },
            vec![note],
        );
        PageSnapshot {
            doc_id: "table-test".into(),
            surface_ref_registration: Default::default(),
            root: Some(root),
            detached: Vec::new(),
            lookup: Default::default(),
        }
    }

    fn layout_table(snapshot: &PageSnapshot, window: &Window) -> std::rc::Rc<BlockBody> {
        let (titles, images) = (BTreeMap::new(), HashMap::new());
        let layout = BlockFlow::new().layout(
            &FlowInput {
                typography: Default::default(),
                snapshot,
                width: 480.0,
                theme: PlaygroundTheme::Light,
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
            },
            window,
        );
        layout.block("table").expect("table block").body.clone()
    }

    fn window_options() -> WindowOptions {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(480.0), px(400.0)),
            ))),
            ..Default::default()
        }
    }

    /// Lay out `snapshot` and hand the table body to `check`.
    fn with_table(
        snapshot: PageSnapshot,
        check: impl FnOnce(&BlockBody, &ui::TextSystem) + 'static,
    ) {
        let platform = HeadlessPlatform::new(480, 400, 1.0);
        let app = Application::with_platform(platform).run_embedded(move |cx| {
            register_bundled_fonts(cx).expect("fonts");
            let _ = cx.open_window(window_options(), move |window, cx| {
                check(&layout_table(&snapshot, window), window.text_system());
                cx.new(|_| ui::Empty)
            });
        });
        drop(app);
    }

    /// Paints the table of a page at `origin_y` under a content mask from `mask_top` down,
    /// with the rows the mask selects or, when `full`, with every row.
    struct TablePaint {
        snapshot: PageSnapshot,
        origin_y: f32,
        mask_top: f32,
        full: bool,
    }

    impl ui::Render for TablePaint {
        fn render(&mut self, window: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            let body = layout_table(&self.snapshot, window);
            let (origin_y, mask_top, full) = (self.origin_y, self.mask_top, self.full);
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    let origin = point(bounds.origin.x, bounds.origin.y + px(origin_y));
                    let mut mask = bounds;
                    mask.origin.y = px(mask_top);
                    window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
                        let state = BlockPaint::default();
                        match full {
                            true => body.paint_table_band(None, origin, &state, window, cx),
                            false => body.paint(origin, &state, window, cx),
                        }
                    });
                },
            )
            .size_full()
        }
    }

    fn render_table(view: TablePaint, scale: f32) -> image::RgbaImage {
        let platform = HeadlessPlatform::new(480, 400, scale);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| register_bundled_fonts(cx).expect("fonts"));
        let window = app
            .update(|cx| cx.open_window(window_options(), |_, cx| cx.new(|_| view)))
            .expect("window");
        platform.windows()[0].request_frame();
        app.update(|cx| window.update(cx, |_, window, _| window.render_to_image()))
            .expect("view")
            .expect("frame")
    }

    #[test]
    fn table_prims_pair_each_cell_box_with_its_text() {
        let mut rows = plain_rows(5);
        rows[1] = ["strike", "underline", "code"]
            .map(|mark| marked("marked text", Some((mark, Any::True))))
            .into();
        rows[2][1] = text(STACKED_MARKS);
        rows[3] = vec![text(""), text(""), text("")];
        let page = table_page(rows, &[(3, "#ff0000")], &[(2, "#00ff00")]);
        with_table(page, |body, _| {
            let cells = &body.table_cells;
            assert_eq!(cells.len(), 15);
            assert_eq!(body.prims.len(), 2 * cells.len());
            for (i, cell) in cells.iter().enumerate() {
                assert!(
                    matches!(&body.prims[2 * i], Prim::Quad { rect, .. } if *rect == cell.rect),
                    "cell {i} box"
                );
                assert!(
                    matches!(
                        &body.prims[2 * i + 1],
                        Prim::Rich { x, y, .. } | Prim::Text { x, y, .. }
                            if (*x, *y) == cell.text_origin
                    ),
                    "cell {i} text"
                );
            }
        });
    }

    #[test]
    fn table_prims_keep_the_rows_within_the_ink_reach_of_a_band() {
        with_table(table_page(plain_rows(1_000), &[], &[]), |body, _| {
            let cells = &body.table_cells;
            let reach = cells.ink_reach().expect("ordered rows");
            assert!(reach >= 2.0, "reach {reach}");
            let all = body.prims.len();
            let row_h = cells[0].rect.h;
            let mid = cells[1_500].rect.y;
            let end = cells[cells.len() - 1].rect.bottom();
            // Rows whose box pushed out by the reach overlaps the band, found by a scan.
            let scan = |top: f32, bottom: f32| {
                cells
                    .iter()
                    .filter(|cell| cell.rect.bottom() + reach > top && cell.rect.y - reach < bottom)
                    .count()
                    * 2
            };
            for (label, band, expected) in [
                ("transformed", None, all),
                ("empty band", Some((mid, mid)), all),
                ("band not finite", Some((f32::NAN, mid)), all),
                ("whole block", Some((-1e6, 1e6)), all),
                ("above the rows", Some((-900.0, -reach)), 0),
                ("below the rows", Some((end + reach, end + 900.0)), 0),
                ("middle", Some((mid, mid + 400.0)), scan(mid, mid + 400.0)),
                (
                    "half rows at both edges",
                    Some((mid + row_h * 0.5, mid + row_h * 10.5)),
                    scan(mid + row_h * 0.5, mid + row_h * 10.5),
                ),
                (
                    "edge exactly at the reach",
                    Some((mid + reach, mid + 300.0)),
                    scan(mid + reach, mid + 300.0),
                ),
            ] {
                let prims = body.table_prims(band);
                assert_eq!(prims.len(), expected, "{label}");
                if expected > 0 && expected < all {
                    let (top, bottom) = band.unwrap();
                    let first = cells.in_band(top, bottom).start;
                    assert!(
                        std::ptr::eq(&prims[0], &body.prims[2 * first]),
                        "{label}: prims keep their order"
                    );
                    assert!(expected < 120, "{label}: {expected} prims for a short band");
                }
            }

            let mut odd = body.clone();
            odd.prims.pop();
            assert_eq!(odd.table_prims(Some((mid, mid + 400.0))).len(), all - 1);
            let mut reversed = cells.to_vec();
            reversed.reverse();
            let mut endless = cells.to_vec();
            endless[2].rect = FlowRect::new(0.0, f32::MAX, 10.0, f32::MAX);
            for (label, unordered) in [
                ("rows out of order", TableCells::new(reversed, reach)),
                ("row bottom not finite", TableCells::new(endless, reach)),
                ("unknown reach", cells.to_vec().into()),
                (
                    "reach not finite",
                    TableCells::new(cells.to_vec(), f32::INFINITY),
                ),
            ] {
                assert_eq!(unordered.ink_reach(), None, "{label}");
                assert_eq!(
                    unordered.in_band(mid, mid + 400.0),
                    0..cells.len(),
                    "{label}"
                );
            }
        });
        with_table(table_page(Vec::new(), &[], &[]), |body, _| {
            assert!(body.table_cells.is_empty());
            assert_eq!(
                body.table_prims(Some((0.0, 10.0))).len(),
                1,
                "placeholder box"
            );
        });
    }

    #[test]
    fn table_cell_lookups_match_a_scan_of_every_cell() {
        with_table(table_page(plain_rows(60), &[], &[]), |body, _| {
            let laid_out = body.table_cells.to_vec();
            let reach = body.table_cells.ink_reach().expect("ordered rows");
            let mut reversed = laid_out.clone();
            reversed.reverse();
            // Row IDs that repeat: in a later run, and in two adjacent runs.
            let mut repeated = laid_out.clone();
            for (from, to) in [(0, 30), (12, 15)] {
                for col in 0..3 {
                    repeated[to * 3 + col].row_id = laid_out[from * 3].row_id.clone();
                }
            }
            let mut column_ids = laid_out.clone();
            column_ids[7].column_id = laid_out[6].column_id.clone();
            let ids = |cells: &[TableCellHit]| {
                let mut ids: Vec<(String, String)> = cells
                    .iter()
                    .map(|c| (c.row_id.clone(), c.column_id.clone()))
                    .collect();
                ids.push(("missing".into(), laid_out[0].column_id.clone()));
                ids.push((laid_out[0].row_id.clone(), "missing".into()));
                ids
            };
            for (label, cells) in [
                ("laid out", TableCells::new(laid_out.clone(), reach)),
                ("reversed", TableCells::new(reversed, reach)),
                ("repeated row IDs", TableCells::new(repeated, reach)),
                ("repeated column ID", TableCells::new(column_ids, reach)),
                ("empty", TableCells::default()),
            ] {
                let fold = cells.iter().fold(
                    (
                        f32::INFINITY,
                        f32::INFINITY,
                        f32::NEG_INFINITY,
                        f32::NEG_INFINITY,
                    ),
                    |(l, t, r, b), c| {
                        (
                            l.min(c.rect.x),
                            t.min(c.rect.y),
                            r.max(c.rect.right()),
                            b.max(c.rect.bottom()),
                        )
                    },
                );
                assert_eq!(cells.extent(), fold, "{label}: extent");
                let last = |edge: fn(&FlowRect) -> f32| {
                    cells
                        .iter()
                        .max_by(|a, b| edge(&a.rect).total_cmp(&edge(&b.rect)))
                        .map(|c| c as *const TableCellHit)
                };
                let ptr = |c: Option<&TableCellHit>| c.map(|c| c as *const TableCellHit);
                assert_eq!(
                    ptr(cells.last_column_cell()),
                    last(FlowRect::right),
                    "{label}"
                );
                assert_eq!(
                    ptr(cells.last_row_cell()),
                    last(FlowRect::bottom),
                    "{label}"
                );
                for (row, column) in ids(&cells) {
                    let scan = cells
                        .iter()
                        .find(|c| c.row_id == row && c.column_id == column);
                    assert_eq!(
                        ptr(cells.find(&row, &column)),
                        ptr(scan),
                        "{label}: {row} {column}"
                    );
                    let row_scan: Vec<_> = cells
                        .iter()
                        .filter(|c| c.row_id == row)
                        .map(|c| c as *const TableCellHit)
                        .collect();
                    let row_cells: Vec<_> =
                        cells.row(&row).map(|c| c as *const TableCellHit).collect();
                    assert_eq!(row_cells, row_scan, "{label}: row {row}");
                }
            }
        });
    }

    #[test]
    fn table_ink_reach_covers_every_cell_and_inline_kind() {
        let reference = Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String("doc".into())),
            ]
            .into_iter()
            .collect(),
        ));
        let mut rows = plain_rows(40);
        rows[20] = ["strike", "underline", "code"]
            .map(|mark| marked("marked text", Some((mark, Any::True))))
            .into();
        rows[21][1] = text(STACKED_MARKS);
        rows[22] = vec![
            marked(
                "link",
                Some(("link", Any::String("https://example.com".into()))),
            ),
            marked(" ", Some(("reference", reference))),
            marked(" ", Some(("latex", Any::String("x^2".into())))),
        ];
        with_table(table_page(rows, &[], &[]), |body, text_system| {
            let cells = &body.table_cells;
            let reach = cells.ink_reach().expect("ordered rows");
            let mut glyphs = crate::rich_text::GlyphInkSpan::new(text_system);
            for (i, cell) in cells.iter().enumerate() {
                let (top, bottom) = cell.text.ink_extent(&mut glyphs);
                let overflow = (cell.rect.y - (cell.text_origin.1 + top))
                    .max(cell.text_origin.1 + bottom - cell.rect.bottom());
                assert!(overflow + 2.0 <= reach, "cell {i}: {overflow} past {reach}");
            }
            // A band that starts below the stacked marks row keeps it while it is in reach.
            let stacked = cells[64].rect;
            let band = |top: f32| cells.in_band(top, stacked.bottom() + 300.0).start;
            assert!(band(stacked.bottom() + reach - 1.0) <= 63);
            assert!(band(stacked.bottom() + reach) >= 66);
        });
    }

    #[test]
    fn culled_table_paint_matches_full_paint_at_mask_edges() {
        let mut rows = plain_rows(6);
        rows[2][1] = text(STACKED_MARKS);
        let stacked = table_page(rows, &[(4, "#ff0000")], &[]);
        let edge = std::rc::Rc::new(std::cell::Cell::new((0.0, 0.0)));
        let out = edge.clone();
        with_table(stacked.clone(), move |body, _| {
            out.set((
                body.table_cells[7].rect.bottom(),
                body.table_cells.ink_reach().unwrap(),
            ))
        });
        let (bottom, reach) = edge.get();
        // Below one device pixel per pixel, edge snapping reaches past the reach: a first
        // row box at 10..46 under a mask from 48 shows one device pixel at a scale of 3/16.
        let empty = table_page(vec![vec![text(""); 3]; 4], &[(0, "#ff0000")], &[]);
        with_table(empty.clone(), |body, _| {
            assert_eq!(
                body.table_cells.in_band(48.0, 400.0).start,
                3,
                "a band skips row 0"
            );
        });
        for (label, page, scale, origin_y, mask_top) in [
            (
                "marks in reach",
                stacked.clone(),
                1.0,
                0.0,
                bottom + reach - 1.0,
            ),
            (
                "marks out of reach",
                stacked.clone(),
                1.0,
                0.0,
                bottom + reach,
            ),
            (
                "marks out of reach at 2x",
                stacked,
                2.0,
                0.0,
                bottom + reach,
            ),
            ("below one device pixel", empty, 0.1875, 5.0, 53.0),
        ] {
            let render = |full| {
                let view = TablePaint {
                    snapshot: page.clone(),
                    origin_y,
                    mask_top,
                    full,
                };
                render_table(view, scale)
            };
            assert!(render(false) == render(true), "{label}");
        }
    }

    #[test]
    fn warm_cloned_table_cells_keep_independent_index_and_matching_lookups() {
        with_table(table_page(plain_rows(40), &[], &[]), |body, _| {
            let laid_out = body.table_cells.to_vec();
            let reach = body.table_cells.ink_reach().expect("ordered rows");
            let mut reversed = laid_out.clone();
            reversed.reverse();
            let mut repeated = laid_out.clone();
            for (from, to) in [(0, 20), (8, 10)] {
                for col in 0..3 {
                    repeated[to * 3 + col].row_id = laid_out[from * 3].row_id.clone();
                }
            }
            let mut empty_ids = laid_out.clone();
            for col in 0..3 {
                empty_ids[col].row_id.clear();
            }
            let mid = laid_out[60].rect.y;
            let bands = [
                (0.0, 0.0),
                (f32::NAN, mid),
                (mid, mid + 240.0),
                (mid + reach, mid + 320.0),
                (-100.0, 1e6),
            ];

            for (label, cells, expect_indexed) in [
                ("laid out", TableCells::new(laid_out.clone(), reach), true),
                ("reversed", TableCells::new(reversed, reach), true),
                ("repeated row IDs", TableCells::new(repeated, reach), true),
                ("empty row IDs", TableCells::new(empty_ids, reach), true),
                ("empty", TableCells::default(), false),
            ] {
                assert!(!cells.has_row_index(), "{label}: starts cold");
                let cold_clone = cells.clone();
                assert!(
                    !cold_clone.has_row_index(),
                    "{label}: cold clone starts cold"
                );

                let warm_probe_row = cells.first().map_or("", |c| c.row_id.as_str());
                let _ = cells.row(warm_probe_row).count();
                assert_eq!(cells.has_row_index(), expect_indexed, "{label}: warmed");
                assert!(
                    !cold_clone.has_row_index(),
                    "{label}: warming original leaves cold clone cold"
                );

                let orig_ptr = cells.row_index_ptr();
                let warm_clone = cells.clone();
                assert_eq!(
                    warm_clone.has_row_index(),
                    expect_indexed,
                    "{label}: warm clone stays warm"
                );
                if expect_indexed {
                    assert_ne!(
                        warm_clone.row_index_ptr(),
                        orig_ptr,
                        "{label}: warm clone owns its own row index"
                    );
                    assert_ne!(
                        warm_clone.as_ptr(),
                        cells.as_ptr(),
                        "{label}: warm clone owns its own cell storage"
                    );
                }

                let expected_bands: Vec<_> = bands
                    .iter()
                    .map(|&(top, bottom)| cells.in_band(top, bottom))
                    .collect();
                let mut query_rows: Vec<String> = cells.iter().map(|c| c.row_id.clone()).collect();
                query_rows.push("missing".into());
                let mut query_cols: Vec<String> =
                    cells.iter().map(|c| c.column_id.clone()).collect();
                query_cols.push("missing".into());
                query_rows.sort();
                query_rows.dedup();
                query_cols.sort();
                query_cols.dedup();

                let expected_extent = cells.extent();
                let expected_last_col = cells
                    .last_column_cell()
                    .map(|c| (c.row_id.clone(), c.column_id.clone(), c.rect));
                let expected_last_row = cells
                    .last_row_cell()
                    .map(|c| (c.row_id.clone(), c.column_id.clone(), c.rect));
                drop(cells);

                assert_eq!(warm_clone.extent(), expected_extent, "{label}: extent");
                assert_eq!(
                    warm_clone.last_column_cell().map(|c| (
                        c.row_id.clone(),
                        c.column_id.clone(),
                        c.rect
                    )),
                    expected_last_col,
                    "{label}: last_column_cell"
                );
                assert_eq!(
                    warm_clone.last_row_cell().map(|c| (
                        c.row_id.clone(),
                        c.column_id.clone(),
                        c.rect
                    )),
                    expected_last_row,
                    "{label}: last_row_cell"
                );
                for (&(top, bottom), expected_range) in bands.iter().zip(&expected_bands) {
                    assert_eq!(
                        warm_clone.in_band(top, bottom),
                        *expected_range,
                        "{label}: in_band({top}, {bottom})"
                    );
                }
                for row in &query_rows {
                    let scan_row: Vec<_> = warm_clone
                        .iter()
                        .filter(|c| &c.row_id == row)
                        .map(|c| (c.row_id.as_str(), c.column_id.as_str(), c.rect))
                        .collect();
                    let got_row: Vec<_> = warm_clone
                        .row(row)
                        .map(|c| (c.row_id.as_str(), c.column_id.as_str(), c.rect))
                        .collect();
                    assert_eq!(got_row, scan_row, "{label}: warm row {row:?}");
                    assert_eq!(
                        cold_clone
                            .row(row)
                            .map(|c| (c.row_id.as_str(), c.column_id.as_str(), c.rect))
                            .collect::<Vec<_>>(),
                        scan_row,
                        "{label}: cold row {row:?}"
                    );
                    for col in &query_cols {
                        let scan_cell = warm_clone
                            .iter()
                            .find(|c| &c.row_id == row && &c.column_id == col)
                            .map(|c| c as *const TableCellHit);
                        assert_eq!(
                            warm_clone.find(row, col).map(|c| c as *const TableCellHit),
                            scan_cell,
                            "{label}: find({row:?}, {col:?})"
                        );
                    }
                }
            }

            // Cloning an `Rc<BlockBody>` via `Rc::make_mut` while `table_cells` is warm keeps
            // the row index warm and preserves `table_prims` band slicing.
            let _ = body.table_cells.find(
                &body.table_cells[15].row_id,
                &body.table_cells[15].column_id,
            );
            assert!(body.table_cells.has_row_index());
            let mut shared = std::rc::Rc::new(body.clone());
            let sibling = std::rc::Rc::clone(&shared);
            let mut_body = std::rc::Rc::make_mut(&mut shared);
            assert!(mut_body.table_cells.has_row_index());
            assert_ne!(
                mut_body.table_cells.row_index_ptr(),
                sibling.table_cells.row_index_ptr()
            );
            let band = (laid_out[30].rect.y, laid_out[30].rect.y + 180.0);
            assert_eq!(
                mut_body.table_prims(Some(band)).len(),
                sibling.table_prims(Some(band)).len()
            );
            assert_eq!(
                mut_body.table_cells.in_band(band.0, band.1),
                sibling.table_cells.in_band(band.0, band.1)
            );
        });
    }

    #[test]
    fn pass_text_cache_matches_uncached_styles_across_heterogeneous_blocks() {
        use super::PassFonts;
        use blocksuite_playground_doc::{
            read::TextAlign as BlockAlign,
            schema::{BlockSpec, ParagraphType},
        };
        use ui::{FontWeight, Hsla, TextAlign};

        use crate::{
            block_flow::{
                ContainerTextStyle, EditorFontStyle, EditorTypography, TextSpec, paragraph_spec,
            },
            rich_text::RichParagraphStyle,
            theme::Palette,
        };

        let assert_style_eq = |actual: &RichParagraphStyle, expected: &RichParagraphStyle| {
            // Destructure every RichParagraphStyle field so new fields require an explicit check.
            let RichParagraphStyle {
                theme,
                font_family,
                code_font_family,
                font_size,
                base_weight,
                base_italic,
                line_height,
                baseline_offset,
                letter_spacing,
                align,
                text_color,
                link_color,
                code_bg,
                code_fg,
                code_font_size,
                code_border,
                code_border_width,
                code_radius,
                code_padding_x,
                code_padding_bottom,
                code_baseline,
                code_descent,
                reference_divider,
                icon_color,
                chip_bg,
                chip_fg,
                dpr,
                gfx_per_delta_rtl,
            } = actual;
            assert_eq!(*theme, expected.theme);
            assert_eq!(font_family, &expected.font_family);
            assert_eq!(code_font_family, &expected.code_font_family);
            assert_eq!(font_size.to_bits(), expected.font_size.to_bits());
            assert_eq!(*base_weight, expected.base_weight);
            assert_eq!(*base_italic, expected.base_italic);
            assert_eq!(line_height.to_bits(), expected.line_height.to_bits());
            assert_eq!(*baseline_offset, expected.baseline_offset);
            assert_eq!(letter_spacing.to_bits(), expected.letter_spacing.to_bits());
            assert_eq!(*align, expected.align);
            assert_eq!(*text_color, expected.text_color);
            assert_eq!(*link_color, expected.link_color);
            assert_eq!(*code_bg, expected.code_bg);
            assert_eq!(*code_fg, expected.code_fg);
            assert_eq!(code_font_size.to_bits(), expected.code_font_size.to_bits());
            assert_eq!(*code_border, expected.code_border);
            assert_eq!(*code_border_width, expected.code_border_width);
            assert_eq!(*code_radius, expected.code_radius);
            assert_eq!(*code_padding_x, expected.code_padding_x);
            assert_eq!(*code_padding_bottom, expected.code_padding_bottom);
            assert_eq!(code_baseline.to_bits(), expected.code_baseline.to_bits());
            assert_eq!(code_descent.to_bits(), expected.code_descent.to_bits());
            assert_eq!(*reference_divider, expected.reference_divider);
            assert_eq!(*icon_color, expected.icon_color);
            assert_eq!(*chip_bg, expected.chip_bg);
            assert_eq!(*chip_fg, expected.chip_fg);
            assert_eq!(dpr.to_bits(), expected.dpr.to_bits());
            assert_eq!(*gfx_per_delta_rtl, expected.gfx_per_delta_rtl);
        };

        let uncached_style = |input: &FlowInput<'_>,
                              container: &ContainerTextStyle,
                              dpr: f32,
                              spec: &TextSpec,
                              ink: Hsla,
                              align: BlockAlign| {
            let family = container
                .font_family
                .as_ref()
                .map_or_else(|| input.font_family(), |family| family.clone().into());
            let mut style = RichParagraphStyle::from_theme(input.theme.mode());
            let code_font_size = (spec.font_size - 3.0).max(8.0);
            let code_scale = code_font_size / style.code_font_size;
            style.code_font_size = code_font_size;
            style.code_baseline *= code_scale;
            style.code_descent *= code_scale;
            let base_weight = match container.font_weight {
                Some(weight) if spec.font_weight <= 400.0 => weight,
                _ => spec.font_weight,
            };
            style.font_family = family;
            style.font_size = spec.font_size;
            style.base_weight = FontWeight(base_weight);
            style.base_italic = container.italic;
            style.line_height = spec.line_height;
            style.baseline_offset = Some(spec.baseline);
            style.letter_spacing = spec.letter_spacing;
            style.align = match align {
                BlockAlign::Left => TextAlign::Left,
                BlockAlign::Center => TextAlign::Center,
                BlockAlign::Right => TextAlign::Right,
            };
            style.text_color = ink;
            style.dpr = dpr;
            style
        };

        let mut doc = blocksuite_playground_doc::session::PageDocSession::new("cache", 1).unwrap();
        doc.add_block(
            "page",
            BlockSpec::Page {
                title: "Cache".into(),
            },
            None,
            None,
            0,
        )
        .unwrap();
        let snapshot = doc.read_page_snapshot().unwrap();
        let titles = BTreeMap::new();
        let images = HashMap::new();

        let containers = [
            ContainerTextStyle::default(),
            ContainerTextStyle {
                font_family: None,
                font_weight: Some(500.0),
                italic: true,
                default_align: None,
            },
            ContainerTextStyle {
                font_family: Some("Source Serif 4".into()),
                font_weight: Some(600.0),
                italic: false,
                default_align: Some(BlockAlign::Center),
            },
        ];
        let custom_ink: Hsla = ui::rgba(0x1122_33ff).into();
        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let palette = Palette::new(theme);
            let input = FlowInput {
                typography: None,
                snapshot: &snapshot,
                width: 600.0,
                theme,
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
            let default_family = input.font_family();
            assert_eq!(default_family.as_str(), crate::theme::FONT_SANS);
            assert!(std::ptr::eq(
                default_family.as_str(),
                default_family.clone().as_str()
            ));
            let serif_family = EditorTypography::new(EditorFontStyle::Serif, 16.0).family();
            assert_eq!(serif_family.as_str(), EditorFontStyle::Serif.family());
            assert!(std::ptr::eq(
                serif_family.as_str(),
                serif_family.clone().as_str()
            ));
            for expected in [crate::theme::FONT_SANS, EditorFontStyle::Serif.family()] {
                let inlined = ui::SharedString::new(expected);
                assert!(!std::ptr::eq(inlined.as_str(), inlined.clone().as_str()));
            }

            for container in &containers {
                let fonts = PassFonts::default();
                let dpr = 2.0;
                let cases = [
                    (
                        paragraph_spec(ParagraphType::Text),
                        palette.text_primary,
                        BlockAlign::Left,
                    ),
                    (
                        paragraph_spec(ParagraphType::H1),
                        palette.text_primary,
                        BlockAlign::Center,
                    ),
                    (
                        paragraph_spec(ParagraphType::Text),
                        palette.text_secondary,
                        BlockAlign::Left,
                    ),
                    (
                        paragraph_spec(ParagraphType::H3),
                        custom_ink,
                        BlockAlign::Right,
                    ),
                    (
                        TextSpec {
                            font_size: 10.0,
                            font_weight: 400.0,
                            line_height: 16.0,
                            baseline: 12.0,
                            letter_spacing: 0.2,
                            margin_top: 0.0,
                            margin_bottom: 0.0,
                        },
                        palette.text_primary,
                        BlockAlign::Left,
                    ),
                    // Repeat H1 -> Text -> 10px to prove code_baseline/code_descent never compound.
                    (
                        paragraph_spec(ParagraphType::H1),
                        palette.text_primary,
                        BlockAlign::Left,
                    ),
                    (
                        paragraph_spec(ParagraphType::Text),
                        palette.text_primary,
                        BlockAlign::Left,
                    ),
                ];
                for (spec, ink, align) in cases {
                    let (actual, has_workspace_index) = fonts
                        .prepare_style(&input, container, dpr, &spec, ink, align)
                        .expect("style");
                    assert!(!has_workspace_index);
                    let expected = uncached_style(&input, container, dpr, &spec, ink, align);
                    assert_style_eq(&actual, &expected);
                    let bits_from_style = super::PlainParagraphStyleBits::from_style(
                        &actual,
                        600.0f32.to_bits(),
                        align,
                        (1, 2),
                        3,
                    );
                    let bits_from_template = {
                        let mut cache = fonts.cache.borrow_mut();
                        let (template, _) = cache.ensure_style_template(&input, container, dpr);
                        super::PlainParagraphStyleBits::from_template_and_spec(
                            template,
                            container.font_weight,
                            &spec,
                            ink,
                            600.0f32.to_bits(),
                            align,
                            dpr,
                            (1, 2),
                            3,
                        )
                    };
                    assert!(bits_from_style == bits_from_template);
                    // Static default family keeps pointer identity across clones.
                    if container.font_family.is_none() {
                        assert_eq!(actual.font_family.as_str(), crate::theme::FONT_SANS);
                        assert!(std::ptr::eq(
                            actual.font_family.as_str(),
                            actual.font_family.clone().as_str()
                        ));
                    }
                }
            }
        }
    }
}
