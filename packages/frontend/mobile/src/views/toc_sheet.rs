//! `Table of contents` sheet body, after `0.27.5` `MobileOutlineMenu`: the title and the H1–H6
//! headings of the open page, indented 20 px per level, the entry at the reading position in the
//! emphasis color. A page without headings, or in Edgeless mode, lists nothing.

use affine_client::Origin;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};
use ui_kit::LogicalStyled;

use crate::{
    explorer_model::row_window_overscan,
    state::{MobileAppState, MobileRoute, TocEntry},
    strings::MobileStrings,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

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
            .snapshot(id.clone(), Some("mobile.sheet.panel"))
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

pub(super) fn render_backlinks_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let doc_id = match &state.route {
        MobileRoute::Page(id) => id.clone(),
        _ => String::new(),
    };
    let bl = state.backlinks_for(&doc_id);
    if bl.items.is_empty() {
        return div()
            .w_full()
            .p(px(14.0))
            .rounded(px(10.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .text_size(px(13.0))
            .text_color(palette.text_secondary)
            .align_start_for(dir)
            .child(strings.empty_list_label)
            .into_any_element();
    }
    let mut bl_box = div()
        .w_full()
        .rounded(px(10.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (idx, item) in bl.items.iter().enumerate() {
        let src_id = item.source_doc_id.clone();
        let origin_doc_id = doc_id.clone();
        let block_id = item.source_block_id.clone();
        let src_title = state
            .doc_by_id(&src_id)
            .map(|d| d.display_title(state.locale()))
            .unwrap_or_else(|| src_id.clone());
        let bl_id = format!("mobile.sheet.backlink.{idx}");
        let mut row = row_dir(dir)
            .id(bl_id.clone())
            .snapshot(bl_id.clone(), Some("mobile.sheet.panel"))
            .relative()
            .h(px(46.0))
            .flex_shrink(0.0)
            .ps(px(12.0), dir)
            .pe(px(12.0), dir)
            .child(a11y_bounds_probe(bl_id, a11y_bounds.clone()))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .child(src_title),
            );
        if accepts_input {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.close_sheet(t);
                this.state.open_doc(
                    &src_id,
                    Origin::Backlink {
                        source_doc_id: origin_doc_id.clone(),
                        block_id: Some(block_id.clone()),
                    },
                );
                cx.notify();
            }));
        }
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        bl_box = bl_box.child(row);
    }
    bl_box.into_any_element()
}
