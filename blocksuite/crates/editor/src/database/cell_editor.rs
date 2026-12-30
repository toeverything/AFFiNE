//! In-place cell property editors for `affine:database` (Table & Kanban):
//! validation/parsing for Number, Date, Link, Progress, RichText, Title;
//! rich-text cell layout helpers, and Tab / Shift+Tab navigation across editable cells.

use std::sync::Arc;

use blocksuite_playground_doc::{
    read::{DatabaseColumn, DatabaseData, DatabaseRow, RichText},
    schema::DatabaseCellSpec,
};

use crate::{
    block_flow::{FlowRect, InlineAlign},
    i18n::Key,
    overlays::database_link_url,
    rich_text::{LaidOutRichParagraph, RichParagraph, RichParagraphStyle},
    theme::TYPOGRAPHY,
};

use super::{
    calendar::days_from_civil,
    column_ops::TAG_COLOR_PALETTE,
    format_database_created_time, format_database_date,
    render::{DatabasePrim, DbRenderCtx},
    rich_cell_cache::{CellSlot, ResolvedReference},
};

/// Result of validating and parsing an inline cell draft string for commit.
#[derive(Clone, Debug, PartialEq)]
pub enum ParsedCellInput {
    /// Update the row's `affine:paragraph` title text.
    RowTitle(String),
    /// Update `prop:cells[row_id][col_id]` with this typed CRDT spec.
    Cell(DatabaseCellSpec),
}

/// Whether a column supports direct in-place editing (as opposed to read-only computed columns).
pub fn is_editable_column_type(col_type: &str) -> bool {
    !matches!(col_type, "created-time" | "image")
}

/// Format an existing cell value into its initial editable draft string, handling both explicit
/// schema columns and synthesized virtual `"title"` columns (`col_type == "title"`).
pub fn resolve_initial_cell_draft(
    data: &DatabaseData,
    row: &DatabaseRow,
    column_id: &str,
    col_type: &str,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> String {
    if col_type == "title" {
        return row.title.plain.clone();
    }
    data.columns
        .iter()
        .find(|c| c.id == column_id)
        .map(|col| initial_cell_draft(data, row, col, offset_at_ms))
        .unwrap_or_default()
}

/// Format an existing cell value into its initial editable draft string.
pub fn initial_cell_draft(
    data: &DatabaseData,
    row: &DatabaseRow,
    col: &DatabaseColumn,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> String {
    if col.column_type == "title" {
        return row.title.plain.clone();
    }
    let val = data.cell(&row.row_id, &col.id);
    if col.column_type == "created-time" {
        return row
            .created_at
            .or_else(|| val.and_then(|v| v.as_i64()))
            .filter(|&ts| ts != 0)
            .map(|ts| format_database_created_time(ts, offset_at_ms(ts)))
            .unwrap_or_default();
    }
    let Some(val) = val else {
        return String::new();
    };
    match col.column_type.as_str() {
        "rich-text" | "link" => val.as_str().unwrap_or_default().to_string(),
        "number" => val
            .as_f64()
            .map(|n| {
                if n.fract().abs() < 1e-9 {
                    format!("{n:.0}")
                } else {
                    n.to_string()
                }
            })
            .unwrap_or_default(),
        "progress" => val
            .as_i64()
            .map(|v| v.clamp(0, 100).to_string())
            .unwrap_or_else(|| "0".to_string()),
        "date" => val
            .as_i64()
            .map(|ts| {
                format_database_date(ts, offset_at_ms(ts))
                    .trim_matches(['\u{2066}', '\u{2069}'])
                    .replace('/', "-")
            })
            .unwrap_or_default(),
        _ => val.as_str().unwrap_or_default().to_string(),
    }
}

/// Validate and parse `draft` for `col_type`, returning either a ready-to-commit value or a
/// user-facing inline validation message.
pub fn parse_cell_draft(
    col_type: &str,
    draft: &str,
    offset_at_ms: &dyn Fn(i64) -> i32,
) -> Result<ParsedCellInput, Key> {
    let trimmed = draft.trim();
    match col_type {
        "title" => Ok(ParsedCellInput::RowTitle(draft.to_string())),
        "rich-text" => Ok(ParsedCellInput::Cell(DatabaseCellSpec::RichText(
            draft.to_string(),
        ))),
        "number" => {
            if trimmed.is_empty() {
                return Ok(ParsedCellInput::Cell(DatabaseCellSpec::Null));
            }
            let cleaned: String = trimmed
                .chars()
                .filter(|c| !matches!(c, ',' | '$' | '€' | '£' | '¥' | '₹' | ' '))
                .collect();
            // `parseNumber` drops a trailing `%`, so `50%` stores `50` as in BlockSuite.
            let parsed = cleaned.strip_suffix('%').unwrap_or(&cleaned).parse::<f64>();
            match parsed.ok().filter(|n| n.is_finite()) {
                Some(n) => Ok(ParsedCellInput::Cell(DatabaseCellSpec::Number(n))),
                None => Err(Key::EditorDatabaseCellInvalidNumber),
            }
        }
        "progress" => {
            if trimmed.is_empty() {
                return Ok(ParsedCellInput::Cell(DatabaseCellSpec::Integer(0)));
            }
            let num_str = trimmed.trim_end_matches('%').trim();
            match num_str.parse::<f64>().ok().filter(|n| n.is_finite()) {
                Some(n) => Ok(ParsedCellInput::Cell(DatabaseCellSpec::Integer(
                    (n.round() as i64).clamp(0, 100),
                ))),
                None => Err(Key::EditorDatabaseCellInvalidProgress),
            }
        }
        "date" => {
            if trimmed.is_empty() {
                return Ok(ParsedCellInput::Cell(DatabaseCellSpec::Null));
            }
            parse_date_input_ms(trimmed, offset_at_ms)
                .map(|ms| ParsedCellInput::Cell(DatabaseCellSpec::Integer(ms)))
                .ok_or(Key::EditorDatabaseCellInvalidDate)
        }
        // `LinkCell._setValue`: a valid URL is stored normalized, any other text as typed.
        "link" => Ok(ParsedCellInput::Cell(DatabaseCellSpec::Text(
            database_link_url(draft).unwrap_or_else(|| draft.to_string()),
        ))),
        _ => Ok(ParsedCellInput::Cell(DatabaseCellSpec::Text(
            draft.to_string(),
        ))),
    }
}

/// Parse `YYYY-MM-DD` or `YYYY/MM/DD` into local midnight UTC ms via `offset_at_ms`.
pub fn parse_date_input_ms(raw: &str, offset_at_ms: &dyn Fn(i64) -> i32) -> Option<i64> {
    let trimmed = raw.trim();
    let sep = if trimmed.contains('-') {
        '-'
    } else if trimmed.contains('/') {
        '/'
    } else {
        return None;
    };
    let mut parts = trimmed.split(sep);
    let y: i32 = parts.next()?.trim().parse().ok()?;
    let m: u32 = parts.next()?.trim().parse().ok()?;
    let d: u32 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() || !(1900..=2200).contains(&y) || !(1..=12).contains(&m) {
        return None;
    }
    let max_d = days_in_month_local(y, m);
    if d == 0 || d > max_d {
        return None;
    }
    let day_idx = days_from_civil(y, m, d);
    Some(super::day_index_to_local_midnight_ms(day_idx, offset_at_ms))
}

fn days_in_month_local(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    (days_from_civil(ny, nm, 1) - days_from_civil(year, month, 1)) as u32
}

/// Compute a `0..=100` progress value from a horizontal click/drag ratio inside a progress bar.
pub fn progress_from_bar_x(click_x: f32, bar_x: f32, bar_w: f32) -> i64 {
    if bar_w <= 1.0 {
        return 0;
    }
    let ratio = ((click_x - bar_x) / bar_w).clamp(0.0, 1.0);
    (ratio * 100.0).round() as i64
}

/// Step to the next (`forward = true`) or previous (`forward = false`) editable cell across
/// visible rows and columns (wrapping across rows, skipping non-text-editable columns such as
/// `checkbox`, `created-time`, and `image`).
pub fn next_editable_cell(
    rows: &[DatabaseRow],
    cols: &[(String, String)],
    current_row_id: &str,
    current_col_id: &str,
    forward: bool,
) -> Option<(String, String, String)> {
    let editable_cols: Vec<&(String, String)> = cols
        .iter()
        .filter(|(_, ty)| is_editable_column_type(ty) && ty != "checkbox")
        .collect();
    if rows.is_empty() || editable_cols.is_empty() {
        return None;
    }
    let r_idx = rows.iter().position(|r| r.row_id == current_row_id)?;
    let c_idx = editable_cols
        .iter()
        .position(|(id, _)| id == current_col_id)
        .unwrap_or(0);
    let total = rows.len() * editable_cols.len();
    let flat = r_idx * editable_cols.len() + c_idx;
    let next_flat = if forward {
        (flat + 1) % total
    } else {
        (flat + total - 1) % total
    };
    let next_row = &rows[next_flat / editable_cols.len()];
    let (next_col_id, next_col_type) = editable_cols[next_flat % editable_cols.len()];
    Some((
        next_row.row_id.clone(),
        next_col_id.clone(),
        next_col_type.clone(),
    ))
}

/// Pick the next tag color from the 9-color palette based on existing option count.
pub fn next_tag_color(existing_count: usize) -> &'static str {
    TAG_COLOR_PALETTE[existing_count % TAG_COLOR_PALETTE.len()]
}

#[allow(clippy::too_many_arguments)]
pub(super) fn layout_rich_cell_sized(
    ctx: &DbRenderCtx<'_>,
    rt: &RichText,
    font_size: f32,
    line_height: f32,
    weight: f32,
    ink: ui::Hsla,
    max_width: f32,
    is_active: bool,
    align: InlineAlign,
    cell: (&str, CellSlot<'_>),
) -> Option<Arc<LaidOutRichParagraph>> {
    let style = rich_cell_style(ctx, font_size, line_height, weight, ink, align);
    layout_rich_cell_styled(ctx, rt, &style, max_width, is_active, cell)
}

/// Paragraph style of a database rich cell.
fn rich_cell_style(
    ctx: &DbRenderCtx<'_>,
    font_size: f32,
    line_height: f32,
    weight: f32,
    ink: ui::Hsla,
    align: InlineAlign,
) -> RichParagraphStyle {
    let mut style = RichParagraphStyle::from_theme(ctx.theme.mode());
    let code_font_size = (font_size - 2.0).max(9.0);
    let code_scale = code_font_size / style.code_font_size;
    style.code_font_size = code_font_size;
    style.code_baseline *= code_scale;
    style.code_descent *= code_scale;
    style.font_size = font_size;
    style.base_weight = ui::FontWeight(weight);
    style.line_height = line_height;
    style.align = match align {
        InlineAlign::Left => ui::TextAlign::Left,
        InlineAlign::Center => ui::TextAlign::Center,
        InlineAlign::Right => ui::TextAlign::Right,
    };
    style.text_color = ink;
    style.dpr = ctx.window.scale_factor();
    style
}

/// The active cell always uses fresh geometry for caret and selection.
fn layout_rich_cell_styled(
    ctx: &DbRenderCtx<'_>,
    rt: &RichText,
    style: &RichParagraphStyle,
    max_width: f32,
    is_active: bool,
    (row_id, slot): (&str, CellSlot<'_>),
) -> Option<Arc<LaidOutRichParagraph>> {
    if !is_active && rt.delta.is_empty() && rt.plain.is_empty() {
        return None;
    }
    let max_width = max_width.max(1.0);
    let layout = || {
        let paragraph = RichParagraph::prepare_from_delta(
            &rt.delta,
            ctx.locale,
            |page_id| ResolvedReference::lookup(ctx.page_titles, page_id).into_owned(),
            |_| crate::directory::MentionUserState::Unknown,
        )
        .ok()?;
        Some(Arc::new(paragraph.into_layout(
            ctx.window.text_system(),
            style,
            max_width,
        )))
    };
    if let Some(cache) = ctx.cell_cache.filter(|_| !is_active) {
        cache.borrow_mut().get_or_layout(
            row_id,
            slot,
            rt,
            ctx.page_titles,
            style,
            max_width,
            layout,
        )
    } else {
        layout()
    }
}

/// Paragraph styles of the Table `title` (weight 500) and `rich-text` (weight 400) cells. All
/// rows of one Table view share them.
pub(super) struct TableRichStyles {
    title: RichParagraphStyle,
    body: RichParagraphStyle,
}

impl TableRichStyles {
    pub(super) fn new(ctx: &DbRenderCtx<'_>, align: InlineAlign) -> Self {
        let ink = ctx.palette.text_primary;
        let style = |weight| rich_cell_style(ctx, TYPOGRAPHY.font_sm_px, 20.0, weight, ink, align);
        Self {
            title: style(500.0),
            body: style(400.0),
        }
    }
}

pub(super) const TABLE_TITLE_ICON_SPACE: f32 = 28.0;

/// Pre-lay out rich-text and title cells for one Table row into `layouts`, one slot for each
/// ordered column. Gives the expanded row height (clamped to `[min_row_h, 600.0]`).
pub(super) fn prelayout_table_row_rich_cells(
    ctx: &DbRenderCtx<'_>,
    cols: &[super::column_ops::ResolvedTableCol<'_>],
    ordered_col_indices: &[usize],
    row: &blocksuite_playground_doc::read::DatabaseRow,
    min_row_h: f32,
    styles: &TableRichStyles,
    layouts: &mut Vec<Option<std::sync::Arc<crate::rich_text::LaidOutRichParagraph>>>,
) -> f32 {
    layouts.clear();
    let mut row_h = min_row_h;
    let empty_rt = blocksuite_playground_doc::read::RichText::default();
    for &c_idx in ordered_col_indices {
        let col = &cols[c_idx];
        let title_icon_space = if col.col_type == "title" {
            TABLE_TITLE_ICON_SPACE
        } else {
            0.0
        };
        let inner_w = (col.width - 16.0 - title_icon_space).max(1.0);
        let is_active = ctx
            .ui_state
            .authoring
            .active_cell
            .as_ref()
            .is_some_and(|e| e.row_id == row.row_id && e.column_id == col.id);
        let laid = if col.col_type == "title" {
            layout_rich_cell_styled(
                ctx,
                &row.title,
                &styles.title,
                inner_w,
                is_active,
                (&row.row_id, CellSlot::Title),
            )
        } else if col.col_type == "rich-text" {
            let rt = match ctx.data.cell(&row.row_id, &col.id) {
                Some(blocksuite_playground_doc::read::DatabaseCellValue::RichText(rt)) => Some(rt),
                _ if is_active => Some(&empty_rt),
                _ => None,
            };
            rt.and_then(|rt| {
                layout_rich_cell_styled(
                    ctx,
                    rt,
                    &styles.body,
                    inner_w,
                    is_active,
                    (&row.row_id, CellSlot::Column(&col.id)),
                )
            })
        } else {
            None
        };
        if let Some(ref l) = laid {
            let h = l.lines().len().max(1) as f32 * f32::from(l.line_height());
            row_h = row_h.max((h + 12.0).ceil()).min(600.0);
        }
        layouts.push(laid);
    }
    row_h
}

/// Build a clipped [`DatabasePrim::Rich`] top-aligned to the first `min_row_h` baseline band so
/// single-line and multi-line cells share one crisp horizontal rhythm.
pub(super) fn rich_cell_prim(
    laid: std::sync::Arc<crate::rich_text::LaidOutRichParagraph>,
    inner_x: f32,
    inner_w: f32,
    cell_rect: FlowRect,
    min_row_h: f32,
) -> DatabasePrim {
    rich_cell_prim_with_hit("", "", laid, inner_x, inner_w, cell_rect, min_row_h).0
}

/// Build both the [`DatabasePrim::Rich`] paint primitive and the matching [`TableCellHit`]
/// geometry so `LiveRichCell` caret, selection spans, hit-testing, and IME candidate bounds share
/// one exact `LaidOutRichParagraph` source.
pub(super) fn rich_cell_prim_with_hit(
    row_id: &str,
    column_id: &str,
    laid: std::sync::Arc<crate::rich_text::LaidOutRichParagraph>,
    inner_x: f32,
    inner_w: f32,
    cell_rect: FlowRect,
    min_row_h: f32,
) -> (DatabasePrim, crate::block_flow::TableCellHit) {
    let lh = f32::from(laid.line_height());
    let text_y = cell_rect.y + ((min_row_h - lh) * 0.5).floor().max(1.0);
    let prim = DatabasePrim::Rich {
        x: inner_x,
        y: text_y,
        layout: laid.clone(),
        clip: Some(FlowRect::new(
            inner_x,
            cell_rect.y + 1.0,
            inner_w,
            (cell_rect.h - 2.0).max(1.0),
        )),
    };
    let hit = crate::block_flow::TableCellHit {
        row_id: row_id.to_string(),
        column_id: column_id.to_string(),
        rect: cell_rect,
        text_origin: (inner_x, text_y),
        text: crate::block_flow::FlowTextLayout::Rich(laid),
    };
    (prim, hit)
}

pub(super) fn kanban_rich_cell_prim(
    laid: std::sync::Arc<crate::rich_text::LaidOutRichParagraph>,
    content: FlowRect,
) -> DatabasePrim {
    DatabasePrim::Rich {
        x: content.x,
        y: content.y,
        layout: laid,
        clip: Some(content),
    }
}

/// Use the card's content bounds for paint and edit geometry.
pub(super) fn kanban_active_rich_cell_from_laid(
    row_id: &str,
    column_id: &str,
    laid: std::sync::Arc<crate::rich_text::LaidOutRichParagraph>,
    cell_rect: FlowRect,
    content: FlowRect,
) -> (DatabasePrim, super::DatabaseActiveCellLayout) {
    (
        kanban_rich_cell_prim(laid.clone(), content),
        super::DatabaseActiveCellLayout {
            rect: cell_rect,
            scrolls_x: true,
            cell: Some((row_id.into(), column_id.into())),
            rich_hit: Some(crate::block_flow::TableCellHit {
                row_id: row_id.into(),
                column_id: column_id.into(),
                rect: content,
                text_origin: (content.x, content.y),
                text: crate::block_flow::FlowTextLayout::Rich(laid),
            }),
        },
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{
        DatabaseColumn, DatabaseData, DatabaseRow, DatabaseView, DatabaseViewHeader,
        DatabaseViewMode, RichText,
    };
    use blocksuite_playground_doc::session::PageDocSession;

    use crate::database::{
        DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseAuthoringKey, DatabaseFlowState,
        format_database_created_time, handle_authoring_hit, handle_authoring_key,
        initial_cell_draft, resolve_initial_cell_draft,
    };

    #[test]
    fn synthetic_title_column_initializes_draft_from_row_title_on_click_and_tab() {
        let mut page = PageDocSession::new("page-synth-title", 7).unwrap();
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![DatabaseColumn {
                id: "col-notes".into(),
                name: "Notes".into(),
                column_type: "rich-text".into(),
                data: serde_json::Value::Null,
            }],
            views: vec![DatabaseView {
                id: "v-table".into(),
                name: "Table".into(),
                mode: DatabaseViewMode::Table,
                columns: Vec::new(),
                filter: None,
                sort: None,
                group_by: None,
                group_properties: Vec::new(),
                header: Some(DatabaseViewHeader {
                    title_column: Some("title".into()),
                    ..Default::default()
                }),
                date: None,
                card: None,
                ui: None,
                extra: Default::default(),
            }],
            rows: vec![DatabaseRow {
                row_id: "r1".into(),
                title: RichText {
                    plain: "Synthesized Title Text".into(),
                    delta: Vec::new(),
                },
                created_at: None,
            }],
            cells: Default::default(),
        };
        let utc = |_: i64| 0;
        let titles = BTreeMap::new();
        assert_eq!(
            resolve_initial_cell_draft(&data, &data.rows[0], "title", "title", &utc),
            "Synthesized Title Text"
        );
        let created_col = DatabaseColumn {
            id: "col-created".into(),
            name: "Created Time".into(),
            column_type: "created-time".into(),
            data: serde_json::Value::Null,
        };
        let mut created_row = data.rows[0].clone();
        created_row.created_at = Some(0);
        assert_eq!(
            initial_cell_draft(&data, &created_row, &created_col, &utc),
            ""
        );
        created_row.created_at = Some(1_773_000_000_000);
        assert_eq!(
            initial_cell_draft(&data, &created_row, &created_col, &utc),
            format_database_created_time(1_773_000_000_000, 0)
        );

        let mut states = DatabaseFlowState::default();
        let hit = DatabaseAuthoringHit {
            rect: crate::block_flow::FlowRect::new(0.0, 0.0, 220.0, 36.0),
            kind: DatabaseAuthoringHitKind::EditCell {
                row_id: "r1".into(),
                column_id: "title".into(),
                col_type: "title".into(),
            },
            scrolls_x: true,
        };
        handle_authoring_hit(
            &mut page,
            &mut states,
            "db1",
            &data,
            &hit,
            &utc,
            &std::collections::BTreeMap::new(),
            1,
        )
        .unwrap();
        assert_eq!(
            states
                .state_for("db1")
                .authoring
                .active_cell
                .as_ref()
                .unwrap()
                .draft,
            "Synthesized Title Text"
        );

        // Tab forward to `col-notes`, then Shift+Tab back to synthesized `title` preserves non-empty draft.
        handle_authoring_key(
            &mut page,
            &mut states,
            "db1",
            &data,
            &titles,
            DatabaseAuthoringKey::Tab,
            &utc,
            2,
        )
        .unwrap();
        assert_eq!(
            states
                .state_for("db1")
                .authoring
                .active_cell
                .as_ref()
                .unwrap()
                .column_id,
            "col-notes"
        );
        handle_authoring_key(
            &mut page,
            &mut states,
            "db1",
            &data,
            &titles,
            DatabaseAuthoringKey::ShiftTab,
            &utc,
            3,
        )
        .unwrap();
        let back = states
            .state_for("db1")
            .authoring
            .active_cell
            .clone()
            .unwrap();
        assert_eq!(back.column_id, "title");
        assert_eq!(back.draft, "Synthesized Title Text");

        // Kanban view (`header: None`, no `title` in `data.columns`) also steps back to synthetic `title`.
        let mut kanban_data = data.clone();
        kanban_data.views[0].mode = DatabaseViewMode::Kanban;
        kanban_data.views[0].header = None;
        handle_authoring_key(
            &mut page,
            &mut states,
            "db1",
            &kanban_data,
            &titles,
            DatabaseAuthoringKey::Tab,
            &utc,
            4,
        )
        .unwrap();
        handle_authoring_key(
            &mut page,
            &mut states,
            "db1",
            &kanban_data,
            &titles,
            DatabaseAuthoringKey::ShiftTab,
            &utc,
            5,
        )
        .unwrap();
        let kb_back = states
            .state_for("db1")
            .authoring
            .active_cell
            .clone()
            .unwrap();
        assert_eq!(kb_back.column_id, "title");
        assert_eq!(kb_back.draft, "Synthesized Title Text");
    }
}
