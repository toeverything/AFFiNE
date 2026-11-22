use std::rc::Rc;

use ui::{Direction, Window};

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineBaseline, InlineStyle, layout_inline},
    i18n::{Key, Locale},
    theme::{FONT_SANS, Palette},
};

use super::DatabasePrim;

pub const DATABASE_TITLE_FONT: (f32, f32) = (20.0, 600.0);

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

pub(super) fn paint_title(
    text: &str,
    rect: FlowRect,
    align: InlineAlign,
    palette: &Palette,
    window: &Window,
    prims: &mut Vec<DatabasePrim>,
) {
    let style = InlineStyle::new(
        FONT_SANS,
        DATABASE_TITLE_FONT.0,
        DATABASE_TITLE_FONT.1,
        palette.text_primary,
    );
    let content = FlowRect::new(rect.x + 8.0, rect.y, (rect.w - 16.0).max(1.0), rect.h);
    let layout = layout_inline(
        text,
        &style,
        content.w,
        content.h,
        InlineBaseline::Of(&style),
        align,
        window,
    );
    prims.push(DatabasePrim::Text {
        x: content.x,
        y: content.y,
        layout: Rc::new(layout),
        clip: Some(content),
    });
}
