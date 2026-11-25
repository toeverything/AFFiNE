//! `View Info` sheet body of the page menu, after the `0.27.5` mobile `DocInfoSheet`: the
//! creation and update times, the workspace tags that the document can carry, and its link
//! counts.

use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use crate::{state::MobileAppState, strings::MobileStrings};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, format_utc_ms,
    row_dir,
};

/// One read-only `(id, icon, label, value)` row of the sheet.
pub(crate) type InfoRow = (&'static str, IconDef, &'static str, String);

/// Time and link rows of the document info of `doc_id`, in display order.
pub(crate) fn doc_info_rows(state: &MobileAppState, doc_id: &str) -> (Vec<InfoRow>, Vec<InfoRow>) {
    let strings = state.locale().strings();
    let mut times = Vec::new();
    if let Some(created) = state.active_workspace().doc_created_ms.get(doc_id) {
        times.push((
            "mobile.sheet.doc_info.created",
            icons::DATE_TIME,
            strings.doc_info_created,
            format_utc_ms(*created),
        ));
    }
    if let Some(doc) = state.doc_by_id(doc_id) {
        times.push((
            "mobile.sheet.doc_info.updated",
            icons::EDIT,
            strings.doc_info_updated,
            format_utc_ms(doc.updated_at_ms),
        ));
    }
    let links = vec![
        (
            "mobile.sheet.doc_info.backlinks",
            icons::LINKED_PAGE,
            strings.backlinks_label,
            state.backlinks_for(doc_id).items.len().to_string(),
        ),
        (
            "mobile.sheet.doc_info.outgoing_links",
            icons::LINK,
            strings.outgoing_links,
            state.outgoing_link_count(doc_id).to_string(),
        ),
    ];
    (times, links)
}

fn group_box(palette: MobilePalette) -> ui::Div {
    div()
        .w_full()
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden()
}

fn info_row(
    id: String,
    (icon, label, value): (IconDef, &str, String),
    trailing_accent: bool,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
) -> ui::Stateful<ui::Div> {
    row_dir(dir)
        .id(id.clone())
        .snapshot(id.clone(), Some("mobile.sheet.panel"))
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .ps(px(14.0), dir)
        .pe(px(14.0), dir)
        .gap(px(10.0))
        .child(a11y_bounds_probe(id, a11y_bounds.clone()))
        .child(
            svg()
                .data(icon.svg.as_bytes())
                .w(px(18.0))
                .h(px(18.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .overflow_hidden()
                .child(label.to_string()),
        )
        .child(
            div()
                .flex_shrink(0.0)
                .text_size(px(13.0))
                .text_color(if trailing_accent {
                    palette.accent
                } else {
                    palette.text_secondary
                })
                .child(value),
        )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_doc_info_content(
    state: &MobileAppState,
    compact: bool,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let ws_id = state.active_workspace_id().to_string();
    let doc_id = state.page_doc_id().unwrap_or_default().to_string();
    let doc_tags = state
        .doc_by_id(&doc_id)
        .map(|d| d.tags.clone())
        .unwrap_or_default();
    let (times, links) = doc_info_rows(state, &doc_id);
    let rows_box = |rows: Vec<InfoRow>| {
        let mut list = group_box(palette);
        for (idx, (id, icon, label, value)) in rows.into_iter().enumerate() {
            let mut row = info_row(
                id.to_string(),
                (icon, label, value),
                false,
                palette,
                dir,
                a11y_bounds,
            );
            if idx > 0 {
                row = row.border_t(px(1.0)).border_color(palette.border);
            }
            list = list.child(row);
        }
        list
    };

    let mut tags_box = group_box(palette);
    let tags = &state.active_workspace().tags;
    if tags.is_empty() {
        tags_box = tags_box.child(
            div()
                .w_full()
                .p(px(14.0))
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(strings.empty_list_label),
        );
    }
    for (idx, (tag_id, name)) in tags.iter().enumerate() {
        let on = doc_tags.contains(tag_id);
        let mut row = info_row(
            doc_info_tag_id(tag_id),
            (icons::TAG, name, if on { "✓" } else { "" }.to_string()),
            true,
            palette,
            dir,
            a11y_bounds,
        );
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        if accepts_input {
            let (ws_id, doc_id, tag_id) = (ws_id.clone(), doc_id.clone(), tag_id.clone());
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.toggle_doc_tag_action(&ws_id, &doc_id, &tag_id, t);
                cx.notify();
            }));
        }
        tags_box = tags_box.child(row);
    }

    let heading = |text: &'static str| {
        div()
            .w_full()
            .ps(px(4.0), dir)
            .text_size(px(12.0))
            .text_color(palette.text_secondary)
            .align_start_for(dir)
            .child(text)
    };
    let column = || div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(8.0));
    let tags_column = column().child(heading(strings.tags)).child(tags_box);
    let info_column = column().child(rows_box(times));
    if compact {
        // A short landscape sheet shows the tags beside the times and links.
        row_dir(dir)
            .w_full()
            .gap(px(10.0))
            .items_start()
            .child(info_column.child(rows_box(links)))
            .child(tags_column)
            .into_any_element()
    } else {
        info_column
            .w_full()
            .child(tags_column)
            .child(rows_box(links))
            .into_any_element()
    }
}

/// Accessibility ID of the tag row of `tag_id` in the `View Info` sheet.
pub(crate) fn doc_info_tag_id(tag_id: &str) -> String {
    format!("mobile.sheet.doc_info.tag.{tag_id}")
}
