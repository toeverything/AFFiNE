//! Layout and paint builder for `affine:table` blocks (BlockSuite `table/src/consts.ts` &
//! `table-cell.ts:535-543` parity).
//!
//! - Unset `column.width` auto-sizes per column in `[120.0, 240.0]` (`DefaultColumnWidth`..`ColumnMaxWidth`)
//!   based on intrinsic cell text widths; explicit `column.width` uses `w.max(60.0)` (`ColumnMinWidth`).
//! - Total table width is `max-content` (sum of column widths), never stretched to fill the column.
//! - Zero automatic header row grey background or bold weight; cell background priority is
//!   `column.background_color ?? row.background_color ?? default`.
//! - Tables wider than the available container width expose horizontal scrolling via `code_scroll`.

use std::{rc::Rc, sync::Arc};

use blocksuite_playground_doc::read::{RichText, TableData, TextAlign as BlockAlign};
use ui::{FontWeight, Hsla, TextAlign};

use crate::{
    rich_text::{PreparedRichParagraph, RichParagraph, RichParagraphStyle},
    theme::TYPOGRAPHY,
};

use super::{
    BlockBody, CARD_BLOCK_MARGIN, CodeScroll, EditorTypography, FlowKind, FlowPass, FlowRect,
    FlowTextLayout, InlineAlign, InlineBaseline, InlineStyle, Prim, TextSpec, body::TableCellHit,
    layout_inline,
};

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
    pub(super) fn prepare_block_text(
        &self,
        text: &RichText,
        spec: &TextSpec,
        ink: Hsla,
        align: BlockAlign,
    ) -> Option<(PreparedRichParagraph, RichParagraphStyle)> {
        let family = self
            .container_text_style
            .font_family
            .as_ref()
            .map_or_else(|| self.input.font_family(), |family| family.clone().into());
        let has_workspace_index =
            !self.input.page_titles.is_empty() || self.input.doc_directory.is_some();
        let paragraph =
            RichParagraph::prepare_from_delta(&text.delta, self.input.locale, |page_id| {
                let id = crate::directory::EditorDocId::from(page_id);
                let dir = self.input.doc_directory;
                let display = || dir.and_then(|d| d.doc_display(&id)).unwrap_or_default();
                if let Some(title) = self.input.page_titles.get(page_id) {
                    crate::rich_text::ReferenceResolution::Found(title.clone(), display())
                } else if let Some(preview) = dir.and_then(|d| d.doc_preview(&id)) {
                    crate::rich_text::ReferenceResolution::Found(preview.title, display())
                } else if has_workspace_index {
                    crate::rich_text::ReferenceResolution::Deleted
                } else {
                    crate::rich_text::ReferenceResolution::Unknown
                }
            })
            .ok()?;
        let mut style = RichParagraphStyle::from_theme(self.input.theme.mode());
        // Inline code is set 3px below the block's size; its measured box scales
        // with it.
        let code_font_size = (spec.font_size - 3.0).max(8.0);
        let code_scale = code_font_size / style.code_font_size;
        style.code_font_size = code_font_size;
        style.code_baseline *= code_scale;
        style.code_descent *= code_scale;
        let base_weight = match self.container_text_style.font_weight {
            Some(weight) if spec.font_weight <= 400.0 => weight,
            _ => spec.font_weight,
        };
        style.font_family = family;
        style.font_size = spec.font_size;
        style.base_weight = FontWeight(base_weight);
        style.base_italic = self.container_text_style.italic;
        style.line_height = spec.line_height;
        style.baseline_offset = Some(spec.baseline);
        style.letter_spacing = spec.letter_spacing;
        style.align = match align {
            BlockAlign::Left => TextAlign::Left,
            BlockAlign::Center => TextAlign::Center,
            BlockAlign::Right => TextAlign::Right,
        };
        style.text_color = ink;
        style.dpr = self.window.scale_factor();
        Some((paragraph, style))
    }

    pub(super) fn layout_block_text(
        &self,
        prepared: Option<&(PreparedRichParagraph, RichParagraphStyle)>,
        plain: &str,
        spec: &TextSpec,
        ink: Hsla,
        width: f32,
        align: BlockAlign,
    ) -> FlowTextLayout {
        let width = width.max(1.0);
        if let Some((paragraph, style)) = prepared {
            return FlowTextLayout::Rich(Arc::new(paragraph.layout(
                self.window.text_system(),
                style,
                width,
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
                        prepared.as_ref(),
                        &rich.plain,
                        &spec,
                        ink,
                        CELL_MEASURE_WIDTH,
                        block_align,
                    );
                    drop(prepared);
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

        plain.shrink_to_fit();
        BlockBody {
            kind: FlowKind::Table,
            width,
            height,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain,
            prims,
            text: None,
            prefix: None,
            code_scroll,
            pdf_controls: None,
            table_cells,
            caption_slot: None,
        }
    }

    pub(super) fn database_body(
        &mut self,
        block_id: &str,
        data: &blocksuite_playground_doc::read::DatabaseData,
        width: f32,
        phone_calendar_can_add: bool,
    ) -> BlockBody {
        let ui_state = self.database_state.state_for(block_id);
        let offset_at = |ms: i64| self.input.utc_offset_for(ms);
        let cache = self.database_state.cell_cache(block_id);
        let output = crate::database::layout_database_block_cached(
            data,
            &ui_state,
            width,
            self.input.theme,
            self.direction,
            self.input.locale,
            self.input.form_factor,
            self.database_state.mobile_readonly,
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
            width,
            height: output.height,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: output.plain,
            prims,
            text: None,
            prefix: None,
            code_scroll: output.code_scroll,
            pdf_controls: None,
            table_cells: Vec::new(),
            caption_slot: None,
        }
    }
}
