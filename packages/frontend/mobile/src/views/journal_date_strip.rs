//! Week strip below the header of a journal page, after the `0.27.5` `JournalDatePicker` week
//! view: seven day cells with journal dots, previous and next week, and `Today`.

use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use crate::{state::MobileAppState, strings::MobileStrings};

use super::{
    A11yBoundsMap, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir, week_days_for_date,
};

/// IDs and steps of the two week buttons, in reading order.
const WEEK_BUTTONS: [(&str, IconDef, i64); 2] = [
    (
        "mobile.page.journal_strip.prev_btn",
        icons::ARROW_LEFT_SMALL,
        -1,
    ),
    (
        "mobile.page.journal_strip.next_btn",
        icons::ARROW_RIGHT_SMALL,
        1,
    ),
];

/// The strip of `doc_id`, or `None` when the document is no journal.
pub(super) fn render_journal_date_strip(
    state: &MobileAppState,
    doc_id: &str,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> Option<impl IntoElement> {
    let selected = state.doc_by_id(doc_id)?.journal_date.clone()?;
    let week = week_days_for_date(&state.journal_strip_date(doc_id)?);
    let today = state.today_date.as_str();

    let week_button = |(id, icon, step): (&'static str, IconDef, i64),
                       cx: &mut Context<MobileShellView>| {
        div()
            .id(id)
            .snapshot(id, Some("mobile.shell.root"))
            .relative()
            .w(px(44.0))
            .h(px(44.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state.shift_journal_strip(step);
                cx.notify();
            }))
            .child(a11y_bounds_probe(id, a11y_bounds.clone()))
            .child(
                svg()
                    .data(icon.svg.as_bytes())
                    .mirror_in_rtl(true)
                    .w(px(15.0))
                    .h(px(15.0))
                    .text_color(palette.text_secondary),
            )
    };

    // The month of the shown week, as the `0.27.5` header title shows it.
    let month = week[3].2.get(..7).unwrap_or_default().to_string();
    let mut title_row = row_dir(dir)
        .w_full()
        .h(px(44.0))
        .child(week_button(WEEK_BUTTONS[0], cx))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .justify_center()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(month),
        );
    if state.journal_strip_shows_today(doc_id) {
        let id = "mobile.page.journal_strip.today_btn";
        title_row = title_row.child(
            div()
                .id(id)
                .snapshot(id, Some("mobile.shell.root"))
                .relative()
                .h(px(44.0))
                .min_w(px(44.0))
                .px(px(8.0))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(palette.accent)
                .on_click(cx.listener(|this, _, _, cx| {
                    let (t, today) = (this.now_ms(cx), this.state.today_date.clone());
                    this.state.open_journal_date(&today, t);
                    cx.notify();
                }))
                .child(a11y_bounds_probe(id, a11y_bounds.clone()))
                .child(strings.today_btn_label),
        );
    }
    title_row = title_row.child(week_button(WEEK_BUTTONS[1], cx));

    let mut days = row_dir(dir).w_full().h(px(48.0)).gap(px(4.0));
    for (idx, (_, day_num, date)) in week.into_iter().enumerate() {
        let id = format!("mobile.page.journal_strip.day.{date}");
        let is_selected = date == selected;
        let text_color = if is_selected {
            ui::white()
        } else if date == today {
            palette.accent
        } else {
            palette.text_primary
        };
        let mut cell = div()
            .id(id.clone())
            .snapshot(id.clone(), Some("mobile.shell.root"))
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h(px(48.0))
            .rounded(px(8.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(a11y_bounds_probe(id, a11y_bounds.clone()))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(if is_selected {
                        ui::white()
                    } else {
                        palette.text_secondary
                    })
                    .child(strings.weekday_short[idx]),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(if is_selected {
                        ui::FontWeight::SEMIBOLD
                    } else {
                        ui::FontWeight::NORMAL
                    })
                    .text_color(text_color)
                    .child(day_num),
            );
        cell = cell.child(div().w(px(3.0)).h(px(3.0)).rounded(px(1.5)).bg(
            if !state.has_journal_on(&date) {
                ui::transparent_black()
            } else if is_selected {
                ui::white()
            } else {
                palette.accent
            },
        ));
        if is_selected {
            cell = cell.bg(palette.accent);
        } else {
            cell = cell.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.open_journal_date(&date, t);
                cx.notify();
            }));
        }
        days = days.child(cell);
    }

    Some(
        div()
            .id("mobile.page.journal_strip")
            .snapshot("mobile.page.journal_strip", Some("mobile.shell.root"))
            .w_full()
            .flex_shrink(0.0)
            .ps(px(4.0), dir)
            .pe(px(4.0), dir)
            .pb(px(6.0))
            .bg(palette.bg_surface)
            .border_b_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .child(title_row)
            .child(days),
    )
}
