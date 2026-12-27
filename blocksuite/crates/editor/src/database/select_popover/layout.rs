//! Pure geometry, filtering, inline flex-wrap input layout, and scroll clamping for the
//! `Select` / `Multi-select` tag picker popover.

use blocksuite_playground_doc::read::DatabaseSelectOption;
use ui::Hsla;

use crate::{
    block_flow::{InlineLayout, InlineStyle},
    i18n::Key,
    theme::FONT_SANS,
};

use super::{
    DbRenderCtx, SELECT_CREATE_SEP_GAP, SELECT_DIV_H, SELECT_DIV_MARGIN, SELECT_FONT_PX,
    SELECT_INPUT_MIN_W, SELECT_INPUT_PAD, SELECT_POP_PAD, SELECT_ROW_GAP, SELECT_ROW_H,
    SELECT_ROW_MIN_VISIBLE_H, SELECT_ROW_STRIDE, SELECT_TAG_DELETE_ICON, SELECT_TAG_GAP,
    SELECT_TAG_H, SELECT_TAG_INNER_GAP, SELECT_TAG_PAD_X, SELECT_TIPS_H, resolve_tag_color,
};

#[derive(Clone, Copy, Debug)]
pub(super) struct SelectPopoverLayout {
    pub show_tips: bool,
    pub show_empty: bool,
    pub header_h: f32,
    pub content_h: f32,
    pub list_h: f32,
    pub create_section_h: f32,
    pub create_gap: f32,
    pub max_scroll: f32,
    pub total_h: f32,
}

pub(super) struct SelectedChipLayout {
    pub id: String,
    pub label: String,
    pub bg: Hsla,
    pub text_layout: std::rc::Rc<InlineLayout>,
    pub x: f32,
    pub y: f32,
    pub w: f32,
}

pub(super) struct InputAreaLayout {
    pub chips: Vec<SelectedChipLayout>,
    pub input_x: f32,
    pub input_y: f32,
    pub total_h: f32,
}

pub(super) fn tag_display_label<'a>(value: &'a str, ctx: &DbRenderCtx<'_>) -> &'a str {
    if value.trim().is_empty() {
        Key::EditorCommonUntitled.t(ctx.locale)
    } else {
        value
    }
}

/// Filter select options by `query` (trimmed) and determine whether the `Create` row should appear,
/// matching BlockSuite `0.27.5` `TagManager.filteredOptions$`.
pub(crate) fn select_filtered_and_create<'a>(
    options: &'a [DatabaseSelectOption],
    query: &str,
    untitled_label: &str,
) -> (Vec<&'a DatabaseSelectOption>, bool) {
    let query_lower = query.to_lowercase();
    let untitled_lower = untitled_label.to_lowercase();
    let filtered = options
        .iter()
        .filter(|o| {
            if query_lower.is_empty() {
                return true;
            }
            if o.value.trim().is_empty() {
                untitled_lower.contains(&query_lower) || "untitled".contains(&query_lower)
            } else {
                o.value.to_lowercase().contains(&query_lower)
            }
        })
        .collect();
    let create_requested =
        !query.is_empty() && !options.iter().any(|o| o.value.eq_ignore_ascii_case(query));
    (filtered, create_requested)
}

pub(super) fn layout_input_area(
    ctx: &DbRenderCtx<'_>,
    selected_ids: &[String],
    options: &[DatabaseSelectOption],
    inner_w: f32,
) -> InputAreaLayout {
    let area_w = (inner_w - 2.0 * SELECT_INPUT_PAD).max(1.0);
    let mut chips = Vec::with_capacity(selected_ids.len());
    let mut cx = 0.0_f32;
    let mut cy = 0.0_f32;

    for id in selected_ids {
        let opt = options.iter().find(|o| &o.id == id || &o.value == id);
        let raw_label = opt.map_or(id.as_str(), |o| o.value.as_str());
        let label = tag_display_label(raw_label, ctx);
        let (bg, ink) = resolve_tag_color(opt.map_or("", |o| o.color.as_str()), ctx.theme);
        let style = InlineStyle::new(FONT_SANS, SELECT_FONT_PX, 400.0, ink);
        let chrome_w = SELECT_TAG_PAD_X * 2.0 + SELECT_TAG_INNER_GAP + SELECT_TAG_DELETE_ICON;
        let max_text_w = (area_w - chrome_w).max(1.0);
        let (_, text_layout) = ctx.truncate_text(label, style, max_text_w, SELECT_TAG_H);
        let chip_w = (text_layout.content_width().ceil() + chrome_w).min(area_w);
        if cx > 0.0 && cx + chip_w > area_w {
            cx = 0.0;
            cy += SELECT_TAG_H + SELECT_TAG_GAP;
        }
        chips.push(SelectedChipLayout {
            id: id.clone(),
            label: label.to_string(),
            bg,
            text_layout,
            x: SELECT_INPUT_PAD + cx,
            y: SELECT_INPUT_PAD + cy,
            w: chip_w,
        });
        cx += chip_w + SELECT_TAG_GAP;
    }

    let rem_w = area_w - cx;
    if cx > 0.0 && rem_w < SELECT_INPUT_MIN_W {
        cx = 0.0;
        cy += SELECT_TAG_H + SELECT_TAG_GAP;
    }
    let total_h = cy + SELECT_TAG_H + 2.0 * SELECT_INPUT_PAD;

    InputAreaLayout {
        chips,
        input_x: SELECT_INPUT_PAD + cx,
        input_y: SELECT_INPUT_PAD + cy,
        total_h,
    }
}

pub(super) fn compute_select_popover_layout(
    input_area_h: f32,
    filtered_len: usize,
    create_requested: bool,
    height_limit: f32,
) -> SelectPopoverLayout {
    let base_header =
        SELECT_POP_PAD + input_area_h + SELECT_DIV_MARGIN + SELECT_DIV_H + SELECT_DIV_MARGIN;
    let body_without_tips = (height_limit - base_header - SELECT_POP_PAD).max(0.0);
    let show_tips = body_without_tips >= SELECT_TIPS_H + SELECT_ROW_H;
    let header_h = base_header + if show_tips { SELECT_TIPS_H } else { 0.0 };
    let chrome_h = header_h + SELECT_POP_PAD;
    let body_h = (height_limit - chrome_h).max(0.0);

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
    let content_h = if show_empty {
        SELECT_ROW_H
    } else if filtered_len == 0 {
        0.0
    } else {
        filtered_len as f32 * SELECT_ROW_H + (filtered_len - 1) as f32 * SELECT_ROW_GAP
    };
    let list_h = content_h.min((body_h - create_section_h).max(0.0));
    let max_scroll = if list_h >= SELECT_ROW_MIN_VISIBLE_H {
        (content_h - list_h).max(0.0)
    } else {
        0.0
    };
    let total_h = (chrome_h + list_h + create_section_h).min(height_limit);
    SelectPopoverLayout {
        show_tips,
        show_empty,
        header_h,
        content_h,
        list_h,
        create_section_h,
        create_gap,
        max_scroll,
        total_h,
    }
}

/// Adjust `scroll_y` so option row `active_index` (when `< filtered_len`) stays visible inside
/// `list_h`.
pub fn keep_select_active_row_visible(
    active_index: usize,
    filtered_len: usize,
    list_h: f32,
    max_scroll: f32,
    scroll_y: f32,
) -> f32 {
    if max_scroll <= 0.0 || list_h <= 0.0 || active_index >= filtered_len {
        return scroll_y.clamp(0.0, max_scroll.max(0.0));
    }
    let row_top = active_index as f32 * SELECT_ROW_STRIDE;
    let row_bottom = row_top + SELECT_ROW_H;
    let clamped = scroll_y.clamp(0.0, max_scroll);
    if row_top < clamped {
        row_top.clamp(0.0, max_scroll)
    } else if row_bottom > clamped + list_h {
        (row_bottom - list_h).clamp(0.0, max_scroll)
    } else {
        clamped
    }
}
