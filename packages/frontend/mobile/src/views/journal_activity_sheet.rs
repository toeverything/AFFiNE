//! `Today's activity` of a journal: the documents created and updated on its date, as the
//! `0.27.5` `JournalTodayActivityMenuItem` lists them.

use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    a11y::a11y_bounds_probe_clipped,
    state::{DocMode, MobileAppState, MobileDocRecord, MobileTab},
    strings::MobileStrings,
};

use super::{A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, row_dir};

/// Accessibility ID of the row of `doc_id` in the `created` or `updated` list.
pub(crate) fn journal_activity_row_id(updated: bool, doc_id: &str) -> String {
    let list = if updated { "updated" } else { "created" };
    format!("mobile.sheet.journal_activity.{list}.{doc_id}")
}

/// Height of the `Created` and `Updated` titles.
pub(crate) const TITLE_H: f32 = 20.0;
/// Height of a document row and of the empty row of a list.
pub(crate) const ROW_H: f32 = 48.0;
/// Gap between the titles and the lists.
pub(crate) const GAP: f32 = 10.0;
/// Border width of a list.
pub(crate) const BORDER: f32 = 1.0;

/// The untrashed documents of `ids`, in the order of `ids`. A document can go to the trash
/// after the sheet read the list.
pub(crate) fn journal_activity_docs<'a>(
    state: &'a MobileAppState,
    ids: &[String],
) -> Vec<&'a MobileDocRecord> {
    ids.iter()
        .filter_map(|id| state.doc_by_id(id))
        .filter(|doc| !doc.trashed)
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_journal_activity_content(
    state: &MobileAppState,
    viewport_h: f32,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let viewport = state.sheet_list_viewport(viewport_h);
    let scroll = state.sheet_scroll_y;
    let visible = |top: f32| top >= scroll - 0.5 && top + ROW_H <= scroll + viewport + 0.5;
    let Some(activity) = state.listed_journal_activity() else {
        return div().into_any_element();
    };
    let locale = state.locale();
    let mut content = div().w_full().flex().flex_col().gap(px(GAP));
    let mut top = 0.0;
    for (updated, ids) in [(false, &activity.created), (true, &activity.updated)] {
        let (title, empty) = if updated {
            (strings.journal_updated_today, strings.journal_updated_empty)
        } else {
            (strings.journal_created_today, strings.journal_created_empty)
        };
        content = content.child(
            div()
                .w_full()
                .h(px(TITLE_H))
                .ps(px(4.0), dir)
                .text_size(px(15.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(title),
        );
        top += TITLE_H + GAP + BORDER;
        let mut list = div()
            .w_full()
            .rounded(px(22.0))
            .bg(palette.bg_canvas)
            .border_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .overflow_hidden();
        let docs = journal_activity_docs(state, ids);
        let window = state.sheet_list_window(top, docs.len(), ROW_H, viewport_h);
        list = list.when(window.leading_spacer > 0.0, |list| {
            list.child(div().h(px(window.leading_spacer)).flex_shrink(0.0))
        });
        top += window.leading_spacer;
        for index in window.visible_range {
            let doc = docs[index];
            let icon = match (doc.journal_date.is_some(), doc.primary_mode) {
                (true, _) => icons::TODAY,
                (false, DocMode::Edgeless) => icons::EDGELESS,
                (false, DocMode::Page) => icons::PAGE,
            };
            let id = journal_activity_row_id(updated, &doc.id);
            let mut row = row_dir(dir)
                .id(id.clone())
                .relative()
                .h(px(ROW_H))
                .flex_shrink(0.0)
                .ps(px(14.0), dir)
                .pe(px(14.0), dir)
                .gap(px(10.0))
                .when(visible(top), |row| {
                    row.snapshot(ui::snap_id!("{id}"), Some("mobile.sheet.panel"))
                })
                .child(a11y_bounds_probe_clipped(id, a11y_bounds.clone()))
                .child(
                    svg()
                        .data(icon.svg.as_bytes())
                        .w(px(20.0))
                        .h(px(20.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_secondary),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(14.0))
                        .text_color(palette.text_primary)
                        .child(doc.display_title(locale)),
                );
            if index > 0 {
                row = row.border_t(px(BORDER)).border_color(palette.border);
            }
            if accepts_input {
                let doc_id = doc.id.clone();
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.state.activate_journal_activity(&doc_id, t);
                    cx.notify();
                }));
            }
            list = list.child(row);
            top += ROW_H;
        }
        list = list.when(window.trailing_spacer > 0.0, |list| {
            list.child(div().h(px(window.trailing_spacer)).flex_shrink(0.0))
        });
        top += window.trailing_spacer;
        if docs.is_empty() {
            list = list.child(
                div()
                    .w_full()
                    .h(px(ROW_H))
                    .flex()
                    .items_center()
                    .px(px(14.0))
                    .text_size(px(14.0))
                    .text_color(palette.text_subtle)
                    .align_start_for(dir)
                    .child(empty),
            );
            top += ROW_H;
        }
        content = content.child(list);
        top += BORDER + GAP;
    }
    content.into_any_element()
}

impl MobileShellView {
    pub(super) fn open_today_journal(&mut self, now_ms: f64) -> bool {
        self.state.switch_tab(MobileTab::Journals, now_ms);
        let today = self.state.today_date.clone();
        self.state.select_journal_date(&today);
        self.state.page_session.reset_journal_calendar();
        self.open_or_create_journal_action(&today, now_ms);
        true
    }

    pub(super) fn pick_journal_day(&mut self, date: &str, now_ms: f64) -> bool {
        if self.state.has_journal_on(date) {
            return self.state.open_journal_date(date, now_ms);
        }
        !self.open_or_create_journal_action(date, now_ms).is_empty()
    }
}
