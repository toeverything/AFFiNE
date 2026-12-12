//! Capped (`max-height: 400 px`) subpixel-scrollable `Select` / `Multi-select` dropdown popover
//! for `affine:database` cells.

use blocksuite_playground_doc::read::{DatabaseCellValue, DatabaseData, DatabaseSelectOption};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    scroll::snap_device_pixel,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    authoring::{ActiveCellEditor, DatabaseAuthoringHit, DatabaseAuthoringHitKind},
    cell_editor::next_tag_color,
    render::{DatabasePrim, DbRenderCtx},
    resolve_tag_color,
};

/// Maximum outer height (logical px) for the Database `Select` / `Multi-select` dropdown
/// popover (`maxHeight: 400px; overflowY: auto` in BlockSuite).
pub const SELECT_POPOVER_MAX_HEIGHT: f32 = 400.0;

const SELECT_POP_PAD: f32 = 6.0;
const SELECT_INPUT_H: f32 = 28.0;
const SELECT_ROW_H: f32 = 28.0;
const SELECT_ROW_MIN_VISIBLE_H: f32 = 4.0;
const SELECT_DIV_H: f32 = 1.0;
const SELECT_DIV_GAP: f32 = 4.0;
const SELECT_HEADER_OFFSET: f32 =
    SELECT_POP_PAD + SELECT_INPUT_H + SELECT_DIV_GAP + SELECT_DIV_H + SELECT_DIV_GAP;
const SELECT_CHROME_H: f32 = SELECT_HEADER_OFFSET + SELECT_POP_PAD;
const SELECT_CREATE_SEP_GAP: f32 = 5.0;
pub(super) const SELECT_POPOVER_MIN_LIST_HEIGHT: f32 =
    SELECT_CHROME_H + 2.0 * SELECT_ROW_H + SELECT_CREATE_SEP_GAP;

#[derive(Clone, Copy, Debug)]
struct SelectPopoverLayout {
    show_empty: bool,
    content_h: f32,
    list_h: f32,
    create_section_h: f32,
    create_gap: f32,
    max_scroll: f32,
    total_h: f32,
}

fn filtered_options<'a>(
    options: &'a [DatabaseSelectOption],
    query_lower: &'a str,
) -> impl Iterator<Item = &'a DatabaseSelectOption> {
    options.iter().filter(move |o| {
        query_lower.is_empty() || o.value.to_ascii_lowercase().contains(query_lower)
    })
}

fn compute_select_popover_layout(
    options: &[DatabaseSelectOption],
    query: &str,
    filtered_len: usize,
    selected_len: usize,
    height_limit: f32,
) -> SelectPopoverLayout {
    let body_h = (height_limit - SELECT_CHROME_H).max(0.0);
    let create_requested =
        !query.is_empty() && !options.iter().any(|o| o.value.eq_ignore_ascii_case(query));
    let create_gap = if filtered_len > 0 {
        SELECT_CREATE_SEP_GAP
    } else {
        0.0
    };
    let create_section_h = if create_requested && body_h >= SELECT_ROW_H + create_gap {
        SELECT_ROW_H + create_gap
    } else {
        0.0
    };
    let show_empty = filtered_len == 0 && !create_requested && body_h >= SELECT_ROW_H;
    let list_rows = filtered_len + usize::from(show_empty) + selected_len.div_ceil(2);
    let content_h = list_rows as f32 * SELECT_ROW_H;
    let list_h = content_h.min(body_h - create_section_h);
    let max_scroll = if list_h >= SELECT_ROW_MIN_VISIBLE_H {
        content_h - list_h
    } else {
        0.0
    };
    let total_h = (SELECT_CHROME_H + list_h + create_section_h).min(height_limit);
    SelectPopoverLayout {
        show_empty,
        content_h,
        list_h,
        create_section_h,
        create_gap,
        max_scroll,
        total_h,
    }
}

/// Compute the maximum vertical scroll offset (logical px) for an open `Select` / `Multi-select`
/// popover. Returns `0.0` when all rows fit within [`SELECT_POPOVER_MAX_HEIGHT`].
pub fn select_popover_max_scroll(
    data: &DatabaseData,
    editor: &ActiveCellEditor,
    height_limit: f32,
) -> f32 {
    let Some(column) = data.columns.iter().find(|c| c.id == editor.column_id) else {
        return 0.0;
    };
    let options = column.select_options();
    let query = editor.select_filter.trim();
    let filtered_len = filtered_options(&options, &query.to_ascii_lowercase()).count();
    let selected_len = data
        .cells
        .get(&(editor.row_id.clone(), editor.column_id.clone()))
        .map_or(0, |v| v.as_string_list().len());
    compute_select_popover_layout(&options, query, filtered_len, selected_len, height_limit)
        .max_scroll
}

/// Lay out and paint the picker, returning its card and input bounds in screen space.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_select_popover(
    ctx: &DbRenderCtx<'_>,
    editor: &ActiveCellEditor,
    height_limit: f32,
    fit_option_menu: bool,
    place: impl FnOnce((f32, f32)) -> FlowRect,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> Option<(FlowRect, Option<FlowRect>)> {
    let option_menu = ctx.ui_state.authoring.option_menu.as_ref();
    let fixed_size = (260.0, 144.0_f32.min(height_limit));
    let Some(col) = ctx.data.columns.iter().find(|c| c.id == editor.column_id) else {
        // Keep the fixed menu's pointer shield when the active column disappears.
        option_menu?;
        let bounds = place(fixed_size);
        return (bounds.h >= SELECT_POP_PAD + SELECT_INPUT_H).then_some((bounds, None));
    };
    let options = col.select_options();
    let selected_ids: Vec<String> = ctx
        .data
        .cells
        .get(&(editor.row_id.clone(), editor.column_id.clone()))
        .map(DatabaseCellValue::as_string_list)
        .unwrap_or_default();

    let query = editor.select_filter.trim();
    let query_lower = query.to_ascii_lowercase();
    let filtered: Vec<_> = filtered_options(&options, &query_lower).collect();
    let layout = compute_select_popover_layout(
        &options,
        query,
        filtered.len(),
        selected_ids.len(),
        height_limit,
    );
    let size = if option_menu.is_some() {
        fixed_size
    } else {
        (236.0, layout.total_h)
    };
    let pop_rect = place(size);

    let pop_w = pop_rect.w;
    let pad = SELECT_POP_PAD;
    let input_h = SELECT_INPUT_H;
    let row_h = SELECT_ROW_H;

    let input_rect = FlowRect::new(
        pop_rect.x + pad,
        pop_rect.y + pad,
        (pop_w - 2.0 * pad).max(1.0),
        input_h,
    );
    if input_rect.bottom() > pop_rect.bottom() {
        return None;
    }
    prims.push(DatabasePrim::Quad {
        rect: pop_rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    prims.push(DatabasePrim::Quad {
        rect: input_rect,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.brand),
        radius: 4.0,
        dashed: false,
    });
    if let Some(option_id) = option_menu {
        let fits = |rect: FlowRect| !fit_option_menu || rect.bottom() <= pop_rect.bottom();
        let mut colors = super::column_ops::TAG_COLOR_PALETTE.to_vec();
        colors.extend(["var(--affine-tag-white)", "#bfa889"]);
        for (i, color) in colors.into_iter().enumerate() {
            let size = ((pop_w - 12.0) / 11.0).min(22.0);
            let rect = FlowRect::new(
                input_rect.x + i as f32 * size,
                input_rect.bottom() + 14.0,
                size - 2.0,
                22.0,
            );
            if !fits(rect) {
                continue;
            }
            let (fill, _) = resolve_tag_color(color, ctx.theme);
            prims.push(DatabasePrim::Quad {
                rect,
                fill: Some(fill),
                border: Some(ctx.palette.border),
                radius: 6.0,
                dashed: false,
            });
            authoring_hits.push(DatabaseAuthoringHit {
                rect,
                kind: DatabaseAuthoringHitKind::SelectSaveOption {
                    color: Some(color.into()),
                },
                scrolls_x: false,
            });
        }
        for (i, (label, kind)) in [
            (
                Key::EditorDatabaseSelectSaveName,
                DatabaseAuthoringHitKind::SelectSaveOption { color: None },
            ),
            (
                Key::EditorDatabaseSelectDeleteOption,
                DatabaseAuthoringHitKind::SelectDeleteOption {
                    column_id: editor.column_id.clone(),
                    option_id: option_id.clone(),
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rect = FlowRect::new(
                input_rect.x,
                input_rect.bottom() + 42.0 + i as f32 * 28.0,
                input_rect.w,
                28.0,
            );
            if !fits(rect) {
                continue;
            }
            prims.push(ctx.single_line_clipped(
                label.t(ctx.locale),
                InlineStyle::new(FONT_SANS, 13.0, 500.0, ctx.palette.text_primary),
                rect.x + 6.0,
                rect.y,
                rect.w - 12.0,
                rect.h,
                InlineAlign::Left,
            ));
            authoring_hits.push(DatabaseAuthoringHit {
                rect,
                kind,
                scrolls_x: false,
            });
        }
        return Some((pop_rect, Some(input_rect)));
    }
    if editor.select_filter.is_empty() {
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseSelectSearchPlaceholder.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                400.0,
                ctx.palette.placeholder,
            ),
            input_rect.x + 8.0,
            input_rect.y,
            (input_rect.w - 16.0).max(1.0),
            input_h,
            InlineAlign::Left,
        ));
    }

    let list_top = pop_rect.y + SELECT_HEADER_OFFSET;
    let list_h = layout.list_h;
    let list_bottom = list_top + list_h;
    let content_h = layout.content_h;
    let max_scroll = layout.max_scroll;
    let scroll_y = ctx
        .ui_state
        .authoring
        .select_scroll_y
        .clamp(0.0, max_scroll);
    let paint_scroll = snap_device_pixel(scroll_y, ctx.window.scale_factor());
    let scrollbar_gutter = if max_scroll > 0.0 { 6.0 } else { 0.0 };
    let row_w = (pop_w - 2.0 * pad - scrollbar_gutter).max(1.0);

    let mut ry = list_top - paint_scroll;
    for pair in selected_ids.chunks(2) {
        for (i, id) in pair.iter().enumerate() {
            let opt = options.iter().find(|o| &o.id == id || &o.value == id);
            let chip_w = row_w * 0.5 - 3.0;
            let visible_top = (ry + 2.0).max(list_top);
            let visible_bottom = (ry + row_h - 2.0).min(list_bottom);
            if visible_bottom <= visible_top {
                continue;
            }
            let chip = FlowRect::new(
                pop_rect.x + pad + i as f32 * (chip_w + 3.0),
                visible_top,
                chip_w,
                visible_bottom - visible_top,
            );
            let (bg, ink) = resolve_tag_color(opt.map_or("", |o| o.color.as_str()), ctx.theme);
            prims.push(DatabasePrim::Quad {
                rect: chip,
                fill: Some(bg),
                border: None,
                radius: 5.0,
                dashed: false,
            });
            let style = InlineStyle::new(FONT_SANS, 12.0, 500.0, ink);
            let (_, layout) = ctx.truncate_text(
                opt.map_or(id.as_str(), |o| o.value.as_str()),
                style.clone(),
                (chip_w - 28.0).max(1.0),
                row_h,
            );
            prims.push(DatabasePrim::Text {
                x: chip.x + 6.0,
                y: ry,
                layout,
                clip: Some(chip),
            });
            if chip.h < 14.0 {
                continue;
            }
            let close = FlowRect::new(chip.right() - 22.0, chip.y, 22.0, chip.h);
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(
                    close.x + (close.w - 14.0) * 0.5,
                    close.y + (close.h - 14.0) * 0.5,
                    14.0,
                    14.0,
                ),
                icon: IconPaint::from_def(&ui_tokens::icons::CLOSE),
                color: ctx.palette.icon,
            });
            authoring_hits.push(DatabaseAuthoringHit {
                rect: close,
                kind: DatabaseAuthoringHitKind::SelectToggleOption {
                    row_id: editor.row_id.clone(),
                    column_id: editor.column_id.clone(),
                    option_id: id.clone(),
                },
                scrolls_x: false,
            });
        }
        ry += row_h;
    }
    if layout.show_empty && ry >= list_top && ry + row_h <= list_bottom {
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseSelectNoOptions.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                400.0,
                ctx.palette.text_secondary,
            ),
            pop_rect.x + pad + 8.0,
            ry,
            (row_w - 16.0).max(1.0),
            row_h,
            InlineAlign::Left,
        ));
    } else if list_h > 0.0 {
        for opt in filtered {
            let row_rect = FlowRect::new(pop_rect.x + pad, ry, row_w, row_h);
            ry += row_h;
            if row_rect.bottom() <= list_top || row_rect.y >= list_bottom {
                continue;
            }
            let vis_top = row_rect.y.max(list_top);
            let vis_bot = row_rect.bottom().min(list_bottom);
            let vis_h = (vis_bot - vis_top).max(0.0);
            if vis_h < SELECT_ROW_MIN_VISIBLE_H {
                continue;
            }
            let is_selected = selected_ids
                .iter()
                .any(|id| id == &opt.id || id == &opt.value);
            if is_selected {
                prims.push(DatabasePrim::Quad {
                    rect: FlowRect::new(row_rect.x, vis_top, row_rect.w, vis_h),
                    fill: Some(ctx.palette.hover),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
            }
            let (bg, ink) = resolve_tag_color(&opt.color, ctx.theme);
            let pill_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ink);
            let max_pill_w = (row_rect.w - 58.0).max(32.0);
            let (_, pill_layout) =
                ctx.truncate_text(&opt.value, pill_style, (max_pill_w - 12.0).max(1.0), 20.0);
            let pill_w = (pill_layout.content_width().ceil() + 12.0).min(max_pill_w);
            let pill_rect = FlowRect::new(row_rect.x + 6.0, row_rect.y + 4.0, pill_w, 20.0);
            let pill_top = pill_rect.y.max(list_top);
            let pill_bot = pill_rect.bottom().min(list_bottom);
            if pill_bot > pill_top {
                prims.push(DatabasePrim::Quad {
                    rect: FlowRect::new(pill_rect.x, pill_top, pill_rect.w, pill_bot - pill_top),
                    fill: Some(bg),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
                prims.push(DatabasePrim::Text {
                    x: pill_rect.x + 6.0,
                    y: pill_rect.y,
                    layout: pill_layout,
                    clip: Some(FlowRect::new(
                        pill_rect.x + 4.0,
                        pill_top,
                        (pill_rect.w - 8.0).max(1.0),
                        (pill_bot - pill_top).max(1.0),
                    )),
                });
                let select_hit_rect =
                    FlowRect::new(row_rect.x, vis_top, (row_rect.w - 26.0).max(1.0), vis_h);
                authoring_hits.push(DatabaseAuthoringHit {
                    rect: select_hit_rect,
                    kind: DatabaseAuthoringHitKind::SelectToggleOption {
                        row_id: editor.row_id.clone(),
                        column_id: editor.column_id.clone(),
                        option_id: opt.id.clone(),
                    },
                    scrolls_x: false,
                });
            }

            if is_selected && row_rect.y + 7.0 >= list_top && row_rect.y + 21.0 <= list_bottom {
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(row_rect.right() - 42.0, row_rect.y + 7.0, 14.0, 14.0),
                    icon: IconPaint::from_def(&ui_tokens::icons::CHECKBOX_CHECKED_LINEAR),
                    color: ctx.palette.brand,
                });
            }

            let del_top = (row_rect.y + 3.0).max(list_top);
            let del_bot = (row_rect.y + 25.0).min(list_bottom);
            let del_h = (del_bot - del_top).max(0.0);
            let del_rect = FlowRect::new(row_rect.right() - 24.0, del_top, 22.0, del_h);
            let more_visible =
                del_h > 0.0 && row_rect.y + 6.0 >= list_top && row_rect.y + 22.0 <= list_bottom;
            if more_visible {
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(row_rect.right() - 21.0, row_rect.y + 6.0, 16.0, 16.0),
                    icon: IconPaint::from_def(&ui_tokens::icons::MORE_HORIZONTAL),
                    color: ctx.palette.icon,
                });
            }

            if more_visible {
                authoring_hits.push(DatabaseAuthoringHit {
                    rect: del_rect,
                    kind: DatabaseAuthoringHitKind::SelectOptionMenu {
                        option_id: opt.id.clone(),
                    },
                    scrolls_x: false,
                });
            }
        }
    }

    if layout.create_section_h > 0.0 {
        let create_w = (pop_w - 2.0 * pad).max(1.0);
        if layout.create_gap > 0.0 {
            prims.push(DatabasePrim::Quad {
                rect: FlowRect::new(pop_rect.x + pad, list_bottom + 2.0, create_w, 1.0),
                fill: Some(ctx.palette.border),
                border: None,
                radius: 0.0,
                dashed: false,
            });
        }
        let create_y = list_bottom + layout.create_gap;
        let create_rect = FlowRect::new(pop_rect.x + pad, create_y, create_w, row_h);
        prims.push(DatabasePrim::Quad {
            rect: create_rect,
            fill: Some(ctx.palette.background_secondary),
            border: None,
            radius: 4.0,
            dashed: false,
        });
        let color = next_tag_color(options.len());
        let (bg, ink) = resolve_tag_color(color, ctx.theme);
        prims.push(ctx.single_line_clipped(
            Key::EditorCommonCreate.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                500.0,
                ctx.palette.text_secondary,
            ),
            create_rect.x + 6.0,
            create_rect.y,
            44.0,
            row_h,
            InlineAlign::Left,
        ));
        let pill_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ink);
        let max_pw = (create_rect.w - 60.0).max(24.0);
        let (_, pill_layout) = ctx.truncate_text(query, pill_style, (max_pw - 12.0).max(1.0), 20.0);
        let pw = (pill_layout.content_width().ceil() + 12.0).min(max_pw);
        let pill_rect = FlowRect::new(create_rect.x + 52.0, create_rect.y + 4.0, pw, 20.0);
        prims.push(DatabasePrim::Quad {
            rect: pill_rect,
            fill: Some(bg),
            border: None,
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Text {
            x: pill_rect.x + 6.0,
            y: pill_rect.y,
            layout: pill_layout,
            clip: Some(FlowRect::new(
                pill_rect.x + 4.0,
                pill_rect.y,
                (pill_rect.w - 8.0).max(1.0),
                pill_rect.h,
            )),
        });
        authoring_hits.push(DatabaseAuthoringHit {
            rect: create_rect,
            kind: DatabaseAuthoringHitKind::SelectCreateOption {
                row_id: editor.row_id.clone(),
                column_id: editor.column_id.clone(),
                label: query.to_string(),
                color: color.to_string(),
            },
            scrolls_x: false,
        });
    }

    if max_scroll > 0.0 {
        let thumb_w = 4.0_f32;
        let thumb_h = ((list_h / content_h) * list_h).clamp(24.0_f32.min(list_h), list_h);
        let travel = (list_h - thumb_h).max(0.0);
        let thumb_top = list_top
            + snap_device_pixel((scroll_y / max_scroll) * travel, ctx.window.scale_factor());
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(
                pop_rect.right() - pad - thumb_w,
                thumb_top,
                thumb_w,
                thumb_h,
            ),
            fill: Some(ctx.palette.text_secondary.opacity(0.45)),
            border: None,
            radius: thumb_w * 0.5,
            dashed: false,
        });
    }

    Some((pop_rect, Some(input_rect)))
}

pub(super) fn close_option_menu(flow: &mut super::DatabaseFlowState, block: &str) {
    let auth = flow.authoring_mut(block);
    auth.option_menu = None;
    if let Some(ed) = auth.active_cell.as_mut() {
        ed.select_filter.clear();
    }
}

pub(super) fn save_option(
    page: &mut blocksuite_playground_doc::session::PageDocSession,
    flow: &mut super::DatabaseFlowState,
    block: &str,
    data: &DatabaseData,
    color: Option<&str>,
    now: u64,
) -> blocksuite_playground_doc::DocResult<super::AuthoringActionResult> {
    let auth = &flow.state_for(block).authoring;
    let mut mutated = false;
    if let Some(ed) = &auth.active_cell
        && let Some(id) = &auth.option_menu
        && let Some(opt) = data
            .columns
            .iter()
            .find(|c| c.id == ed.column_id)
            .and_then(|c| c.select_options().into_iter().find(|o| o.id == *id))
    {
        // A color swatch on an untyped name writes only the color: the name stays the live
        // one, so a peer's rename that arrived while the menu was open survives. A typed name
        // goes out with the swatch color, or with the live color on `Enter` / `Save name`.
        let name_typed = ed.select_filter.trim() != auth.option_menu_name.trim();
        let label = if color.is_some() && !name_typed {
            opt.value.as_str()
        } else {
            ed.select_filter.trim()
        };
        let color = color.unwrap_or(&opt.color);
        if !label.is_empty() && (label != opt.value || color != opt.color) {
            mutated = page
                .upsert_database_select_option(block, &ed.column_id, id, label, color, now)?
                .is_some();
        }
    }
    close_option_menu(flow, block);
    Ok(super::AuthoringActionResult {
        handled: true,
        doc_mutated: mutated,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::read::{DatabaseColumn, DatabaseData, RichText};
    use serde_json::json;
    use ui::{AppContext, Application, Direction, HeadlessPlatform, WindowOptions};

    use super::*;
    use crate::{
        block_flow::FormFactor,
        database::{DatabaseUiState, view_tabs::default_table_view},
        theme::PlaygroundTheme,
    };

    #[test]
    fn select_popover_hits_follow_visible_labels_and_more_icons() {
        let options: Vec<_> = (0..20)
            .map(|i| json!({ "id": format!("opt-{i}"), "value": format!("Option {i}"), "color": "var(--affine-tag-blue)" }))
            .collect();
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![DatabaseColumn {
                id: "col-status".into(),
                name: "Status".into(),
                column_type: "select".into(),
                data: json!({ "options": options }),
            }],
            views: vec![default_table_view(crate::i18n::Locale::En)],
            cells: BTreeMap::new(),
            rows: Vec::new(),
        };
        let editor = ActiveCellEditor {
            row_id: "row-1".into(),
            column_id: "col-status".into(),
            col_type: "select".into(),
            draft: String::new(),
            error: None,
            select_filter: String::new(),
            calendar_day_index: None,
        };
        let titles = BTreeMap::new();
        let theme = PlaygroundTheme::Light;
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).expect("register fonts");
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .expect("open window");

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let mut ui_state = DatabaseUiState::default();
                let mut run_pass = |scroll_y: f32, height_limit: f32| {
                    ui_state.authoring.select_scroll_y = scroll_y;
                    let ctx = DbRenderCtx {
                        cell_cache: None,
                        data: &data,
                        view: &data.views[0],
                        rows: &[],
                        selectable_rows: &[],
                        ui_state: &ui_state,
                        theme,
                        palette: theme.palette(),
                        direction: Direction::Ltr,
                        locale: crate::i18n::Locale::En,
                        form_factor: FormFactor::Desktop,
                        width: 600.0,
                        mobile_readonly: false,
                        now_ms: 0,
                        offset_at_ms: &|_| 0,
                        page_titles: &titles,
                        pointer_in_view: None,
                        window,
                    };
                    let mut prims = Vec::new();
                    let mut hits = Vec::new();
                    layout_select_popover(
                        &ctx,
                        &editor,
                        height_limit,
                        false,
                        |(width, height)| FlowRect::new(40.0, 40.0, width, height),
                        &mut prims,
                        &mut hits,
                    )
                    .unwrap();
                    let more_icons = prims
                        .iter()
                        .filter(|p| {
                            matches!(
                                p,
                                DatabasePrim::Icon { icon, .. }
                                    if icon.key() == ui_tokens::icons::MORE_HORIZONTAL.name
                            )
                        })
                        .count();
                    let menu_hits: Vec<String> = hits
                        .iter()
                        .filter_map(|h| match &h.kind {
                            DatabaseAuthoringHitKind::SelectOptionMenu { option_id } => {
                                Some(option_id.clone())
                            }
                            _ => None,
                        })
                        .collect();
                    let first_toggle = hits.iter().any(|hit| {
                        matches!(&hit.kind, DatabaseAuthoringHitKind::SelectToggleOption { option_id, .. }
                            if option_id == "opt-0")
                    });
                    (more_icons, menu_hits, first_toggle)
                };

                for (height_limit, first_toggle) in [(53.0, false), (54.0, true)] {
                    let (icons, menus, toggle) = run_pass(0.0, height_limit);
                    assert_eq!(toggle, first_toggle);
                    assert_eq!(icons, 0);
                    assert!(menus.is_empty());
                }

                // At scroll_y = 10.0, opt-0 top is clipped past row_rect.y + 6.0 < list_top:
                // neither the MoreHorizontalIcon nor SelectOptionMenu hit is emitted for opt-0.
                let (icons_clipped, hits_clipped, _) = run_pass(10.0, SELECT_POPOVER_MAX_HEIGHT);
                assert_eq!(icons_clipped, hits_clipped.len());
                assert!(!hits_clipped.iter().any(|id| id == "opt-0"));

                // Scrolling back to 0.0 restores both the MoreHorizontalIcon and hit for opt-0.
                let (icons_restored, hits_restored, _) = run_pass(0.0, SELECT_POPOVER_MAX_HEIGHT);
                assert_eq!(icons_restored, hits_restored.len());
                assert!(hits_restored.iter().any(|id| id == "opt-0"));
            })
            .expect("update window");
        });
    }
}
