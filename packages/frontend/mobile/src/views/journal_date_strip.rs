//! Week strip below the header of a journal page, after the `0.27.5` `JournalDatePicker` week
//! view: seven day cells with journal dots, previous and next week, and `Today`.

use affine_i18n::Key;
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use crate::locale_format;
use crate::state::MobileAppState;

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
#[allow(clippy::too_many_arguments)]
pub(super) fn render_journal_date_strip(
    state: &MobileAppState,
    doc_id: &str,
    viewport_h: f32,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> Option<impl IntoElement> {
    let selected = state.doc_by_id(doc_id)?.journal_date.clone()?;
    let date = state.journal_strip_date(doc_id)?;
    let week = week_days_for_date(&date);
    let expanded = state.page_session.journal_month_expanded;
    let month = super::shift_iso_month(if expanded { &date } else { &week[3].1 }, 0);
    let month_label = locale_format::journal_month_title(state.locale(), &month);
    let weeks = if expanded {
        super::month_weeks(&date)
    } else {
        vec![week]
    };
    let today = state.today_date.as_str();
    let week_day_labels: Vec<&str> = locale_format::journal_week_days(locale).collect();

    let week_button = |(id, icon, step): (&'static str, IconDef, i64),
                       cx: &mut Context<MobileShellView>| {
        div()
            .id(id)
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.shell.root")),
            )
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

    let mut title_row = row_dir(dir)
        .w_full()
        .h(px(44.0))
        .child(week_button(WEEK_BUTTONS[0], cx))
        .child(
            row_dir(dir)
                .id("mobile.page.journal_strip.calendar_btn")
                .snapshot(
                    ui::snap_id!("mobile.page.journal_strip.calendar_btn"),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
                .relative()
                .h(px(44.0))
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .justify_center()
                .text_size(px(14.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .gap(px(6.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.state.toggle_journal_calendar();
                    cx.notify();
                }))
                .child(a11y_bounds_probe(
                    "mobile.page.journal_strip.calendar_btn",
                    a11y_bounds.clone(),
                ))
                .child(month_label)
                .child(
                    svg()
                        .data(if expanded {
                            icons::ARROW_UP_SMALL.svg.as_bytes()
                        } else {
                            icons::ARROW_DOWN_SMALL.svg.as_bytes()
                        })
                        .size(px(12.0))
                        .text_color(palette.text_secondary),
                ),
        );
    if state.journal_strip_shows_today(doc_id) {
        let id = "mobile.page.journal_strip.today_btn";
        title_row = title_row.child(
            div()
                .id(id)
                .snapshot(
                    ui::snap_id!("{id}"),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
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
                    this.pick_journal_day(&today, t);
                    cx.notify();
                }))
                .child(a11y_bounds_probe(id, a11y_bounds.clone()))
                .child(Key::MobileShellTodayBtnLabel.t(locale)),
        );
    }
    title_row = title_row.child(week_button(WEEK_BUTTONS[1], cx));

    let mut grid = div().w_full().flex().flex_col();
    if expanded {
        grid = grid.child(row_dir(dir).w_full().h(px(20.0)).gap(px(0.5)).children(
            week_day_labels.iter().map(|label| {
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .justify_center()
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .child(*label)
            }),
        ));
    }
    let calendar_height = weeks.len() as f32 * 48.0;
    let visible_height = super::journal_month_viewport_height(viewport_h).min(calendar_height);
    let scroll_limit = (calendar_height - visible_height).max(0.0);
    let scroll_y = if expanded {
        state
            .page_session
            .journal_month_scroll_y
            .clamp(0.0, scroll_limit)
    } else {
        0.0
    };
    let mut week_rows = div().w_full().flex().flex_col();
    for (row, week) in weeks.into_iter().enumerate() {
        let top = row as f32 * 48.0 - scroll_y;
        let visible = !expanded || (top >= -0.5 && top + 48.0 <= visible_height + 0.5);
        let mut days = row_dir(dir).w_full().h(px(48.0)).gap(px(0.5));
        for (idx, (day_num, date)) in week.into_iter().enumerate() {
            if expanded && !date.starts_with(month.get(..7).unwrap_or_default()) {
                days = days.child(div().flex_1().min_w(px(0.0)));
                continue;
            }
            let has_journal = state.has_journal_on(&date);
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
                .when(visible, |cell| {
                    cell.snapshot(
                        ui::snap_id!("{id}"),
                        Some(ui::snap_id!("mobile.shell.root")),
                    )
                })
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
                .children((!expanded).then(|| {
                    div()
                        .text_size(px(11.0))
                        .text_color(if is_selected {
                            ui::white()
                        } else {
                            palette.text_secondary
                        })
                        .children(week_day_labels.get(idx).copied())
                }))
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
            cell = cell.child(
                div()
                    .w(px(3.0))
                    .h(px(3.0))
                    .rounded(px(1.5))
                    .bg(if !has_journal {
                        ui::transparent_black()
                    } else if is_selected {
                        ui::white()
                    } else {
                        palette.accent
                    }),
            );
            if is_selected {
                cell = cell.bg(palette.accent);
            } else {
                cell = cell.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.pick_journal_day(&date, t);
                    cx.notify();
                }));
            }
            days = days.child(cell);
        }
        week_rows = week_rows.child(days);
    }

    grid = if expanded {
        let id = super::JOURNAL_MONTH_VIEWPORT;
        grid.child(
            div()
                .id(id)
                .snapshot(
                    ui::snap_id!("{id}"),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
                .relative()
                .w_full()
                .h(px(visible_height))
                .overflow_hidden()
                .child(a11y_bounds_probe(id, a11y_bounds.clone()))
                .child(week_rows.mt(px(-scroll_y)))
                .on_scroll(cx.listener(move |this, event: &ui::ScrollEvent, _, cx| {
                    let delta: f32 = event.delta.pixel_delta(px(32.0)).y.into();
                    this.state.page_session.journal_month_scroll_y =
                        (this.state.page_session.journal_month_scroll_y - delta)
                            .clamp(0.0, scroll_limit);
                    cx.stop_propagation();
                    cx.notify();
                })),
        )
    } else {
        grid.child(week_rows)
    };
    Some(
        div()
            .id("mobile.page.journal_strip")
            .snapshot(
                ui::snap_id!("mobile.page.journal_strip"),
                Some(ui::snap_id!("mobile.shell.root")),
            )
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
            .child(grid),
    )
}
