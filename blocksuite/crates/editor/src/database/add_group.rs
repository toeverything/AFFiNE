//! Kanban `+ Add Group` (`0.27.5` `kanban/pc/add-group`): the button after the last lane and
//! the popover that names the new group.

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

/// Width of the `+ Add Group` button after the last lane.
pub(super) const ADD_GROUP_W: f32 = 132.0;
const FIELD_H: f32 = 28.0;
const PAD: f32 = 8.0;

/// Whether new groups can be added to the lanes of `group_by` (a select column).
pub(super) fn can_add_group(ctx: &DbRenderCtx<'_>, group_by: &DatabaseGroupBy) -> bool {
    !ctx.mobile_readonly
        && ctx.data.columns.iter().any(|c| {
            c.id == group_by.column_id
                && matches!(c.column_type.as_str(), "select" | "multi-select")
        })
}

/// Paint the `+ Add Group` button at `(x, y)`.
pub(super) fn push_add_group_button(
    ctx: &DbRenderCtx<'_>,
    x: f32,
    y: f32,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let rect = FlowRect::new(x, y, ADD_GROUP_W, FIELD_H);
    if ctx.ui_state.authoring.toolbar_panel == Some(super::ActiveToolbarPanel::AddGroup) {
        prims.push(DatabasePrim::Quad {
            rect,
            fill: Some(ctx.palette.hover),
            border: None,
            radius: 4.0,
            dashed: false,
        });
    }
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(rect.x + 8.0, rect.y + 7.0, 14.0, 14.0),
        icon: IconPaint::from_def(&ui_tokens::icons::PLUS),
        color: ctx.palette.icon,
    });
    prims.push(ctx.single_line_clipped(
        Key::EditorDatabaseKanbanAddGroup.t(ctx.locale),
        InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            500.0,
            ctx.palette.text_secondary,
        ),
        rect.x + 28.0,
        rect.y,
        rect.w - 34.0,
        FIELD_H,
        InlineAlign::Left,
    ));
    hits.push(DatabaseAuthoringHit {
        rect,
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
