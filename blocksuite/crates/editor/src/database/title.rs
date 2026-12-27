use std::rc::Rc;

use ui::{Direction, Window};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineBaseline, InlineStyle, layout_inline},
    i18n::{Key, Locale},
    theme::{FONT_SANS, IconPaint, Palette, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabasePrim, DatabaseViewAction, InlineAxis,
    render::DbRenderCtx,
};

pub const DATABASE_TITLE_FONT: (f32, f32) = (20.0, 600.0);
const OPS_BTN_SIZE: f32 = 24.0;
const OPS_ICON_SIZE: f32 = 16.0;
const TITLE_OPS_GAP: f32 = 12.0;
const MENU_W: f32 = 320.0;
const MENU_PAD: f32 = 6.0;
const MENU_INPUT_H: f32 = 28.0;
const MENU_ROW_H: f32 = 30.0;
const MENU_DIVIDER_GAP: f32 = 9.0;

/// Active database block title `⋯` menu popover state (`0.27.5` `database-block.ts`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DatabaseMenuState {
    /// Whether the title input holds focus (first `Escape` blurs it; second `Escape` closes the menu).
    pub title_focused: bool,
    /// Whether the focused live input buffer holds non-empty display text (including IME preedit).
    pub title_has_text: bool,
}

pub(super) fn display_text(text: &str, locale: Locale) -> &str {
    if text.is_empty() {
        Key::EditorCommonUntitled.t(locale)
    } else {
        text
    }
}

pub(super) fn text_align(direction: Direction) -> InlineAlign {
    if direction.is_rtl() {
        InlineAlign::Right
    } else {
        InlineAlign::Left
    }
}

/// Lay out the database title row and optional right-side `⋯` block operations button.
/// Returns `(title_hit_rect, ops_button_rect)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_title_row(
    text: &str,
    row_rect: FlowRect,
    axis: InlineAxis,
    direction: Direction,
    title_editing: bool,
    show_ops: bool,
    ops_open: bool,
    palette: &Palette,
    window: &Window,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> (FlowRect, Option<FlowRect>) {
    let style = InlineStyle::new(
        FONT_SANS,
        DATABASE_TITLE_FONT.0,
        DATABASE_TITLE_FONT.1,
        palette.text_primary,
    );
    let align = text_align(direction);
    let ops_reserve = if show_ops {
        TITLE_OPS_GAP + OPS_BTN_SIZE
    } else {
        0.0
    };
    let max_text_w = (row_rect.w - 16.0 - ops_reserve).max(1.0);
    let layout = layout_inline(
        text,
        &style,
        max_text_w,
        row_rect.h,
        InlineBaseline::Of(&style),
        align,
        window,
    );
    let text_w = layout.content_width().ceil().min(max_text_w);
    let content = axis.map_rect(FlowRect::new(8.0, row_rect.y, max_text_w, row_rect.h));
    if !title_editing {
        prims.push(DatabasePrim::Text {
            x: content.x,
            y: content.y,
            layout: Rc::new(layout),
            clip: Some(content),
        });
    }
    if !show_ops {
        return (row_rect, None);
    }
    let logical_ops_x = (8.0 + text_w + TITLE_OPS_GAP)
        .min(row_rect.w - 8.0 - OPS_BTN_SIZE)
        .max(8.0);
    let ops_rect = axis.map_rect(FlowRect::new(
        logical_ops_x,
        row_rect.y + (row_rect.h - OPS_BTN_SIZE) * 0.5,
        OPS_BTN_SIZE,
        OPS_BTN_SIZE,
    ));
    if ops_open {
        prims.push(DatabasePrim::Quad {
            rect: ops_rect,
            fill: Some(palette.hover),
            border: None,
            radius: 4.0,
            dashed: false,
        });
    }
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(
            ops_rect.x + (OPS_BTN_SIZE - OPS_ICON_SIZE) * 0.5,
            ops_rect.y + (OPS_BTN_SIZE - OPS_ICON_SIZE) * 0.5,
            OPS_ICON_SIZE,
            OPS_ICON_SIZE,
        ),
        icon: IconPaint::from_def(&ui_tokens::icons::MORE_HORIZONTAL),
        color: palette.icon,
    });
    authoring_hits.push(DatabaseAuthoringHit {
        rect: ops_rect,
        kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenDatabaseMenu),
        scrolls_x: false,
    });
    let title_hit_rect = axis.map_rect(FlowRect::new(
        0.0,
        row_rect.y,
        (logical_ops_x - 2.0).max(1.0),
        row_rect.h,
    ));
    (title_hit_rect, Some(ops_rect))
}

pub(super) fn measure_database_menu(show_copy_link: bool) -> (f32, f32) {
    let rows = if show_copy_link { 3.0 } else { 2.0 };
    (
        MENU_W,
        MENU_PAD * 2.0 + MENU_INPUT_H + 6.0 + MENU_ROW_H * rows + MENU_DIVIDER_GAP,
    )
}

/// Paint the database block `⋯` menu (`Database title` input, optional Page-only
/// `Copy link to block`, `Copy`, `Delete Database`). Returns the screen-space rect of
/// the title input field.
pub(super) fn render_database_menu_at(
    ctx: &DbRenderCtx<'_>,
    menu: &DatabaseMenuState,
    show_copy_link: bool,
    rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) -> FlowRect {
    prims.push(DatabasePrim::Quad {
        rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let input_rect = FlowRect::new(
        rect.x + MENU_PAD,
        rect.y + MENU_PAD,
        (rect.w - 2.0 * MENU_PAD).max(1.0),
        MENU_INPUT_H,
    );
    prims.push(DatabasePrim::Quad {
        rect: input_rect,
        fill: Some(ctx.palette.background),
        border: Some(if menu.title_focused {
            ctx.palette.brand
        } else {
            ctx.palette.border
        }),
        radius: 4.0,
        dashed: false,
    });
    let live_title = ctx.data.title.plain.as_str();
    let show_placeholder = if menu.title_focused {
        !menu.title_has_text
    } else {
        live_title.is_empty()
    };
    if show_placeholder {
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseTitlePlaceholder.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                400.0,
                ctx.palette.placeholder,
            ),
            input_rect.x + 8.0,
            input_rect.y,
            (input_rect.w - 16.0).max(1.0),
            MENU_INPUT_H,
            InlineAlign::Left,
        ));
    } else if !menu.title_focused {
        prims.push(ctx.single_line_clipped(
            live_title,
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                400.0,
                ctx.palette.text_primary,
            ),
            input_rect.x + 8.0,
            input_rect.y,
            (input_rect.w - 16.0).max(1.0),
            MENU_INPUT_H,
            InlineAlign::Left,
        ));
    }
    let mut row_y = input_rect.bottom() + 6.0;
    if show_copy_link {
        let link_rect = FlowRect::new(
            rect.x + MENU_PAD,
            row_y,
            (rect.w - 2.0 * MENU_PAD).max(1.0),
            MENU_ROW_H,
        );
        push_database_menu_row(
            ctx,
            link_rect,
            Key::EditorCommonCopyLinkToBlock.t(ctx.locale),
            IconPaint::from_def(&ui_tokens::icons::LINK),
            DatabaseViewAction::CopyDatabaseLink,
            false,
            prims,
            hits,
        );
        row_y = link_rect.bottom();
    }

    let copy_rect = FlowRect::new(
        rect.x + MENU_PAD,
        row_y,
        (rect.w - 2.0 * MENU_PAD).max(1.0),
        MENU_ROW_H,
    );
    push_database_menu_row(
        ctx,
        copy_rect,
        Key::EditorCommonCopy.t(ctx.locale),
        IconPaint::from_def(&ui_tokens::icons::COPY),
        DatabaseViewAction::CopyDatabase,
        false,
        prims,
        hits,
    );

    prims.push(DbRenderCtx::hairline(
        FlowRect::new(
            rect.x + MENU_PAD,
            copy_rect.bottom() + 4.0,
            (rect.w - 2.0 * MENU_PAD).max(1.0),
            1.0,
        ),
        ctx.palette.border,
    ));

    let delete_rect = FlowRect::new(
        rect.x + MENU_PAD,
        copy_rect.bottom() + MENU_DIVIDER_GAP,
        (rect.w - 2.0 * MENU_PAD).max(1.0),
        MENU_ROW_H,
    );
    push_database_menu_row(
        ctx,
        delete_rect,
        Key::EditorDatabaseDeleteDatabase.t(ctx.locale),
        IconPaint::from_def(&ui_tokens::icons::DELETE),
        DatabaseViewAction::DeleteDatabase,
        true,
        prims,
        hits,
    );

    input_rect
}

#[allow(clippy::too_many_arguments)]
fn push_database_menu_row(
    ctx: &DbRenderCtx<'_>,
    row_rect: FlowRect,
    label: &str,
    icon: IconPaint,
    action: DatabaseViewAction,
    is_danger: bool,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let (bg, icon_color, ink) = ctx.menu_item_colors(row_rect, is_danger);
    if let Some(fill) = bg {
        prims.push(DatabasePrim::Quad {
            rect: row_rect,
            fill: Some(fill),
            border: None,
            radius: 4.0,
            dashed: false,
        });
    }
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(
            row_rect.x + 6.0,
            row_rect.y + (MENU_ROW_H - 14.0) * 0.5,
            14.0,
            14.0,
        ),
        icon,
        color: icon_color,
    });
    prims.push(ctx.single_line_clipped(
        label,
        InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink),
        row_rect.x + 26.0,
        row_rect.y,
        (row_rect.w - 32.0).max(1.0),
        MENU_ROW_H,
        InlineAlign::Left,
    ));
    hits.push(DatabaseAuthoringHit {
        rect: row_rect,
        kind: DatabaseAuthoringHitKind::View(action),
        scrolls_x: false,
    });
}
