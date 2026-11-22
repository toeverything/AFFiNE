//! Kanban `Add Group` (`0.27.5` `kanban/pc/kanban-view-ui-logic.ts` & `kanban/mobile/kanban-view-ui-logic.ts`):
//! the icon button after the last lane and the popover that names the new group.

use blocksuite_playground_doc::read::DatabaseGroupBy;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseViewAction,
    render::{DatabasePrim, DbRenderCtx},
};

/// Visual width and height of the `Add Group` icon button (`padding: 4px` around a `16px` icon).
pub(super) const ADD_GROUP_W: f32 = 24.0;
/// Minimum touch hit target size for the `Add Group` icon button on touch form factors.
pub(super) const ADD_GROUP_TOUCH_W: f32 = 44.0;
const ADD_GROUP_ICON_SIZE: f32 = 16.0;
const ADD_GROUP_ICON_PAD: f32 = 4.0;
/// Vertical offset placing the `24x24` desktop button centered inside the `32px` header container
/// (`top_y + 1..33`, aligned with the `22px` lane tag pill at `top_y + 6..28`).
const ADD_GROUP_DESKTOP_Y_OFFSET: f32 = 5.0;
const FIELD_H: f32 = 28.0;
const PAD: f32 = 8.0;

/// Footprint width of the `Add Group` button after the last lane.
pub(super) fn add_group_button_width(ctx: &DbRenderCtx<'_>) -> f32 {
    if ctx.form_factor.is_touch_form_factor() {
        ADD_GROUP_TOUCH_W
    } else {
        ADD_GROUP_W
    }
}

/// Whether new groups can be added to the lanes of `group_by` (a select column).
pub(super) fn can_add_group(ctx: &DbRenderCtx<'_>, group_by: &DatabaseGroupBy) -> bool {
    !ctx.mobile_readonly
        && ctx.data.columns.iter().any(|c| {
            c.id == group_by.column_id
                && matches!(c.column_type.as_str(), "select" | "multi-select")
        })
}

/// Paint the `Add Group` icon button aligned with the Kanban lane header at `(x, top_y)`.
pub(super) fn push_add_group_button(
    ctx: &DbRenderCtx<'_>,
    x: f32,
    top_y: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let touch = ctx.form_factor.is_touch_form_factor();
    let hit_rect = if touch {
        FlowRect::new(x, top_y, ADD_GROUP_TOUCH_W, ADD_GROUP_TOUCH_W)
    } else {
        FlowRect::new(
            x,
            top_y + ADD_GROUP_DESKTOP_Y_OFFSET,
            ADD_GROUP_W,
            ADD_GROUP_W,
        )
    };
    let visual_rect = if touch {
        let inset = (ADD_GROUP_TOUCH_W - ADD_GROUP_W) * 0.5;
        FlowRect::new(
            hit_rect.x + inset,
            hit_rect.y + inset,
            ADD_GROUP_W,
            ADD_GROUP_W,
        )
    } else {
        hit_rect
    };
    if ctx.ui_state.authoring.toolbar_panel == Some(super::ActiveToolbarPanel::AddGroup) {
        prims.push(DatabasePrim::Quad {
            rect: visual_rect,
            fill: Some(ctx.palette.hover),
            border: None,
            radius: 4.0,
            dashed: false,
        });
    }
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(
            visual_rect.x + ADD_GROUP_ICON_PAD,
            visual_rect.y + ADD_GROUP_ICON_PAD,
            ADD_GROUP_ICON_SIZE,
            ADD_GROUP_ICON_SIZE,
        ),
        icon: IconPaint::from_def(&ui_tokens::icons::ADD_CURSOR),
        color: ctx.palette.icon,
    });
    hits.push(DatabaseAuthoringHit {
        rect: hit_rect,
        kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenAddGroup),
        scrolls_x: true,
    });
}

pub(super) fn measure_add_group_panel() -> (f32, f32) {
    (240.0, 2.0 * FIELD_H + 3.0 * PAD)
}

/// Paint the `+ Add Group` popover at `rect` (screen space). Returns the rect of its name field.
pub(super) fn render_add_group_panel_at(
    ctx: &DbRenderCtx<'_>,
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
    let field = FlowRect::new(rect.x + PAD, rect.y + PAD, rect.w - 2.0 * PAD, FIELD_H);
    prims.push(DatabasePrim::Quad {
        rect: field,
        fill: Some(ctx.palette.background),
        border: Some(ctx.palette.brand),
        radius: 4.0,
        dashed: false,
    });
    let draft = ctx.ui_state.authoring.group_name_draft.trim();
    if ctx.ui_state.authoring.group_name_draft.is_empty() {
        prims.push(ctx.single_line_clipped(
            Key::EditorDatabaseKanbanGroupNamePlaceholder.t(ctx.locale),
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px + 1.0,
                400.0,
                ctx.palette.placeholder,
            ),
            field.x + 8.0,
            field.y,
            field.w - 16.0,
            FIELD_H,
            InlineAlign::Left,
        ));
    }
    let create = FlowRect::new(field.x, field.bottom() + PAD, field.w, FIELD_H);
    prims.push(DatabasePrim::Quad {
        rect: create,
        fill: Some(if draft.is_empty() {
            ctx.palette.hover
        } else {
            ctx.palette.brand
        }),
        border: None,
        radius: 4.0,
        dashed: false,
    });
    prims.push(ctx.single_line_clipped(
        Key::EditorCommonCreate.t(ctx.locale),
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            500.0,
            if draft.is_empty() {
                ctx.palette.text_secondary
            } else {
                ui::white()
            },
        ),
        create.x,
        create.y,
        create.w,
        FIELD_H,
        InlineAlign::Center,
    ));
    hits.push(DatabaseAuthoringHit {
        rect: create,
        kind: DatabaseAuthoringHitKind::View(DatabaseViewAction::CreateGroup),
        scrolls_x: false,
    });
    field
}
