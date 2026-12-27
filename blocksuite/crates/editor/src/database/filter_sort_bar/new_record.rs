//! `New Record` of the view tools (`0.27.5` `DataViewHeaderToolsAddRow`).

use std::rc::Rc;

use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineBaseline, InlineLayout, InlineStyle, layout_inline},
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{DatabasePrim, DbRenderCtx};

/// `data-view-component-button`: a 1 px border, 8 px padding, and a 20 px icon 4 px before the
/// label, which keeps a 4 px gap to the empty postfix.
const ICON: f32 = 20.0;
const CHROME: f32 = 1.0 + 8.0 + ICON + 4.0 + 4.0 + 8.0 + 1.0;

/// The medium 14 px label, laid out on a line of height `h`.
pub(super) fn label(ctx: &DbRenderCtx<'_>, h: f32) -> Rc<InlineLayout> {
    let style = InlineStyle::new(
        FONT_SANS,
        TYPOGRAPHY.font_sm_px,
        500.0,
        ctx.palette.text_primary,
    );
    Rc::new(layout_inline(
        Key::EditorDatabaseToolbarNewRecord.t(ctx.locale),
        &style,
        f32::MAX,
        h,
        InlineBaseline::Of(&style),
        InlineAlign::Left,
        ctx.window,
    ))
}

pub(super) fn width(label: &InlineLayout) -> f32 {
    (label.content_width() + CHROME).ceil()
}

/// Paints the bordered button in `rect`, with the hover fill under the pointer.
pub(super) fn paint(
    ctx: &DbRenderCtx<'_>,
    rect: FlowRect,
    label: Rc<InlineLayout>,
    ink: ui::Hsla,
    prims: &mut Vec<DatabasePrim>,
) {
    let hovered = ctx
        .pointer_in_view
        .is_some_and(|p| rect.contains(p.x.into(), p.y.into()));
    prims.push(DatabasePrim::Quad {
        rect,
        fill: hovered.then_some(ctx.palette.hover),
        border: Some(ctx.inside_border()),
        radius: 4.0,
        dashed: false,
    });
    let icon_x = if ctx.direction.is_rtl() {
        rect.right() - 9.0 - ICON
    } else {
        rect.x + 9.0
    };
    let text_x = if ctx.direction.is_rtl() {
        icon_x - 4.0 - label.content_width()
    } else {
        icon_x + ICON + 4.0
    };
    prims.push(DatabasePrim::Icon {
        rect: FlowRect::new(icon_x, rect.y + (rect.h - ICON) * 0.5, ICON, ICON),
        icon: IconPaint::from_def(&icons::PLUS),
        color: ink,
    });
    prims.push(DatabasePrim::Text {
        x: text_x,
        y: rect.y,
        layout: label,
        clip: Some(rect),
    });
}
