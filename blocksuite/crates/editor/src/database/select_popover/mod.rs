//! Capped (`max-height: 400 px`) subpixel-scrollable `Select` / `Multi-select` dropdown popover
//! for `affine:database` cells, aligned 1:1 with BlockSuite `0.27.5` `MultiTagSelect`.

mod layout;
mod option_menu;

pub use layout::keep_select_active_row_visible;
pub(super) use layout::select_filtered_and_create;
use layout::{compute_select_popover_layout, layout_input_area, tag_display_label};
use option_menu::layout_option_menu;
pub(super) use option_menu::{delete_option, handle_option_menu_key};
pub use option_menu::{
    keep_option_menu_row_visible, option_menu_color_at, save_option, step_option_menu_active_index,
};

use blocksuite_playground_doc::read::DatabaseCellValue;
use ui::Hsla;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    scroll::snap_device_pixel,
    theme::{FONT_SANS, IconPaint},
};

use super::{
    AuthoringActionResult, DatabaseFlowState,
    authoring::{
        ActiveCellEditor, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseAuthoringKey,
    },
    cell_editor::next_tag_color,
    popover_overlay::DatabasePopoverSnapshotNode,
    render::{DatabasePrim, DbRenderCtx},
    resolve_tag_color,
    snapshot_regions::snapshot_id_component,
};

/// Maximum outer height (logical px) for the Database `Select` / `Multi-select` dropdown
/// popover (`maxHeight: 400px; overflowY: auto` in BlockSuite).
pub const SELECT_POPOVER_MAX_HEIGHT: f32 = 400.0;

/// Desktop width (logical px) of BlockSuite `0.27.5` `MultiTagSelect` (`minWidth: 400`, `maxWidth: 400px`).
pub const SELECT_POPOVER_WIDTH: f32 = 400.0;

impl DatabaseFlowState {
    /// Update the active option index of an open `Select` / `Multi-select` picker without calling
    /// `mark_dirty`, so pointer hover causes zero `BlockFlow` relayouts.
    pub fn set_select_active_index_without_relayout(
        &mut self,
        block_id: &str,
        index: usize,
    ) -> bool {
        let Some(entry) = self.ui_states.get_mut(block_id) else {
            return false;
        };
        if entry.authoring.select_active_index == index {
            return false;
        }
        entry.authoring.select_active_index = index;
        true
    }
}

const SELECT_POP_PAD: f32 = 8.0;
const SELECT_INPUT_PAD: f32 = 4.0;
const SELECT_TAG_H: f32 = 22.0;
const SELECT_TAG_GAP: f32 = 6.0;
const SELECT_TAG_PAD_X: f32 = 8.0;
const SELECT_TAG_INNER_GAP: f32 = 4.0;
const SELECT_TAG_DELETE_ICON: f32 = 14.0;
const SELECT_INPUT_MIN_W: f32 = 80.0;
const SELECT_DIV_MARGIN: f32 = 4.0;
const SELECT_DIV_H: f32 = 1.0;
const SELECT_TIPS_H: f32 = 30.0;
const SELECT_ROW_H: f32 = 30.0;
const SELECT_ROW_GAP: f32 = 4.0;
pub(super) const SELECT_ROW_STRIDE: f32 = SELECT_ROW_H + SELECT_ROW_GAP;
const SELECT_ROW_MIN_VISIBLE_H: f32 = 4.0;
const SELECT_CREATE_SEP_GAP: f32 = 4.0;
const SELECT_FONT_PX: f32 = 14.0;
const SELECT_DRAG_HANDLE_W: f32 = 4.0;
const SELECT_DRAG_HANDLE_H: f32 = 12.0;
const SELECT_DRAG_HANDLE_GAP: f32 = 4.0;

const OPTION_MENU_PAD: f32 = 8.0;
const OPTION_MENU_INPUT_H: f32 = 30.0;

/// Result of laying out the select/multi-select popover.
pub(super) struct SelectPopoverOutput {
    pub bounds: FlowRect,
    pub input_rect: Option<FlowRect>,
    pub max_scroll: f32,
    pub list_h: f32,
    pub filtered_len: usize,
    pub hit_nav_indices: Vec<(usize, usize)>,
}

fn rgba_to_hsla(c: ui_tokens::Rgba) -> Hsla {
    ui::Rgba {
        r: f32::from(c.r) / 255.0,
        g: f32::from(c.g) / 255.0,
        b: f32::from(c.b) / 255.0,
        a: f32::from(c.a) / 255.0,
    }
    .into()
}

fn token_color(ctx: &DbRenderCtx<'_>, name: &str, fallback: Hsla) -> Hsla {
    ctx.theme
        .tokens()
        .color(name)
        .map(rgba_to_hsla)
        .unwrap_or(fallback)
}

/// Lay out and paint the picker, returning its card bounds, input rect, scroll limit, and list height.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_select_popover(
    ctx: &DbRenderCtx<'_>,
    editor: &ActiveCellEditor,
    max_width: f32,
    height_limit: f32,
    fit_option_menu: bool,
    place: impl FnOnce((f32, f32)) -> FlowRect,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
    snapshots: &mut Vec<DatabasePopoverSnapshotNode>,
) -> Option<SelectPopoverOutput> {
    let option_menu = ctx.ui_state.authoring.option_menu.as_ref();
    let Some(col) = ctx.data.columns.iter().find(|c| c.id == editor.column_id) else {
        option_menu?;
        let bounds = place((260.0_f32.min(max_width), 144.0_f32.min(height_limit)));
        return (bounds.h >= 2.0 * OPTION_MENU_PAD + OPTION_MENU_INPUT_H).then_some(
            SelectPopoverOutput {
                bounds,
                input_rect: None,
                max_scroll: 0.0,
                list_h: 0.0,
                filtered_len: 0,
                hit_nav_indices: Vec::new(),
            },
        );
    };

    if let Some(option_id) = option_menu {
        return layout_option_menu(
            ctx,
            col,
            editor,
            option_id,
            max_width,
            height_limit,
            fit_option_menu,
            place,
            prims,
            authoring_hits,
            snapshots,
        );
    }

    let min_input_area_h = SELECT_TAG_H + 2.0 * SELECT_INPUT_PAD;
    if height_limit < 2.0 * SELECT_POP_PAD + min_input_area_h {
        return None;
    }

    let options = col.select_options();
    let selected_ids: Vec<String> = ctx
        .data
        .cells
        .get(&(editor.row_id.clone(), editor.column_id.clone()))
        .map(DatabaseCellValue::as_string_list)
        .unwrap_or_default();

    let pop_w = SELECT_POPOVER_WIDTH.min(max_width).max(1.0);
    let inner_w = (pop_w - 2.0 * SELECT_POP_PAD).max(1.0);
    let input_area = layout_input_area(ctx, &selected_ids, &options, inner_w);
    let max_input_area_h = (height_limit - 2.0 * SELECT_POP_PAD).max(min_input_area_h);
    let visible_input_area_h = input_area.total_h.min(max_input_area_h);
    let chip_clip_offset_y = (input_area.total_h - visible_input_area_h).max(0.0);

    let query = editor.select_filter.trim();
    let untitled_label = Key::EditorCommonUntitled.t(ctx.locale);
    let (filtered, create_requested) = select_filtered_and_create(&options, query, untitled_label);
    let layout = compute_select_popover_layout(
        visible_input_area_h,
        filtered.len(),
        create_requested,
        height_limit,
    );
    let pop_rect = place((pop_w, layout.total_h));

    let pad = SELECT_POP_PAD;
    let input_x_raw = pop_rect.x + pad + input_area.input_x;
    // InlineBoxLayout indents text by 8 px inside `input_rect`; shift left by 4 px (clamped to
    // card padding) so caret, typed text, and placeholder share one crisp horizontal alignment.
    let input_box_x = (input_x_raw - 4.0).max(pop_rect.x + pad);
    let input_box_right = pop_rect.right() - pad - SELECT_INPUT_PAD;
    let input_area_top = pop_rect.y + pad;
    let input_area_bottom = input_area_top + visible_input_area_h;
    let input_rect = FlowRect::new(
        input_box_x,
        input_area_top + input_area.input_y - chip_clip_offset_y,
        (input_box_right - input_box_x).max(16.0),
        SELECT_TAG_H,
    );
    if input_rect.bottom() > pop_rect.bottom() {
        return None;
    }

    let card_border = token_color(
        ctx,
        "--affine-v2-layer-insideBorder-blackBorder",
        ctx.palette.border,
    );
    let divider_color = token_color(
        ctx,
        "--affine-v2-layer-insideBorder-border",
        ctx.palette.divider,
    );
    let tag_border = token_color(ctx, "--affine-v2-database-border", ctx.palette.border);
    let grabber_color = token_color(
        ctx,
        "--affine-v2-button-grabber-default",
        ctx.palette.icon.opacity(0.35),
    );

    prims.push(DatabasePrim::Quad {
        rect: pop_rect,
        fill: Some(ctx.palette.panel),
        border: Some(card_border),
        radius: 8.0,
        dashed: false,
    });
    snapshots.push(DatabasePopoverSnapshotNode {
        suffix: "select".into(),
        rect: pop_rect,
        text: None,
        focused: false,
        ..Default::default()
    });

    // Inline selected tag capsules in the flex-wrap input container (bottom-aligned when clamped
    // to `max_input_area_h` so the trailing chips and text input stay visible and interactive).
    for chip_item in input_area.chips {
        let chip = FlowRect::new(
            pop_rect.x + pad + chip_item.x,
            input_area_top + chip_item.y - chip_clip_offset_y,
            chip_item.w,
            SELECT_TAG_H,
        );
        if chip.y < input_area_top || chip.bottom() > input_area_bottom {
            continue;
        }
        prims.push(DatabasePrim::Quad {
            rect: chip,
            fill: Some(chip_item.bg),
            border: Some(tag_border),
            radius: 4.0,
            dashed: false,
        });
        let text_clip = FlowRect::new(
            chip.x + SELECT_TAG_PAD_X,
            chip.y,
            (chip.w - SELECT_TAG_PAD_X * 2.0 - SELECT_TAG_INNER_GAP - SELECT_TAG_DELETE_ICON)
                .max(1.0),
            chip.h,
        );
        prims.push(DatabasePrim::Text {
            x: chip.x + SELECT_TAG_PAD_X,
            y: chip.y,
            layout: chip_item.text_layout,
            clip: Some(text_clip),
        });
        let close_rect = FlowRect::new(
            chip.right() - SELECT_TAG_DELETE_ICON - SELECT_TAG_PAD_X,
            chip.y + (chip.h - SELECT_TAG_DELETE_ICON) * 0.5,
            SELECT_TAG_DELETE_ICON,
            SELECT_TAG_DELETE_ICON,
        );
        let close_hit = FlowRect::new(
            (chip.right() - 22.0).max(chip.x),
            chip.y,
            22.0_f32.min(chip.w),
            chip.h,
        );
        prims.push(DatabasePrim::Icon {
            rect: close_rect,
            icon: IconPaint::from_def(&ui_tokens::icons::CLOSE),
            color: ctx.palette.icon,
        });
        authoring_hits.push(DatabaseAuthoringHit {
            rect: close_hit,
            kind: DatabaseAuthoringHitKind::SelectRemoveTag {
                row_id: editor.row_id.clone(),
                column_id: editor.column_id.clone(),
                option_id: chip_item.id.clone(),
            },
            scrolls_x: false,
        });
        let safe_id = snapshot_id_component(&chip_item.id);
        snapshots.push(DatabasePopoverSnapshotNode {
            suffix: format!("select.selected.{safe_id}"),
            rect: chip,
            text: Some(chip_item.label),
            focused: false,
            ..Default::default()
        });
        snapshots.push(DatabasePopoverSnapshotNode {
            suffix: format!("select.selected.{safe_id}.remove"),
            rect: close_hit,
            text: None,
            focused: false,
            ..Default::default()
        });
    }

    if editor.select_filter.is_empty() {
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseSelectSearchPlaceholder.t(ctx.locale),
            InlineStyle::new(FONT_SANS, SELECT_FONT_PX, 400.0, ctx.palette.placeholder),
            input_rect.x + 8.0,
            input_rect.y,
            (input_rect.w - 16.0).max(1.0),
            input_rect.h,
            InlineAlign::Left,
        ));
    }
    snapshots.push(DatabasePopoverSnapshotNode {
        suffix: "select.input".into(),
        rect: input_rect,
        text: Some(editor.select_filter.clone()),
        focused: true,
        ..Default::default()
    });

    // Hairline divider below the input container.
    let div_y = input_area_bottom + SELECT_DIV_MARGIN;
    if div_y + SELECT_DIV_H <= pop_rect.bottom() - pad {
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(pop_rect.x + pad, div_y, inner_w, SELECT_DIV_H),
            fill: Some(divider_color),
            border: None,
            radius: 0.0,
            dashed: false,
        });
    }

    // Hint row ("Select tag or create one").
    if layout.show_tips {
        let tips_y = div_y + SELECT_DIV_H + SELECT_DIV_MARGIN;
        let tips_rect = FlowRect::new(pop_rect.x + pad, tips_y, inner_w, SELECT_TIPS_H);
        let tips_text = Key::EditorDatabaseSelectTips.t(ctx.locale);
        prims.push(ctx.single_line_clipped(
            tips_text,
            InlineStyle::new(FONT_SANS, SELECT_FONT_PX, 500.0, ctx.palette.text_secondary),
            tips_rect.x + SELECT_INPUT_PAD,
            tips_rect.y,
            (tips_rect.w - 2.0 * SELECT_INPUT_PAD).max(1.0),
            tips_rect.h,
            InlineAlign::Left,
        ));
        snapshots.push(DatabasePopoverSnapshotNode {
            suffix: "select.tips".into(),
            rect: tips_rect,
            text: Some(tips_text.to_string()),
            focused: false,
            ..Default::default()
        });
    }

    let list_top = pop_rect.y + layout.header_h;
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
    let row_w = (inner_w - scrollbar_gutter).max(1.0);

    let total_nav_items = filtered.len() + usize::from(layout.create_section_h > 0.0);
    let active_index = (total_nav_items > 0).then(|| {
        ctx.ui_state
            .authoring
            .select_active_index
            .min(total_nav_items - 1)
    });
    let mut hit_nav_indices = Vec::new();

    if layout.show_empty && list_top + SELECT_ROW_H <= list_bottom {
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseSelectNoOptions.t(ctx.locale),
            InlineStyle::new(FONT_SANS, SELECT_FONT_PX, 400.0, ctx.palette.text_secondary),
            pop_rect.x + pad + SELECT_INPUT_PAD,
            list_top,
            (row_w - 2.0 * SELECT_INPUT_PAD).max(1.0),
            SELECT_ROW_H,
            InlineAlign::Left,
        ));
    } else if list_h > 0.0 {
        for (idx, opt) in filtered.iter().enumerate() {
            let ry = list_top + idx as f32 * SELECT_ROW_STRIDE - paint_scroll;
            let row_rect = FlowRect::new(pop_rect.x + pad, ry, row_w, SELECT_ROW_H);
            if row_rect.bottom() <= list_top || row_rect.y >= list_bottom {
                continue;
            }
            let vis_top = row_rect.y.max(list_top);
            let vis_bot = row_rect.bottom().min(list_bottom);
            let vis_h = (vis_bot - vis_top).max(0.0);
            if vis_h < SELECT_ROW_MIN_VISIBLE_H {
                continue;
            }
            let vis_row = FlowRect::new(row_rect.x, vis_top, row_rect.w, vis_h);
            if active_index == Some(idx) {
                prims.push(DatabasePrim::Quad {
                    rect: vis_row,
                    fill: Some(ctx.palette.hover),
                    border: None,
                    radius: 4.0,
                    dashed: false,
                });
            }

            // Left grabber bar (4 x 12 px, matching JS `selectOptionDragHandlerStyle`).
            let grab_y = row_rect.y + (SELECT_ROW_H - SELECT_DRAG_HANDLE_H) * 0.5;
            let grab_top = grab_y.max(list_top);
            let grab_bot = (grab_y + SELECT_DRAG_HANDLE_H).min(list_bottom);
            if grab_bot > grab_top {
                prims.push(DatabasePrim::Quad {
                    rect: FlowRect::new(
                        row_rect.x + 2.0,
                        grab_top,
                        SELECT_DRAG_HANDLE_W,
                        grab_bot - grab_top,
                    ),
                    fill: Some(grabber_color),
                    border: None,
                    radius: 1.0,
                    dashed: false,
                });
            }

            let label = tag_display_label(&opt.value, ctx);
            let (bg, ink) = resolve_tag_color(&opt.color, ctx.theme);
            let pill_style = InlineStyle::new(FONT_SANS, SELECT_FONT_PX, 400.0, ink);
            let pill_x = row_rect.x + 2.0 + SELECT_DRAG_HANDLE_W + SELECT_DRAG_HANDLE_GAP;
            let max_pill_w = (row_rect.right() - 28.0 - pill_x).max(32.0);
            let (_, pill_layout) = ctx.truncate_text(
                label,
                pill_style,
                (max_pill_w - 2.0 * SELECT_TAG_PAD_X).max(1.0),
                SELECT_TAG_H,
            );
            let pill_w =
                (pill_layout.content_width().ceil() + 2.0 * SELECT_TAG_PAD_X).min(max_pill_w);
            let pill_rect = FlowRect::new(pill_x, row_rect.y + 4.0, pill_w, SELECT_TAG_H);
            let pill_top = pill_rect.y.max(list_top);
            let pill_bot = pill_rect.bottom().min(list_bottom);
            if pill_bot > pill_top {
                prims.push(DatabasePrim::Quad {
                    rect: FlowRect::new(pill_rect.x, pill_top, pill_rect.w, pill_bot - pill_top),
                    fill: Some(bg),
                    border: Some(tag_border),
                    radius: 4.0,
                    dashed: false,
                });
                prims.push(DatabasePrim::Text {
                    x: pill_rect.x + SELECT_TAG_PAD_X,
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
                hit_nav_indices.push((authoring_hits.len(), idx));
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

            let safe_id = snapshot_id_component(&opt.id);
            snapshots.push(DatabasePopoverSnapshotNode {
                suffix: format!("select.option.{safe_id}"),
                rect: vis_row,
                text: Some(label.to_string()),
                focused: false,
                ..Default::default()
            });

            let more_top = (row_rect.y + 4.0).max(list_top);
            let more_bot = (row_rect.y + 26.0).min(list_bottom);
            let more_h = (more_bot - more_top).max(0.0);
            let more_rect = FlowRect::new(row_rect.right() - 24.0, more_top, 22.0, more_h);
            let more_visible =
                more_h > 0.0 && row_rect.y + 7.0 >= list_top && row_rect.y + 23.0 <= list_bottom;
            if more_visible {
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(row_rect.right() - 21.0, row_rect.y + 7.0, 16.0, 16.0),
                    icon: IconPaint::from_def(&ui_tokens::icons::MORE_HORIZONTAL),
                    color: ctx.palette.icon,
                });
                hit_nav_indices.push((authoring_hits.len(), idx));
                authoring_hits.push(DatabaseAuthoringHit {
                    rect: more_rect,
                    kind: DatabaseAuthoringHitKind::SelectOptionMenu {
                        option_id: opt.id.clone(),
                    },
                    scrolls_x: false,
                });
                snapshots.push(DatabasePopoverSnapshotNode {
                    suffix: format!("select.option.{safe_id}.more"),
                    rect: more_rect,
                    text: None,
                    focused: false,
                    ..Default::default()
                });
            }
        }
    }

    if layout.create_section_h > 0.0 {
        let create_y = list_bottom + layout.create_gap;
        let create_rect = FlowRect::new(pop_rect.x + pad, create_y, inner_w, SELECT_ROW_H);
        let is_create_active = active_index == Some(filtered.len());
        if is_create_active {
            prims.push(DatabasePrim::Quad {
                rect: create_rect,
                fill: Some(ctx.palette.hover),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        let color = next_tag_color(options.len());
        let (bg, ink) = resolve_tag_color(color, ctx.theme);
        let create_label = Key::EditorCommonCreate.t(ctx.locale);
        let create_style =
            InlineStyle::new(FONT_SANS, SELECT_FONT_PX, 400.0, ctx.palette.text_primary);
        let (_, create_layout) = ctx.truncate_text(
            create_label,
            create_style,
            (inner_w * 0.4).max(40.0),
            SELECT_ROW_H,
        );
        let create_label_w = create_layout.content_width().ceil();
        prims.push(DatabasePrim::Text {
            x: create_rect.x + 4.0,
            y: create_rect.y,
            layout: create_layout,
            clip: Some(create_rect),
        });

        let pill_x = create_rect.x + 4.0 + create_label_w + 8.0;
        let pill_style = InlineStyle::new(FONT_SANS, SELECT_FONT_PX, 400.0, ink);
        let max_pw = (create_rect.right() - 4.0 - pill_x).max(24.0);
        let (_, pill_layout) = ctx.truncate_text(
            query,
            pill_style,
            (max_pw - 2.0 * SELECT_TAG_PAD_X).max(1.0),
            SELECT_TAG_H,
        );
        let pw = (pill_layout.content_width().ceil() + 2.0 * SELECT_TAG_PAD_X).min(max_pw);
        let pill_rect = FlowRect::new(pill_x, create_rect.y + 4.0, pw, SELECT_TAG_H);
        prims.push(DatabasePrim::Quad {
            rect: pill_rect,
            fill: Some(bg),
            border: Some(tag_border),
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Text {
            x: pill_rect.x + SELECT_TAG_PAD_X,
            y: pill_rect.y,
            layout: pill_layout,
            clip: Some(FlowRect::new(
                pill_rect.x + 4.0,
                pill_rect.y,
                (pill_rect.w - 8.0).max(1.0),
                pill_rect.h,
            )),
        });
        hit_nav_indices.push((authoring_hits.len(), filtered.len()));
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
        snapshots.push(DatabasePopoverSnapshotNode {
            suffix: "select.create".into(),
            rect: create_rect,
            text: Some(format!("{create_label} {query}")),
            focused: false,
            ..Default::default()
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

    Some(SelectPopoverOutput {
        bounds: pop_rect,
        input_rect: Some(input_rect),
        max_scroll,
        list_h,
        filtered_len: filtered.len(),
        hit_nav_indices,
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
            cells: BTreeMap::from([(
                ("row-1".into(), "col-status".into()),
                DatabaseCellValue::Text("opt-0".into()),
            )]),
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
                    let mut snaps = Vec::new();
                    let out = layout_select_popover(
                        &ctx,
                        &editor,
                        SELECT_POPOVER_WIDTH,
                        height_limit,
                        false,
                        |(width, height)| FlowRect::new(40.0, 40.0, width, height),
                        &mut prims,
                        &mut hits,
                        &mut snaps,
                    )
                    .unwrap();
                    let has_checkbox = prims.iter().any(|p| {
                        matches!(
                            p,
                            DatabasePrim::Icon { icon, .. }
                                if icon.key() == ui_tokens::icons::CHECKBOX_CHECKED_LINEAR.name
                        )
                    });
                    assert!(
                        !has_checkbox,
                        "select popover option rows must not render right-side checkbox icons"
                    );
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
                    (out, more_icons, menu_hits, first_toggle, snaps)
                };

                // Tight height below header + min visible row hides options; 1 px taller shows opt-0.
                for (height_limit, first_toggle) in [(58.0, false), (60.0, true)] {
                    let (_, icons, menus, toggle, _) = run_pass(0.0, height_limit);
                    assert_eq!(toggle, first_toggle);
                    assert_eq!(icons, 0);
                    assert!(menus.is_empty());
                }

                // At scroll_y = 10.0, opt-0 top is clipped past row_rect.y + 7.0 < list_top:
                // neither the MoreHorizontalIcon nor SelectOptionMenu hit is emitted for opt-0.
                let (_, icons_clipped, hits_clipped, _, _) =
                    run_pass(10.0, SELECT_POPOVER_MAX_HEIGHT);
                assert_eq!(icons_clipped, hits_clipped.len());
                assert!(!hits_clipped.iter().any(|id| id == "opt-0"));

                // Scrolling back to 0.0 restores both the MoreHorizontalIcon, hit, and semantic IDs.
                let (out, icons_restored, hits_restored, _, snaps) =
                    run_pass(0.0, SELECT_POPOVER_MAX_HEIGHT);
                assert_eq!(out.bounds.w, SELECT_POPOVER_WIDTH);
                assert_eq!(icons_restored, hits_restored.len());
                assert!(hits_restored.iter().any(|id| id == "opt-0"));
                for suffix in [
                    "select",
                    "select.input",
                    "select.selected.opt-0",
                    "select.selected.opt-0.remove",
                    "select.tips",
                    "select.option.opt-0",
                    "select.option.opt-0.more",
                ] {
                    assert!(
                        snaps.iter().any(|s| s.suffix == suffix),
                        "missing semantic snapshot suffix {suffix}"
                    );
                }
            })
            .expect("update window");
        });
    }

    #[test]
    fn select_popover_clamps_overflowing_selected_chips_to_keep_input_and_last_remove_visible() {
        let count = 36usize;
        let options: Vec<_> = (0..count)
            .map(|i| {
                json!({
                    "id": format!("opt-{i:02}"),
                    "value": format!("Category Tag {i:02}"),
                    "color": "var(--affine-tag-blue)"
                })
            })
            .collect();
        let selected: Vec<String> = (0..count).map(|i| format!("opt-{i:02}")).collect();
        let data = DatabaseData {
            title: RichText::default(),
            columns: vec![DatabaseColumn {
                id: "col-tags".into(),
                name: "Tags".into(),
                column_type: "multi-select".into(),
                data: json!({ "options": options }),
            }],
            views: vec![default_table_view(crate::i18n::Locale::En)],
            cells: BTreeMap::from([(
                ("row-1".into(), "col-tags".into()),
                DatabaseCellValue::MultiSelect(selected),
            )]),
            rows: Vec::new(),
        };
        let editor = ActiveCellEditor {
            row_id: "row-1".into(),
            column_id: "col-tags".into(),
            col_type: "multi-select".into(),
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
                let ui_state = DatabaseUiState::default();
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
                    form_factor: FormFactor::Phone,
                    width: 390.0,
                    mobile_readonly: false,
                    now_ms: 0,
                    offset_at_ms: &|_| 0,
                    page_titles: &titles,
                    pointer_in_view: None,
                    window,
                };
                let mut prims = Vec::new();
                let mut hits = Vec::new();
                let mut snaps = Vec::new();
                let height_limit = 264.0;
                let out = layout_select_popover(
                    &ctx,
                    &editor,
                    374.0,
                    height_limit,
                    false,
                    |(width, height)| FlowRect::new(8.0, 40.0, width, height),
                    &mut prims,
                    &mut hits,
                    &mut snaps,
                )
                .expect("overflowing selected tags must never drop the picker");
                assert!(out.bounds.h <= height_limit + 0.5);
                let input_rect = out.input_rect.expect("input rect stays visible");
                assert!(
                    input_rect.y >= out.bounds.y && input_rect.bottom() <= out.bounds.bottom(),
                    "input {input_rect:?} must stay inside {:?}",
                    out.bounds
                );
                let last_remove = hits
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::SelectRemoveTag { option_id, .. }
                                if option_id == "opt-35"
                        )
                    })
                    .expect("trailing selected tag remove hit must stay visible");
                assert!(
                    last_remove.rect.y >= out.bounds.y
                        && last_remove.rect.bottom() <= out.bounds.bottom()
                );
                assert!(
                    hits.iter().all(|h| {
                        h.rect.y >= out.bounds.y && h.rect.bottom() <= out.bounds.bottom()
                    }),
                    "all emitted hits must remain inside popover bounds"
                );
            })
            .expect("update window");
        });
    }
}
