//! Option edit submenu (rename, delete, recolor) for `Select` / `Multi-select` tag pickers,
//! aligned 1:1 with BlockSuite `0.27.5` `MultiTagSelect._clickItemOption` and `colors.ts`.

use blocksuite_playground_doc::read::{DatabaseColumn, DatabaseData};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    scroll::snap_device_pixel,
    theme::{FONT_SANS, IconPaint},
};

use super::{
    ActiveCellEditor, AuthoringActionResult, DatabaseAuthoringHit, DatabaseAuthoringHitKind,
    DatabaseFlowState, DatabasePopoverSnapshotNode, DatabasePrim, DbRenderCtx, OPTION_MENU_INPUT_H,
    OPTION_MENU_PAD, SELECT_ROW_MIN_VISIBLE_H, SelectPopoverOutput, resolve_tag_color, token_color,
};

const OPTION_MENU_WIDTH: f32 = 260.0;
const OPTION_MENU_ROW_H: f32 = 30.0;
const OPTION_MENU_ROW_GAP: f32 = 4.0;
const OPTION_MENU_ROW_STRIDE: f32 = OPTION_MENU_ROW_H + OPTION_MENU_ROW_GAP;
const OPTION_MENU_DIV_MARGIN: f32 = 4.0;
const OPTION_MENU_DIV_H: f32 = 1.0;
const OPTION_MENU_FONT_PX: f32 = 14.0;
const OPTION_MENU_SWATCH_SIZE: f32 = 20.0;
const OPTION_MENU_ICON_SIZE: f32 = 16.0;

/// Exact 10 tag colors from BlockSuite `0.27.5` `data-view/src/core/component/tags/colors.ts`.
pub(super) const OPTION_MENU_COLORS: [(&str, &str, Key); 10] = [
    (
        "var(--affine-v2-chip-label-red)",
        "var(--affine-tag-red)",
        Key::EditorEdgelessColorRed,
    ),
    (
        "var(--affine-v2-chip-label-magenta)",
        "var(--affine-tag-pink)",
        Key::EditorEdgelessColorMagenta,
    ),
    (
        "var(--affine-v2-chip-label-orange)",
        "var(--affine-tag-orange)",
        Key::EditorEdgelessColorOrange,
    ),
    (
        "var(--affine-v2-chip-label-yellow)",
        "var(--affine-tag-yellow)",
        Key::EditorEdgelessColorYellow,
    ),
    (
        "var(--affine-v2-chip-label-green)",
        "var(--affine-tag-green)",
        Key::EditorEdgelessColorGreen,
    ),
    (
        "var(--affine-v2-chip-label-teal)",
        "var(--affine-tag-teal)",
        Key::EditorTableAxisMenuColorTeal,
    ),
    (
        "var(--affine-v2-chip-label-blue)",
        "var(--affine-tag-blue)",
        Key::EditorEdgelessColorBlue,
    ),
    (
        "var(--affine-v2-chip-label-purple)",
        "var(--affine-tag-purple)",
        Key::EditorEdgelessColorPurple,
    ),
    (
        "var(--affine-v2-chip-label-grey)",
        "var(--affine-tag-gray)",
        Key::EditorEdgelessColorGrey,
    ),
    (
        "var(--affine-v2-chip-label-white)",
        "var(--affine-tag-white)",
        Key::EditorEdgelessColorWhite,
    ),
];

pub fn option_menu_color_at(index: usize) -> Option<&'static str> {
    OPTION_MENU_COLORS.get(index).map(|(color, _, _)| *color)
}

/// Advance or retreat `option_menu_active_index` strictly within the actions actually present in
/// the current viewport layout (`None` = rename input, `Some(0)` = `Delete`, `Some(1..=10)` =
/// color rows).
pub fn step_option_menu_active_index(
    current: Option<usize>,
    is_down: bool,
    has_delete: bool,
    has_colors: bool,
) -> Option<usize> {
    // Never clamp a stale color focus down onto `Delete` (`Some(0)`) if the viewport shrank and
    // hid the color list; clear focus instead so a following `Enter` cannot accidentally delete.
    if matches!(current, Some(cur) if cur >= 1) && !has_colors {
        return None;
    }
    let max_idx = if has_colors {
        OPTION_MENU_COLORS.len()
    } else if has_delete {
        0
    } else {
        return None;
    };
    let min_idx = if has_delete { 0 } else { 1 };
    if is_down {
        Some(match current {
            None => min_idx,
            Some(cur) if cur < min_idx => min_idx,
            Some(cur) => (cur + 1).min(max_idx),
        })
    } else {
        match current {
            None => None,
            Some(cur) if cur <= min_idx => None,
            Some(cur) => Some((cur - 1).min(max_idx)),
        }
    }
}

/// Keep color row `row_index` (`0..OPTION_MENU_COLORS.len()`) scrolled within the visible color
/// list band using `OPTION_MENU_ROW_H` and `OPTION_MENU_ROW_STRIDE`.
pub fn keep_option_menu_row_visible(
    row_index: usize,
    visible_list_h: f32,
    max_scroll: f32,
    scroll_y: f32,
) -> f32 {
    if max_scroll <= 0.0 || visible_list_h <= 0.0 || row_index >= OPTION_MENU_COLORS.len() {
        return 0.0;
    }
    let row_top = row_index as f32 * OPTION_MENU_ROW_STRIDE;
    let row_bottom = row_top + OPTION_MENU_ROW_H;
    let mut next = scroll_y.clamp(0.0, max_scroll);
    if row_top < next {
        next = row_top;
    } else if row_bottom > next + visible_list_h {
        next = row_bottom - visible_list_h;
    }
    next.clamp(0.0, max_scroll)
}

fn option_color_matches(stored: &str, v2: &str, legacy: &str) -> bool {
    let trimmed = stored.trim();
    trimmed == v2 || trimmed == legacy
}

fn option_menu_full_height() -> f32 {
    let colors_h = OPTION_MENU_COLORS.len() as f32 * OPTION_MENU_ROW_H
        + (OPTION_MENU_COLORS.len().saturating_sub(1)) as f32 * OPTION_MENU_ROW_GAP;
    OPTION_MENU_PAD
        + OPTION_MENU_INPUT_H
        + OPTION_MENU_ROW_GAP
        + OPTION_MENU_ROW_H
        + OPTION_MENU_DIV_MARGIN * 2.0
        + OPTION_MENU_DIV_H
        + colors_h
        + OPTION_MENU_PAD
}

#[allow(clippy::too_many_arguments)]
pub(super) fn layout_option_menu(
    ctx: &DbRenderCtx<'_>,
    col: &DatabaseColumn,
    editor: &ActiveCellEditor,
    option_id: &str,
    max_width: f32,
    height_limit: f32,
    fit_option_menu: bool,
    place: impl FnOnce((f32, f32)) -> FlowRect,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
    snapshots: &mut Vec<DatabasePopoverSnapshotNode>,
) -> Option<SelectPopoverOutput> {
    let full_h = option_menu_full_height();
    let desired_size = (
        OPTION_MENU_WIDTH.min(max_width),
        full_h.min(height_limit.max(0.0)),
    );
    let pop_rect = place(desired_size);
    let pad = OPTION_MENU_PAD;
    let content_w = (pop_rect.w - 2.0 * pad).max(1.0);
    let input_rect = FlowRect::new(
        pop_rect.x + pad,
        pop_rect.y + pad,
        content_w,
        OPTION_MENU_INPUT_H,
    );
    if input_rect.bottom() + pad > pop_rect.bottom() {
        return None;
    }

    let panel_bg = token_color(
        ctx,
        "--affine-v2-layer-background-overlayPanel",
        ctx.palette.panel,
    );
    let border = ctx.inside_border();
    prims.push(DatabasePrim::Quad {
        rect: pop_rect,
        fill: Some(panel_bg),
        border: Some(border),
        radius: 8.0,
        dashed: false,
    });
    let active_index = ctx.ui_state.authoring.option_menu_active_index;
    let input_border = if active_index.is_none() {
        ctx.palette.brand
    } else {
        border
    };
    prims.push(DatabasePrim::Quad {
        rect: input_rect,
        fill: Some(ctx.palette.background),
        border: Some(input_border),
        radius: 4.0,
        dashed: false,
    });
    if editor.select_filter.is_empty() {
        let placeholder = Key::EditorCommonUntitled.t(ctx.locale);
        prims.push(ctx.single_line_clipped(
            placeholder,
            InlineStyle::new(
                FONT_SANS,
                OPTION_MENU_FONT_PX,
                400.0,
                ctx.palette.text_secondary,
            ),
            input_rect.x + 6.0,
            input_rect.y,
            (input_rect.w - 12.0).max(1.0),
            input_rect.h,
            InlineAlign::Left,
        ));
    }
    snapshots.push(DatabasePopoverSnapshotNode {
        suffix: "select.option_menu".into(),
        rect: pop_rect,
        text: None,
        focused: false,
        ..Default::default()
    });
    snapshots.push(DatabasePopoverSnapshotNode {
        suffix: "select.option_menu.input".into(),
        rect: input_rect,
        text: Some(editor.select_filter.clone()),
        focused: active_index.is_none(),
        ..Default::default()
    });

    let inner_bottom = pop_rect.bottom() - pad;
    let fits = |rect: FlowRect| !fit_option_menu || rect.bottom() <= inner_bottom + 0.5;

    // `Delete` destructive action row (`menu.action({ name: 'Delete', prefix: DeleteIcon(), class: 'delete-item' })`).
    let delete_rect = FlowRect::new(
        input_rect.x,
        input_rect.bottom() + OPTION_MENU_ROW_GAP,
        content_w,
        OPTION_MENU_ROW_H,
    );
    if fits(delete_rect) && delete_rect.bottom() <= inner_bottom + 0.5 {
        let delete_active = active_index == Some(0);
        let (mut bg, mut icon_color, mut ink) = if active_index.is_some() {
            (None, ctx.palette.icon, ctx.palette.text_primary)
        } else {
            ctx.menu_item_colors(delete_rect, true)
        };
        if delete_active && bg.is_none() {
            let error_ink = ctx
                .theme
                .css_var("--affine-v2-status-error")
                .unwrap_or(ctx.palette.error);
            let error_bg = ctx
                .theme
                .css_var("--affine-background-error-color")
                .unwrap_or(ctx.palette.error_background);
            bg = Some(error_bg);
            icon_color = error_ink;
            ink = error_ink;
        }
        if let Some(fill) = bg {
            prims.push(DatabasePrim::Quad {
                rect: delete_rect,
                fill: Some(fill),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                delete_rect.x + 6.0,
                delete_rect.y + (OPTION_MENU_ROW_H - OPTION_MENU_ICON_SIZE) * 0.5,
                OPTION_MENU_ICON_SIZE,
                OPTION_MENU_ICON_SIZE,
            ),
            icon: IconPaint::from_def(&ui_tokens::icons::DELETE),
            color: icon_color,
        });
        let delete_label = Key::EditorCommonDelete.t(ctx.locale);
        prims.push(ctx.single_line_clipped(
            delete_label,
            InlineStyle::new(FONT_SANS, OPTION_MENU_FONT_PX, 400.0, ink),
            delete_rect.x + 30.0,
            delete_rect.y,
            (delete_rect.w - 36.0).max(1.0),
            delete_rect.h,
            InlineAlign::Left,
        ));
        authoring_hits.push(DatabaseAuthoringHit {
            rect: delete_rect,
            kind: DatabaseAuthoringHitKind::SelectDeleteOption {
                column_id: editor.column_id.clone(),
                option_id: option_id.to_string(),
            },
            scrolls_x: false,
        });
        snapshots.push(DatabasePopoverSnapshotNode {
            suffix: "select.option_menu.delete".into(),
            rect: delete_rect,
            text: Some(delete_label.to_string()),
            focused: delete_active,
            ..Default::default()
        });
    } else {
        return Some(SelectPopoverOutput {
            bounds: pop_rect,
            input_rect: Some(input_rect),
            max_scroll: 0.0,
            list_h: 0.0,
            filtered_len: 0,
            hit_nav_indices: Vec::new(),
        });
    }

    // Color group divider + scrollable 10-color list (`menu.group({ name: 'color', items })`).
    let div_y = delete_rect.bottom() + OPTION_MENU_DIV_MARGIN;
    let list_top = div_y + OPTION_MENU_DIV_H + OPTION_MENU_DIV_MARGIN;
    let visible_list_h = (inner_bottom - list_top).max(0.0);
    if visible_list_h < OPTION_MENU_ROW_H {
        return Some(SelectPopoverOutput {
            bounds: pop_rect,
            input_rect: Some(input_rect),
            max_scroll: 0.0,
            list_h: 0.0,
            filtered_len: 0,
            hit_nav_indices: Vec::new(),
        });
    }

    prims.push(DbRenderCtx::hairline(
        FlowRect::new(input_rect.x, div_y, content_w, OPTION_MENU_DIV_H),
        border,
    ));

    let list_bottom = inner_bottom;
    let total_list_h = OPTION_MENU_COLORS.len() as f32 * OPTION_MENU_ROW_H
        + (OPTION_MENU_COLORS.len().saturating_sub(1)) as f32 * OPTION_MENU_ROW_GAP;
    let max_scroll = (total_list_h - visible_list_h).max(0.0);
    let raw_scroll_y = ctx
        .ui_state
        .authoring
        .select_scroll_y
        .clamp(0.0, max_scroll);
    let scale = ctx.window.scale_factor();
    let scroll_y =
        resolve_option_menu_scroll_y(list_top, list_bottom, scale, raw_scroll_y, max_scroll);
    let scrollbar_gutter = if max_scroll > 0.0 { 6.0 } else { 0.0 };
    let row_w = (content_w - scrollbar_gutter).max(1.0);
    let current_color = col
        .select_options()
        .into_iter()
        .find(|o| o.id == option_id)
        .map(|o| o.color)
        .unwrap_or_default();
    let is_touch = ctx.form_factor.is_touch_form_factor();

    for (i, &(color, old_color, label_key)) in OPTION_MENU_COLORS.iter().enumerate() {
        let row_y = snap_device_pixel(
            list_top + i as f32 * OPTION_MENU_ROW_STRIDE - scroll_y,
            ctx.window.scale_factor(),
        );
        let row_rect = FlowRect::new(input_rect.x, row_y, row_w, OPTION_MENU_ROW_H);
        if row_rect.bottom() <= list_top || row_rect.y >= list_bottom {
            continue;
        }
        let vis_top = row_rect.y.max(list_top);
        let vis_bot = row_rect.bottom().min(list_bottom);
        let vis_h = (vis_bot - vis_top).max(0.0);
        let swatch_rect = FlowRect::new(
            row_rect.x + 4.0,
            row_rect.y + (OPTION_MENU_ROW_H - OPTION_MENU_SWATCH_SIZE) * 0.5,
            OPTION_MENU_SWATCH_SIZE,
            OPTION_MENU_SWATCH_SIZE,
        );
        if vis_h < SELECT_ROW_MIN_VISIBLE_H
            || swatch_rect.y < list_top
            || swatch_rect.bottom() > list_bottom
        {
            continue;
        }
        let vis_row = FlowRect::new(row_rect.x, vis_top, row_w, vis_h);
        let kb_active = active_index == Some(i + 1);
        let hovered = active_index.is_none()
            && !is_touch
            && ctx
                .pointer_in_view
                .is_some_and(|p| vis_row.contains(p.x.into(), p.y.into()));
        if hovered || kb_active {
            prims.push(DatabasePrim::Quad {
                rect: vis_row,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        let (fill, _) = resolve_tag_color(color, ctx.theme);
        prims.push(DatabasePrim::Quad {
            rect: swatch_rect,
            fill: Some(fill),
            border: Some(border),
            radius: OPTION_MENU_SWATCH_SIZE * 0.5,
            dashed: false,
        });
        let selected = option_color_matches(&current_color, color, old_color);
        let name = label_key.t(ctx.locale);
        let trailing_reserve = if selected { 28.0 } else { 8.0 };
        let text_w = (row_w - 32.0 - trailing_reserve).max(1.0);
        let (_, text_layout) = ctx.truncate_text(
            name,
            InlineStyle::new(
                FONT_SANS,
                OPTION_MENU_FONT_PX,
                400.0,
                ctx.palette.text_primary,
            ),
            text_w,
            row_rect.h,
        );
        prims.push(DatabasePrim::Text {
            x: row_rect.x + 32.0,
            y: row_rect.y,
            layout: text_layout,
            clip: Some(FlowRect::new(row_rect.x + 32.0, vis_top, text_w, vis_h)),
        });
        if selected {
            let icon_rect = FlowRect::new(
                row_rect.right() - OPTION_MENU_ICON_SIZE - 6.0,
                row_rect.y + (OPTION_MENU_ROW_H - OPTION_MENU_ICON_SIZE) * 0.5,
                OPTION_MENU_ICON_SIZE,
                OPTION_MENU_ICON_SIZE,
            );
            if icon_rect.y >= list_top - 0.5 && icon_rect.bottom() <= list_bottom + 0.5 {
                prims.push(DatabasePrim::Icon {
                    rect: icon_rect,
                    icon: IconPaint::from_def(&ui_tokens::icons::DONE),
                    color: ctx.palette.icon,
                });
            }
        }
        authoring_hits.push(DatabaseAuthoringHit {
            rect: vis_row,
            kind: DatabaseAuthoringHitKind::SelectSaveOption {
                color: Some(color.into()),
            },
            scrolls_x: false,
        });
        snapshots.push(DatabasePopoverSnapshotNode {
            suffix: format!("select.option_menu.color.{i}"),
            rect: vis_row,
            text: Some(name.to_string()),
            focused: kb_active,
            states: if selected {
                vec![("selected", ui_kit::SnapshotState::Flag(true))]
            } else {
                Vec::new()
            },
        });
    }

    if max_scroll > 0.0 {
        let thumb_w = 4.0_f32;
        let thumb_h = ((visible_list_h / total_list_h) * visible_list_h)
            .clamp(24.0_f32.min(visible_list_h), visible_list_h);
        let travel = (visible_list_h - thumb_h).max(0.0);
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

    Some(SelectPopoverOutput {
        bounds: pop_rect,
        input_rect: Some(input_rect),
        max_scroll,
        list_h: visible_list_h,
        filtered_len: OPTION_MENU_COLORS.len(),
        hit_nav_indices: Vec::new(),
    })
}

pub(crate) fn close_option_menu(flow: &mut DatabaseFlowState, block: &str) {
    let auth = flow.authoring_mut(block);
    auth.option_menu = None;
    auth.option_menu_active_index = None;
    auth.select_scroll_y = 0.0;
    if let Some(ed) = auth.active_cell.as_mut() {
        ed.select_filter.clear();
    }
}

pub fn save_option(
    page: &mut blocksuite_playground_doc::session::PageDocSession,
    flow: &mut DatabaseFlowState,
    block: &str,
    data: &DatabaseData,
    color: Option<&str>,
    now: u64,
) -> blocksuite_playground_doc::DocResult<AuthoringActionResult> {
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
        // Preserve the live option name unless the user typed a different non-empty name, so an
        // untyped `Enter`, blur, or color pick (or clearing the field before picking a color)
        // never overwrites a peer's rename or swallows a color change.
        let trimmed = ed.select_filter.trim();
        let name_typed = trimmed != auth.option_menu_name.trim();
        let label = if !name_typed || trimmed.is_empty() {
            opt.value.as_str()
        } else {
            trimmed
        };
        let next_color = color.unwrap_or(&opt.color);
        if label != opt.value || next_color != opt.color {
            mutated = page
                .upsert_database_select_option(block, &ed.column_id, id, label, next_color, now)?
                .is_some();
        }
    }
    close_option_menu(flow, block);
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: mutated,
    })
}

pub(crate) fn delete_option(
    page: &mut blocksuite_playground_doc::session::PageDocSession,
    flow: &mut DatabaseFlowState,
    block: &str,
    column_id: &str,
    option_id: &str,
    now: u64,
) -> blocksuite_playground_doc::DocResult<AuthoringActionResult> {
    let commit = page.delete_database_select_option(block, column_id, option_id, now)?;
    close_option_menu(flow, block);
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: commit.is_some(),
    })
}

pub(crate) fn handle_option_menu_key(
    page: &mut blocksuite_playground_doc::session::PageDocSession,
    flow: &mut DatabaseFlowState,
    block: &str,
    data: &DatabaseData,
    option_id: &str,
    key: &super::DatabaseAuthoringKey,
    now: u64,
) -> blocksuite_playground_doc::DocResult<Option<AuthoringActionResult>> {
    use super::DatabaseAuthoringKey;
    match key {
        DatabaseAuthoringKey::Enter => {
            let active_idx = flow.state_for(block).authoring.option_menu_active_index;
            match active_idx {
                None => save_option(page, flow, block, data, None, now).map(Some),
                Some(0) => {
                    let column_id = flow
                        .state_for(block)
                        .authoring
                        .active_cell
                        .as_ref()
                        .map(|ed| ed.column_id.clone());
                    if let Some(col_id) = column_id {
                        delete_option(page, flow, block, &col_id, option_id, now).map(Some)
                    } else {
                        close_option_menu(flow, block);
                        Ok(Some(AuthoringActionResult {
                            handled: true,
                            doc_mutated: false,
                        }))
                    }
                }
                Some(idx) => {
                    save_option(page, flow, block, data, option_menu_color_at(idx - 1), now)
                        .map(Some)
                }
            }
        }
        DatabaseAuthoringKey::Escape => {
            close_option_menu(flow, block);
            Ok(Some(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            }))
        }
        DatabaseAuthoringKey::Down | DatabaseAuthoringKey::Up => {
            let auth = flow.authoring_mut(block);
            auth.option_menu_active_index = step_option_menu_active_index(
                auth.option_menu_active_index,
                matches!(key, DatabaseAuthoringKey::Down),
                true,
                true,
            );
            Ok(Some(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            }))
        }
        DatabaseAuthoringKey::Tab | DatabaseAuthoringKey::ShiftTab => {
            Ok(Some(AuthoringActionResult {
                handled: true,
                doc_mutated: false,
            }))
        }
        DatabaseAuthoringKey::Backspace | DatabaseAuthoringKey::Text(_) => Ok(None),
    }
}

fn option_menu_color_row_visible_at(
    list_top: f32,
    list_bottom: f32,
    scale: f32,
    row_index: usize,
    scroll_y: f32,
) -> bool {
    let row_y = snap_device_pixel(
        list_top + row_index as f32 * OPTION_MENU_ROW_STRIDE - scroll_y,
        scale,
    );
    let row_bottom = row_y + OPTION_MENU_ROW_H;
    if row_bottom <= list_top || row_y >= list_bottom {
        return false;
    }
    let vis_h = (row_bottom.min(list_bottom) - row_y.max(list_top)).max(0.0);
    let swatch_y = row_y + (OPTION_MENU_ROW_H - OPTION_MENU_SWATCH_SIZE) * 0.5;
    vis_h >= SELECT_ROW_MIN_VISIBLE_H
        && swatch_y >= list_top
        && swatch_y + OPTION_MENU_SWATCH_SIZE <= list_bottom
}

fn option_menu_has_visible_color_rows(
    list_top: f32,
    list_bottom: f32,
    scale: f32,
    scroll_y: f32,
) -> bool {
    (0..OPTION_MENU_COLORS.len())
        .any(|i| option_menu_color_row_visible_at(list_top, list_bottom, scale, i, scroll_y))
}

/// Only snap when `raw_scroll_y` would leave zero complete clickable color rows in view (which can
/// happen both in `<54 px` color bands and at fractional HiDPI scales when `visible_list_h >= 54`);
/// keep `raw_scroll_y` untouched whenever at least one complete color row is already visible.
fn resolve_option_menu_scroll_y(
    list_top: f32,
    list_bottom: f32,
    scale: f32,
    raw_scroll_y: f32,
    max_scroll: f32,
) -> f32 {
    if !option_menu_has_visible_color_rows(list_top, list_bottom, scale, raw_scroll_y) {
        let snapped_row = (raw_scroll_y / OPTION_MENU_ROW_STRIDE)
            .round()
            .clamp(0.0, (OPTION_MENU_COLORS.len().saturating_sub(1)) as f32);
        (snapped_row * OPTION_MENU_ROW_STRIDE).min(max_scroll)
    } else {
        raw_scroll_y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_scale_snap_never_leaves_empty_color_band() {
        // Non-integer 1.1x scale, physical height 175 px at y=5 px -> visible_list_h = 70.091 px
        // (wide band >= 54.0), where raw_scroll_y = 15.0 already shows a complete swatch and must
        // stay untouched instead of snapping.
        let scale = 1.1_f32;
        let pop_top = 5.0 / scale;
        let pop_h = 175.0 / scale;
        let list_top = pop_top
            + OPTION_MENU_PAD
            + OPTION_MENU_INPUT_H
            + OPTION_MENU_ROW_GAP
            + OPTION_MENU_ROW_H
            + OPTION_MENU_DIV_MARGIN * 2.0
            + OPTION_MENU_DIV_H;
        let list_bottom = pop_top + pop_h - OPTION_MENU_PAD;
        let visible_list_h = list_bottom - list_top;
        assert!(visible_list_h >= OPTION_MENU_ROW_STRIDE + OPTION_MENU_SWATCH_SIZE);
        let total_list_h = OPTION_MENU_COLORS.len() as f32 * OPTION_MENU_ROW_H
            + (OPTION_MENU_COLORS.len().saturating_sub(1)) as f32 * OPTION_MENU_ROW_GAP;
        let max_scroll = (total_list_h - visible_list_h).max(0.0);
        assert_eq!(
            resolve_option_menu_scroll_y(list_top, list_bottom, scale, 15.0, max_scroll),
            15.0,
            "wide 1.1x band already shows a complete color row at raw=15.0 and must preserve scroll"
        );
        for raw in [0.0_f32, 15.0, 15.5, 16.0, 17.0, 49.0, max_scroll] {
            let resolved =
                resolve_option_menu_scroll_y(list_top, list_bottom, scale, raw, max_scroll);
            assert!(
                option_menu_has_visible_color_rows(list_top, list_bottom, scale, resolved),
                "scale={scale} raw={raw} resolved={resolved} left 0 visible color rows"
            );
        }
    }

    #[test]
    fn fractional_scale_counterexamples_keep_visible_color_row_across_list_tops() {
        let total_list_h = OPTION_MENU_COLORS.len() as f32 * OPTION_MENU_ROW_H
            + (OPTION_MENU_COLORS.len().saturating_sub(1)) as f32 * OPTION_MENU_ROW_GAP;
        let base_header = OPTION_MENU_PAD
            + OPTION_MENU_INPUT_H
            + OPTION_MENU_DIV_MARGIN * 2.0
            + OPTION_MENU_DIV_H;
        let delete_band = OPTION_MENU_ROW_GAP + OPTION_MENU_ROW_H;

        // Fractional-scale counterexample: scale=1.1, pop_top=8.0, pop_h=175.0/1.1 - 16.0, raw=5.0.
        let scale_11 = 1.1_f32;
        let pop_top_11 = 8.0_f32;
        let pop_h_11 = 175.0 / scale_11 - 16.0;
        let list_top_11 = pop_top_11 + base_header + delete_band;
        let list_bottom_11 = pop_top_11 + pop_h_11 - OPTION_MENU_PAD;
        let visible_11 = list_bottom_11 - list_top_11;
        let max_scroll_11 = (total_list_h - visible_11).max(0.0);
        assert!(max_scroll_11 > 0.0);
        assert!(
            !option_menu_has_visible_color_rows(list_top_11, list_bottom_11, scale_11, 5.0),
            "raw=5.0 at scale=1.1 must exercise the empty-band snap path"
        );
        for raw in [0.0_f32, 5.0, 5.5, 16.0, 39.0, max_scroll_11] {
            let resolved = resolve_option_menu_scroll_y(
                list_top_11,
                list_bottom_11,
                scale_11,
                raw,
                max_scroll_11,
            );
            assert!(
                option_menu_has_visible_color_rows(list_top_11, list_bottom_11, scale_11, resolved),
                "scale=1.1 raw={raw} resolved={resolved} left 0 visible color rows"
            );
        }

        // scale=1.3 with max_scroll > 0 across distinct geometric list-top bands.
        let scale_13 = 1.3_f32;
        for top_band in [base_header + delete_band, base_header] {
            for pop_top in [5.0_f32, 8.0, 12.3] {
                for extra_h in [0.0_f32, 24.0, 60.0] {
                    let visible_h = OPTION_MENU_ROW_H + extra_h;
                    let list_top = pop_top + top_band;
                    let list_bottom = list_top + visible_h;
                    let max_scroll = (total_list_h - visible_h).max(0.0);
                    assert!(max_scroll > 0.0);
                    for step in 0..=20 {
                        let raw = max_scroll * (step as f32 / 20.0);
                        let resolved = resolve_option_menu_scroll_y(
                            list_top,
                            list_bottom,
                            scale_13,
                            raw,
                            max_scroll,
                        );
                        assert!(
                            option_menu_has_visible_color_rows(
                                list_top,
                                list_bottom,
                                scale_13,
                                resolved
                            ),
                            "scale=1.3 top_band={top_band} pop_top={pop_top} visible_h={visible_h} raw={raw} resolved={resolved} left 0 visible color rows"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn step_never_clamps_color_focus_onto_delete_when_colors_disappear() {
        assert_eq!(
            step_option_menu_active_index(Some(1), true, true, false),
            None
        );
        assert_eq!(
            step_option_menu_active_index(Some(1), false, true, false),
            None
        );
        assert_eq!(
            step_option_menu_active_index(None, true, true, false),
            Some(0)
        );
        assert_eq!(
            step_option_menu_active_index(Some(0), true, true, false),
            Some(0)
        );
    }
}
