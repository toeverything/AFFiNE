//! `Table of contents` sheet body, after `0.27.5` `MobileOutlineMenu`: the title and the H1–H6
//! headings of the open page, indented 20 px per level, the entry at the reading position in the
//! emphasis color. A page without headings, or in Edgeless mode, lists nothing.

use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};
use ui_kit::LogicalStyled;

use crate::{
    explorer_model::row_window_overscan,
    state::{MobileAppState, TocEntry},
};

use super::{A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe};

pub(super) fn render_toc_content(
    state: &MobileAppState,
    viewport_h: f32,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let row_h = TocEntry::ROW_H;
    let entries = &state.page_session.toc;
    let rows = row_window_overscan(
        entries.len(),
        row_h,
        0.0,
        state.sheet_scroll_y,
        viewport_h,
        2.0 * row_h,
    );
    let mut list = div().w_full().px(px(12.0)).flex().flex_col();
    if rows.leading_spacer > 0.0 {
        list = list.child(div().h(px(rows.leading_spacer)).flex_shrink(0.0));
    }
    for idx in rows.visible_range {
        let entry = &entries[idx];
        let id = format!("mobile.sheet.toc.{idx}");
        let indent = 8.0 + 20.0 * f32::from(entry.level.saturating_sub(1));
        let mut row = div()
            .id(id.clone())
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .w_full()
            .h(px(row_h))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .ps(px(indent), dir)
            .pe(px(8.0), dir)
            .overflow_hidden()
            .text_size(px(17.0))
            .text_color(if entry.active {
                palette.accent
            } else {
                palette.text_primary
            })
            .align_start_for(dir)
            .child(a11y_bounds_probe(id, a11y_bounds.clone()))
            .child(div().truncate().child(entry.text.clone()));
        if accepts_input {
            let heading = entry.heading.clone();
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.reveal_toc_entry(heading.clone(), t);
                cx.notify();
            }));
        }
        list = list.child(row);
    }
    if rows.trailing_spacer > 0.0 {
        list = list.child(div().h(px(rows.trailing_spacer)).flex_shrink(0.0));
    }
    list.into_any_element()
}
