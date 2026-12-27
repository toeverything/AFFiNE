//! Mobile `Journals` tab screen: the month of the selected date centered in the header, the week
//! strip below it (a horizontal swipe moves it by one week), `Today`, journal day dots, and pure
//! Gregorian calendar week derivation.

use affine_i18n::Key;
use ui::prelude::FluentBuilder;
use ui::{
    ClickEvent, Context, Direction, Hsla, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseUpEvent, ParentElement, Pixels, Point, StatefulInteractiveElement, Styled,
    div, px, svg,
};
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::{
    Locale, locale_format,
    state::{MobileAppState, MobileDocRecord, MobileSheet},
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
};

/// The swipe distance that moves the week strip by one week (`HORIZONTAL_SWIPE_THRESHOLD`).
const WEEK_SWIPE_PX: f32 = 2.0 * DAY_CELL_H;
/// Height of a day cell of the week strip (`CELL_HEIGHT`).
pub(crate) const DAY_CELL_H: f32 = 34.0;
/// Height of the touch target of a day.
pub(crate) const DAY_TARGET_H: f32 = 44.0;

/// Inline padding of the row of day targets: `14 px` puts each cell at its `WeekRow` place, and a
/// width under `336 px` takes it down so that seven targets keep `44 pt`.
pub(crate) fn day_target_inset(width: f32) -> f32 {
    ((width - 7.0 * DAY_TARGET_H) / 2.0).clamp(0.0, 14.0)
}
pub(crate) const JOURNALS_WEEK_STRIP: &str = "mobile.journals.week_strip";

/// Pointer/touch swipe state on the `Journals` week strip.
#[derive(Default)]
pub(super) struct JournalSwipe {
    pub(super) strokes: super::touch_strokes::TouchStrokeClaims,
    pub(super) touch_start_x: Option<Pixels>,
    pub(super) pointer_start: Option<Point<Pixels>>,
}

/// Minimum pointer distance inside a day cell treated as a drag rather than a tap/click.
const CLICK_DRAG_SLOP_PX: f32 = 10.0;

/// Selected journal day dot color: high-contrast white on the primary-blue selected pill, primary
/// blue on unselected days (`DayCell` `--affine-v2-button-pureWhiteText` / `--affine-v2-button-primary`).
pub(crate) fn journal_day_dot_color(is_selected: bool, palette: MobilePalette) -> Hsla {
    if is_selected {
        ui::white()
    } else {
        palette.button_primary
    }
}

fn is_default_journal_title(title: &str, date: &str) -> bool {
    title.trim().is_empty()
        || Locale::ALL
            .into_iter()
            .any(|locale| title == affine_i18n::mobile_journal_title(locale, &date))
}

/// Localized eyebrow and title for the `Journals` card without altering stored CRDT doc titles.
pub(crate) fn journal_card_copy(
    selected_date: &str,
    today_date: &str,
    selected_doc: Option<&MobileDocRecord>,
    locale: Locale,
) -> (String, String) {
    let day_label = locale_format::journal_day_title(locale, selected_date);
    let eyebrow = if selected_date == today_date {
        Key::MobileShellTodayJournal.t(locale).to_string()
    } else {
        day_label.clone()
    };
    let title = selected_doc
        .filter(|d| !is_default_journal_title(&d.title, selected_date))
        .map(|d| d.title.clone())
        .unwrap_or_else(|| affine_i18n::mobile_journal_title(locale, &day_label));
    (eyebrow, title)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_journals(
    state: &MobileAppState,
    viewport_w: f32,
    viewport_h: f32,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> impl IntoElement {
    let selected_date = state.selected_journal_date.clone();

    // `PageHeader` with the month of the selected date centered (`i18nTime`, month accuracy).
    let mut header = row_dir(dir)
        .id("mobile.journals.header")
        .snapshot(
            ui::snap_id!("mobile.journals.header"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .relative()
        .w_full()
        .h(px(44.0))
        .flex_shrink(0.0)
        .justify_end()
        .bg(palette.bg_primary)
        .ps(px(6.0), dir)
        .pe(px(6.0), dir)
        .child(
            div()
                .absolute()
                .top_0()
                .bottom(px(0.0))
                .inset_s(px(100.0), dir)
                .inset_e(px(100.0), dir)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(17.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .truncate()
                .child(locale_format::journal_month_title(locale, &selected_date)),
        );
    if selected_date != state.today_date {
        let today_target = state.today_date.clone();
        header = header.child(
            div()
                .id("mobile.journals.today_btn")
                .snapshot(
                    ui::snap_id!("mobile.journals.today_btn"),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
                .relative()
                .h(px(44.0))
                .min_w(px(44.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(15.0))
                .text_color(palette.accent)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.pick_journal_day(&today_target, t);
                    cx.notify();
                }))
                .child(a11y_bounds_probe(
                    "mobile.journals.today_btn",
                    a11y_bounds.clone(),
                ))
                .child(Key::MobileShellTodayBtnLabel.t(locale)),
        );
    }

    // `JournalDatePicker` in week mode: the weekday header and the week of the selected date,
    // which a horizontal swipe moves by one week.
    let compact = viewport_h < 460.0;
    let mut weekdays = row_dir(dir).w_full().px(px(16.0)).gap(px(4.0));
    for label in locale_format::journal_week_days(locale) {
        weekdays = weekdays.child(
            div()
                .flex_1()
                .min_w(px(DAY_CELL_H))
                .h(px(DAY_CELL_H))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(17.0))
                .text_color(palette.text_secondary)
                .child(label),
        );
    }
    // A day is a 44 pt touch target around its 34 px cell: the targets split the row without a
    // gap, so each cell sits where `WeekRow` puts it (`padding: 0 16px`, `gap: 4px`).
    let target_inset = day_target_inset(viewport_w);
    let cell_w = (viewport_w - 56.0) / 7.0;
    let mut days = row_dir(dir).w_full().px(px(target_inset));
    for (day_num, iso_date) in week_days_for_date(&selected_date) {
        let is_selected = iso_date == selected_date;
        let day_id = format!("mobile.journals.day.{iso_date}");
        let mut cell = div()
            .relative()
            .w(px(cell_w))
            .min_w(px(DAY_CELL_H))
            .h(px(DAY_CELL_H))
            .rounded(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(17.0))
            .text_color(palette.text_primary)
            .child(day_num);
        if is_selected {
            cell = cell
                .bg(palette.button_primary)
                .text_color(ui::white())
                .font_weight(ui::FontWeight::SEMIBOLD);
        }
        if state.has_journal_on(&iso_date) {
            cell = cell.child(
                div()
                    .absolute()
                    .bottom(px(3.0))
                    .inset_s(px(0.0), dir)
                    .inset_e(px(0.0), dir)
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .size(px(3.0))
                            .rounded(px(1.5))
                            .bg(journal_day_dot_color(is_selected, palette)),
                    ),
            );
        }
        let click_date = iso_date;
        days = days.child(
            div()
                .id(day_id.clone())
                .snapshot(
                    ui::snap_id!("{day_id}"),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .h(px(DAY_TARGET_H))
                .my(px((DAY_CELL_H - DAY_TARGET_H) / 2.0))
                .flex()
                .items_center()
                .justify_center()
                .child(a11y_bounds_probe(day_id, a11y_bounds.clone()))
                .child(cell)
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    if let ClickEvent::Mouse(mouse) = event {
                        let dx = f32::from(mouse.up.position.x - mouse.down.position.x);
                        let dy = f32::from(mouse.up.position.y - mouse.down.position.y);
                        if dx.hypot(dy) > CLICK_DRAG_SLOP_PX {
                            return;
                        }
                    }
                    let t = this.now_ms(cx);
                    this.pick_journal_day(&click_date, t);
                    cx.notify();
                })),
        );
    }
    let touch_marker = super::touch_strokes::stroke_claim_overlay(
        |state| {
            state.route == crate::state::MobileRoute::Journals
                && state.active_sheet == MobileSheet::None
        },
        |this, stroke| this.journal_swipe.strokes.claim(stroke),
        cx,
    );
    let day_strip = div()
        .id(JOURNALS_WEEK_STRIP)
        .snapshot(
            ui::snap_id!("{JOURNALS_WEEK_STRIP}"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .relative()
        .w_full()
        .flex_shrink(0.0)
        .pb(px(10.0))
        .bg(palette.bg_primary)
        .border_b_1()
        .border_color(palette.mobile_border)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, _| {
                this.journal_swipe.pointer_start = Some(event.position);
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, _, cx| {
                if this.finish_journal_pointer_swipe(event.position) {
                    cx.notify();
                }
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, _, cx| {
                if this.finish_journal_pointer_swipe(event.position) {
                    cx.notify();
                }
            }),
        )
        .child(a11y_bounds_probe(JOURNALS_WEEK_STRIP, a11y_bounds.clone()))
        .child(weekdays)
        .child(days)
        .child(touch_marker);

    let selected_doc = state.first_journal_on(&selected_date);
    let has_entry = selected_doc.is_some();
    let (card_eyebrow, card_title) =
        journal_card_copy(&selected_date, &state.today_date, selected_doc, locale);
    if let Some(doc) = selected_doc {
        state.active_workspace().want_preview(&doc.id);
    }
    let card_preview = selected_doc
        .map(|d| d.body_preview.clone())
        .unwrap_or_else(|| Key::MobileShellNoJournalForDate.t(locale).to_string());
    let cta_label = if has_entry {
        Key::MobileShellOpenJournal.t(locale)
    } else {
        Key::MobileShellCreateJournal.t(locale)
    };
    let cta_id = if has_entry {
        "mobile.journals.open_btn"
    } else {
        "mobile.journals.create_btn"
    };
    let create_disabled = !has_entry && state.active_workspace_read_only();
    let card_date = selected_date.clone();
    let btn_conflict_date = selected_date.clone();
    let btn_date = selected_date;

    let today_card = div()
        .id("mobile.journals.today_card")
        .snapshot(
            ui::snap_id!("mobile.journals.today_card"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .w_full()
        .p(px(if compact { 10.0 } else { 14.0 }))
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(if compact { 3.0 } else { 6.0 }))
        .when(has_entry, |card| {
            card.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.pick_journal_day(&card_date, t);
                cx.notify();
            }))
        })
        .child(
            div()
                .w_full()
                .text_size(px(12.0))
                .text_color(palette.accent)
                .align_start_for(dir)
                .child(card_eyebrow),
        )
        .child(
            div()
                .w_full()
                .text_size(px(15.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(card_title),
        )
        .child(
            div()
                .w_full()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .align_start_for(dir)
                .child(card_preview),
        );

    let create_btn = div()
        .id(cta_id)
        .snapshot(
            ui::snap_id!("{cta_id}"),
            Some(ui::snap_id!("mobile.shell.root")),
        )
        .relative()
        .w_full()
        .h(px(46.0))
        .px(px(14.0))
        .rounded(px(12.0))
        .bg(if create_disabled {
            palette.bg_pill
        } else {
            palette.button_primary
        })
        .text_color(if create_disabled {
            palette.text_secondary
        } else {
            ui::white()
        })
        .text_size(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .when(!create_disabled, |button| {
            button.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                if has_entry {
                    this.pick_journal_day(&btn_date, t);
                } else {
                    this.open_or_create_journal_action(&btn_date, t);
                }
                cx.notify();
            }))
        })
        .child(a11y_bounds_probe(cta_id, a11y_bounds.clone()))
        .child(cta_label);

    // Same-day duplicates: a danger row that opens the conflict list of the selected date.
    let conflicts_row = state.has_journal_conflicts_on(&btn_conflict_date).then(|| {
        row_dir(dir)
            .id("mobile.journals.conflicts_btn")
            .snapshot(
                ui::snap_id!("mobile.journals.conflicts_btn"),
                Some(ui::snap_id!("mobile.shell.root")),
            )
            .relative()
            .w_full()
            .h(px(46.0))
            .flex_shrink(0.0)
            .ps(px(14.0), dir)
            .pe(px(14.0), dir)
            .gap(px(10.0))
            .rounded(px(12.0))
            .bg(palette.danger_soft)
            .on_click(cx.listener(|this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.open_sheet_from(
                    MobileSheet::JournalConflicts,
                    Some("mobile.journals.conflicts_btn"),
                    t,
                );
                cx.notify();
            }))
            .child(a11y_bounds_probe(
                "mobile.journals.conflicts_btn",
                a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(icons::TODAY.svg.as_bytes())
                    .w(px(20.0))
                    .h(px(20.0))
                    .flex_shrink(0.0)
                    .text_color(palette.danger),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(14.0))
                    .text_color(palette.danger)
                    .align_start_for(dir)
                    .child(Key::MobileShellJournalConflicts.t(locale)),
            )
    });

    let mut content = div()
        .flex_1()
        .min_h(px(0.0))
        .p(px(if compact { 10.0 } else { 16.0 }))
        .flex()
        .flex_col()
        .gap(px(if compact { 10.0 } else { 14.0 }))
        .overflow_hidden();
    if compact {
        content = content.child(
            row_dir(dir)
                .w_full()
                .gap(px(10.0))
                .items_center()
                .child(div().flex_1().min_w(px(0.0)).child(today_card))
                .child(div().w(px(184.0)).flex_shrink(0.0).child(create_btn)),
        );
    } else {
        content = content.child(today_card).child(create_btn);
    }
    if let Some(row) = conflicts_row {
        content = content.child(row);
    }

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(palette.bg_primary)
        .overflow_hidden()
        .child(header)
        .child(day_strip)
        .child(content)
}

impl MobileShellView {
    fn apply_journal_swipe_delta(&mut self, delta_x: f32) -> bool {
        if delta_x.abs() <= WEEK_SWIPE_PX {
            return false;
        }
        let rtl = self.state.locale().is_rtl();
        let toward_start = (delta_x > 0.0) != rtl;
        let date = shift_iso_date(
            &self.state.selected_journal_date,
            if toward_start { -7 } else { 7 },
        );
        self.state.select_journal_date(&date);
        true
    }

    fn finish_journal_pointer_swipe(&mut self, end: Point<Pixels>) -> bool {
        let Some(start) = self.journal_swipe.pointer_start.take() else {
            return false;
        };
        if self.state.route != crate::state::MobileRoute::Journals
            || self.state.active_sheet != MobileSheet::None
        {
            return false;
        }
        let dx = f32::from(end.x - start.x);
        let dy = f32::from(end.y - start.y);
        dx.abs() >= dy.abs() && self.apply_journal_swipe_delta(dx)
    }

    /// A horizontal swipe on the week strip of `Journals` longer than [`WEEK_SWIPE_PX`] selects
    /// the day a week earlier (toward the reading end) or later (toward the reading start).
    pub(super) fn update_journal_swipe(&mut self, window: &mut ui::Window) {
        use ui::{ScrollAxis, TouchGesture};
        if self.state.route != crate::state::MobileRoute::Journals
            || self.state.active_sheet != MobileSheet::None
        {
            self.journal_swipe = JournalSwipe::default();
            return;
        }
        let Some(strip) = self.published_a11y_tree.nodes.get(JOURNALS_WEEK_STRIP) else {
            return;
        };
        let bounds = strip.bounds;
        let mut strokes = std::mem::take(&mut self.journal_swipe.strokes);
        strokes.drain_where(window, |_, gesture| match gesture {
            TouchGesture::PanStart {
                origin,
                axis: Some(ScrollAxis::Horizontal),
            } => {
                let (x, y) = (f32::from(origin.x), f32::from(origin.y));
                let inside = x >= bounds.x
                    && x <= bounds.x + bounds.width
                    && y >= bounds.y
                    && y <= bounds.y + bounds.height;
                if inside {
                    self.journal_swipe.touch_start_x = Some(origin.x);
                    true
                } else {
                    self.journal_swipe.touch_start_x = None;
                    false
                }
            }
            TouchGesture::PanStart { .. } | TouchGesture::PinchStart { .. } => {
                self.journal_swipe.touch_start_x = None;
                false
            }
            TouchGesture::PanEnd {
                position,
                cancelled,
                ..
            } => {
                let Some(start) = self.journal_swipe.touch_start_x.take() else {
                    return true;
                };
                if !cancelled {
                    self.apply_journal_swipe_delta(f32::from(position.x - start));
                }
                true
            }
            _ => true,
        });
        self.journal_swipe.strokes = strokes;
    }
}

/// Shift an ISO `YYYY-MM-DD` date by `delta_days` days using pure civil calendar math.
pub(crate) fn shift_iso_date(iso_date: &str, delta_days: i64) -> String {
    let Some((y, m, d)) = parse_iso_date(iso_date) else {
        return iso_date.to_string();
    };
    let z = days_from_civil(y, m, d) + delta_days;
    let (ny, nm, nd) = civil_from_days(z);
    format!("{ny:04}-{nm:02}-{nd:02}")
}

pub(crate) const JOURNAL_MONTH_VIEWPORT: &str = "mobile.page.journal_strip.month";

pub(crate) fn journal_month_viewport_height(viewport_h: f32) -> f32 {
    let chrome = 52.0 + 44.0 + 20.0 + 14.0 + crate::state::TAB_BAR_HEIGHT;
    (((viewport_h - chrome) / 48.0).floor().max(1.0)) * 48.0
}

/// A day of a calendar week: its day of the month and its ISO date.
pub(crate) type JournalDay = (String, String);

/// The calendar week of an ISO date, from [`locale_format::WEEK_START_DAY`] on.
pub(crate) fn week_days_for_date(iso_date: &str) -> Vec<JournalDay> {
    let Some((y, m, d)) = parse_iso_date(iso_date) else {
        return (1..=7)
            .map(|day| (day.to_string(), format!("2026-01-{day:02}")))
            .collect();
    };
    let z = days_from_civil(y, m, d);
    // 1970-01-01 was a Thursday (4 counted from Sunday).
    let first = z - (z + 4 - locale_format::WEEK_START_DAY).rem_euclid(7);
    (first..first + 7)
        .map(|day_z| {
            let (dy, dm, dd) = civil_from_days(day_z);
            (dd.to_string(), format!("{dy:04}-{dm:02}-{dd:02}"))
        })
        .collect()
}

pub(crate) fn shift_iso_month(date: &str, step: i64) -> String {
    let Some((year, month, _)) = parse_iso_date(date) else {
        return date.to_string();
    };
    let month = i64::from(year) * 12 + i64::from(month) - 1 + step;
    format!(
        "{:04}-{:02}-01",
        month.div_euclid(12),
        month.rem_euclid(12) + 1
    )
}

pub(crate) fn month_weeks(date: &str) -> Vec<Vec<JournalDay>> {
    let first = shift_iso_month(date, 0);
    let month = first.get(..7);
    let mut week = week_days_for_date(&first);
    let mut weeks = Vec::new();
    while week.iter().any(|(_, day)| day.get(..7) == month) {
        let Some((_, end)) = week.last() else {
            break;
        };
        let next = week_days_for_date(&shift_iso_date(end, 1));
        if next == week {
            break;
        }
        weeks.push(week);
        week = next;
    }
    weeks
}

pub(crate) fn journal_day_start_ms(date: &str) -> i64 {
    parse_iso_date(date).map_or(0, |(year, month, day)| {
        days_from_civil(year, month, day).saturating_mul(86_400_000)
    })
}

/// Format Unix milliseconds using the host UTC offset in minutes.
pub(crate) fn format_local_ms(ms: i64, utc_offset_minutes: i32) -> String {
    let offset_ms = i64::from(utc_offset_minutes).saturating_mul(60_000);
    format_utc_ms(ms.saturating_add(offset_ms))
}

/// Format Unix milliseconds as a UTC `YYYY-MM-DD HH:MM` date and time.
fn format_utc_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let day_secs = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        day_secs / 3600,
        day_secs % 3600 / 60
    )
}

fn parse_iso_date(s: &str) -> Option<(i32, u32, u32)> {
    let mut parts = s.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y, m, d))
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y as i32, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weeks_start_on_sunday_across_month_and_year_boundaries() {
        for (date, first, last) in [
            ("2026-11-25", "2026-11-22", "2026-11-28"),
            ("2026-11-22", "2026-11-22", "2026-11-28"),
            ("2026-11-28", "2026-11-22", "2026-11-28"),
            ("2024-02-29", "2024-02-25", "2024-03-02"),
            ("2026-12-31", "2026-12-27", "2027-01-02"),
            ("2027-01-01", "2026-12-27", "2027-01-02"),
        ] {
            let week = week_days_for_date(date);
            assert_eq!(week.len(), 7, "{date}");
            assert_eq!(week[0].1, first, "{date}");
            assert_eq!(week[6].1, last, "{date}");
            assert!(week.iter().any(|(_, day)| day == date), "{date}");
        }
        let leap = week_days_for_date("2024-02-29");
        assert_eq!(leap[4], ("29".to_string(), "2024-02-29".to_string()));
        assert_eq!(leap[5], ("1".to_string(), "2024-03-01".to_string()));
        // The month grid starts with the week of the first day and ends with the week of the
        // last day, each from Sunday to Saturday.
        let november = month_weeks("2026-11-25");
        assert_eq!(november.len(), 5);
        assert_eq!(november[0][0].1, "2026-11-01");
        assert_eq!(november[4][6].1, "2026-12-05");
        assert_eq!(shift_iso_date("2024-02-29", 7), "2024-03-07");
        assert_eq!(shift_iso_date("2024-03-01", -7), "2024-02-23");
    }

    #[test]
    fn journal_week_day_labels_follow_the_week_start_in_each_locale() {
        use affine_i18n::Key;
        for (locale, labels, short_first) in [
            (Locale::En, ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"], "S"),
            (
                Locale::ZhHans,
                ["周日", "周一", "周二", "周三", "周四", "周五", "周六"],
                "日",
            ),
            (Locale::Ja, ["日", "月", "火", "水", "木", "金", "土"], "日"),
            (Locale::De, ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"], "S"),
            (Locale::Fr, ["Di", "Lu", "Ma", "Me", "Je", "Ve", "Sa"], "D"),
            (Locale::Ar, ["أ", "إث", "ث", "أر", "خ", "ج", "س"], "ح"),
        ] {
            let got: Vec<_> = locale_format::journal_week_days(locale).collect();
            assert_eq!(got, labels, "{locale:?}");
            assert_eq!(
                locale_format::WEEKDAY_SHORT[0].t(locale),
                short_first,
                "{locale:?}"
            );
        }
        for (locale, labels) in [
            (Locale::Ko, ["일", "월", "화", "수", "목", "금", "토"]),
            (Locale::Hu, ["V", "H", "K", "Sze", "Cs", "P", "Szo"]),
            (Locale::Pl, ["Nd", "Pn", "Wt", "Śr", "Cz", "Pt", "So"]),
        ] {
            let got: Vec<_> = locale_format::journal_week_days(locale).collect();
            assert_eq!(got, labels, "{locale:?}");
        }
        for locale in Locale::ALL {
            let got: Vec<_> = locale_format::journal_week_days(locale).collect();
            assert_eq!(got.len(), 7, "{locale:?}: {got:?}");
            assert!(
                got.iter()
                    .all(|label| !label.is_empty() && *label == label.trim()),
                "{locale:?}: {got:?}"
            );
        }
        assert_eq!(
            locale_format::WEEKDAY_SHORT[0],
            Key::MobileShellWeekdayShortSun
        );
        assert_eq!(
            locale_format::WEEKDAY_SHORT[6],
            Key::MobileShellWeekdayShortSat
        );
    }

    #[test]
    fn utc_milliseconds_format_as_date_and_minute() {
        for (ms, text) in [
            (0, "1970-01-01 00:00"),
            (1_764_072_000_000, "2025-11-25 12:00"),
            (1_709_208_059_999, "2024-02-29 12:00"),
            (-1, "1969-12-31 23:59"),
        ] {
            assert_eq!(format_utc_ms(ms), text, "{ms}");
        }
    }

    #[test]
    fn selected_day_dot_contrasts_with_selected_pill_in_light_and_dark_themes() {
        use crate::views::palette_for;
        use ui_tokens::ThemeMode;
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = palette_for(mode);
            let selected = journal_day_dot_color(true, palette);
            let unselected = journal_day_dot_color(false, palette);
            assert_eq!(selected, ui::white(), "{mode:?}");
            assert_eq!(unselected, palette.button_primary, "{mode:?}");
            assert_ne!(selected, palette.button_primary, "{mode:?}");
        }
    }

    #[test]
    fn journal_card_copy_localizes_default_titles_and_preserves_custom_titles() {
        use crate::state::{DocMode, MobileDocRecord};
        let default_en = MobileDocRecord {
            id: "j1".into(),
            title: "Journal 2026-12-05".into(),
            body_preview: String::new(),
            tags: Vec::new(),
            updated_date_ms: None,
            updated_at_ms: 0,
            is_favorite: false,
            trashed: false,
            journal_date: Some("2026-12-05".into()),
            primary_mode: DocMode::Page,
            clock: 0,
            outgoing_edges: Vec::new(),
            blocks: Vec::new(),
        };
        let custom = MobileDocRecord {
            title: "Architecture Sync".into(),
            ..default_en.clone()
        };
        assert_eq!(
            journal_card_copy("2026-12-05", "2026-11-25", Some(&default_en), Locale::En,),
            ("Dec 5, 2026".into(), "Journal Dec 5, 2026".into())
        );
        assert_eq!(
            journal_card_copy("2026-12-05", "2026-11-25", None, Locale::ZhHans,),
            ("2026年12月5日".into(), "日记 2026年12月5日".into())
        );
        assert_eq!(
            journal_card_copy("2026-12-05", "2026-11-25", Some(&default_en), Locale::Ar,),
            ("٥ ديسمبر ٢٠٢٦".into(), "يومية ٥ ديسمبر ٢٠٢٦".into())
        );
        let blank = MobileDocRecord {
            title: "   ".into(),
            ..default_en.clone()
        };
        assert_eq!(
            journal_card_copy("2026-12-05", "2026-11-25", Some(&blank), Locale::En,),
            ("Dec 5, 2026".into(), "Journal Dec 5, 2026".into())
        );
        assert_eq!(
            journal_card_copy("2026-12-05", "2026-11-25", Some(&custom), Locale::En,),
            ("Dec 5, 2026".into(), "Architecture Sync".into())
        );
    }

    #[test]
    fn journal_swipe_consumes_only_owned_week_strip_horizontal_strokes() {
        use crate::{seed_showcase_state, state::MobileRoute};
        use ui::{
            Application, HeadlessPlatform, PlatformInput, TouchEvent, TouchId, TouchPhase,
            WindowOptions, point, prelude::*,
        };
        use ui_tokens::ThemeMode;

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.route = MobileRoute::Journals;
        state.selected_journal_date = "2026-11-25".into();
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            crate::register_mobile_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| MobileShellView::new(state, cx))
            })
            .unwrap()
        });
        let win = platform.windows()[0].clone();
        win.request_frame();
        platform.run_until_parked();

        let (strip_x, strip_y, body_y) = app.update(|cx| {
            shell
                .read_with(cx, |view, _| {
                    let b = view.published_a11y_tree.nodes[JOURNALS_WEEK_STRIP].bounds;
                    (
                        b.x + b.width * 0.5,
                        b.y + b.height * 0.5,
                        b.y + b.height + 120.0,
                    )
                })
                .unwrap()
        });

        let send = |id: u64, phase: TouchPhase, x: f32, y: f32| {
            win.dispatch_input(PlatformInput::Touch(TouchEvent {
                id: TouchId(id),
                phase,
                position: point(px(x), px(y)),
                predicted_position: None,
                force: None,
                timestamp_ms: None,
            }));
            platform.run_until_parked();
        };

        // 1. Body vertical swipe outside week strip stays in queue and does not shift date.
        send(1, TouchPhase::Started, strip_x, body_y);
        send(1, TouchPhase::Moved, strip_x, body_y - 80.0);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.update_journal_swipe(window);
                    assert_eq!(view.state.selected_journal_date, "2026-11-25");
                    assert!(view.journal_swipe.strokes.is_empty());
                    assert!(
                        !window.take_touch_gestures().is_empty(),
                        "body swipe outside week strip was swallowed"
                    );
                })
                .unwrap();
        });
        send(1, TouchPhase::Ended, strip_x, body_y - 80.0);
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    window.take_touch_gestures();
                })
                .unwrap();
        });

        // 2. Horizontal swipe inside week strip shifts +7 days (left swipe) and consumes stroke.
        send(2, TouchPhase::Started, strip_x + 60.0, strip_y);
        send(2, TouchPhase::Moved, strip_x - 60.0, strip_y);
        send(2, TouchPhase::Ended, strip_x - 60.0, strip_y);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.update_journal_swipe(window);
                    assert_eq!(view.state.selected_journal_date, "2026-12-02");
                    assert!(view.journal_swipe.strokes.is_empty());
                    assert!(
                        window.take_touch_gestures().is_empty(),
                        "owned horizontal week-strip stroke should be consumed"
                    );
                })
                .unwrap();
        });

        // 3. Immediately following body swipe (new stroke) is not swallowed or cross-wired.
        send(3, TouchPhase::Started, strip_x, body_y);
        send(3, TouchPhase::Moved, strip_x, body_y - 80.0);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.update_journal_swipe(window);
                    assert_eq!(view.state.selected_journal_date, "2026-12-02");
                    assert!(
                        !window.take_touch_gestures().is_empty(),
                        "second body stroke after week-strip swipe was swallowed"
                    );
                })
                .unwrap();
        });
        send(3, TouchPhase::Ended, strip_x, body_y - 80.0);
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    window.take_touch_gestures();
                })
                .unwrap();
        });

        // 4. Vertical pan inside week strip releases ownership without shifting date.
        send(4, TouchPhase::Started, strip_x, strip_y);
        send(4, TouchPhase::Moved, strip_x, strip_y + 60.0);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.update_journal_swipe(window);
                    assert!(view.journal_swipe.strokes.is_empty());
                    assert_eq!(view.state.selected_journal_date, "2026-12-02");
                })
                .unwrap();
        });
        send(4, TouchPhase::Ended, strip_x, strip_y + 60.0);
        app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    window.take_touch_gestures();
                })
                .unwrap();
        });

        // 5. Cancelled horizontal swipe inside week strip resets state without shifting date.
        send(5, TouchPhase::Started, strip_x + 60.0, strip_y);
        send(5, TouchPhase::Moved, strip_x - 60.0, strip_y);
        send(5, TouchPhase::Cancelled, strip_x - 60.0, strip_y);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.update_journal_swipe(window);
                    assert!(view.journal_swipe.strokes.is_empty());
                    assert!(view.journal_swipe.touch_start_x.is_none());
                    assert_eq!(view.state.selected_journal_date, "2026-12-02");
                })
                .unwrap();
        });

        // 6. Cross-frame horizontal drag on the week strip shifts +7 days and clears queue.
        send(6, TouchPhase::Started, strip_x + 60.0, strip_y);
        send(6, TouchPhase::Moved, strip_x, strip_y);
        win.request_frame();
        platform.run_until_parked();
        send(6, TouchPhase::Moved, strip_x - 60.0, strip_y);
        send(6, TouchPhase::Ended, strip_x - 60.0, strip_y);
        win.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    assert_eq!(view.state.selected_journal_date, "2026-12-09");
                    assert!(view.journal_swipe.strokes.is_empty());
                    assert!(window.take_touch_gestures().is_empty());
                })
                .unwrap();
        });

        // 7. Same-frame S1 (week strip swipe) followed immediately by S2 (body vertical swipe)
        // before the next frame: S1 still shifts +7 days, and S2 stays unconsumed for lower views.
        send(7, TouchPhase::Started, strip_x + 60.0, strip_y);
        send(7, TouchPhase::Moved, strip_x - 60.0, strip_y);
        send(7, TouchPhase::Ended, strip_x - 60.0, strip_y);
        send(8, TouchPhase::Started, strip_x, body_y);
        send(8, TouchPhase::Moved, strip_x, body_y - 80.0);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.update_journal_swipe(window);
                    assert_eq!(
                        view.state.selected_journal_date, "2026-12-16",
                        "S1 week-strip swipe was dropped by S2 landing before render"
                    );
                    assert!(
                        !window.take_touch_gestures().is_empty(),
                        "S2 body swipe was swallowed alongside S1"
                    );
                })
                .unwrap();
        });
        send(8, TouchPhase::Ended, strip_x, body_y - 80.0);
        win.request_frame();
        platform.run_until_parked();

        // 8. Non-horizontal release on an earlier owned stroke keeps the active stroke owned.
        send(9, TouchPhase::Started, strip_x, strip_y);
        send(9, TouchPhase::Moved, strip_x, strip_y + 60.0);
        send(9, TouchPhase::Ended, strip_x, strip_y + 60.0);
        send(10, TouchPhase::Started, strip_x + 60.0, strip_y);
        send(10, TouchPhase::Moved, strip_x, strip_y);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    let active = window.touch_stroke();
                    assert_eq!(view.journal_swipe.strokes.as_slice().len(), 2);
                    assert_eq!(view.journal_swipe.strokes.as_slice()[1], active);
                    view.update_journal_swipe(window);
                    assert_eq!(
                        view.journal_swipe.strokes.as_slice(),
                        &[active],
                        "vertical release of earlier stroke must not drop active stroke"
                    );
                })
                .unwrap();
        });
        send(10, TouchPhase::Moved, strip_x - 60.0, strip_y);
        send(10, TouchPhase::Ended, strip_x - 60.0, strip_y);
        app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    view.update_journal_swipe(window);
                    assert_eq!(view.state.selected_journal_date, "2026-12-23");
                    assert!(view.journal_swipe.strokes.is_empty());
                })
                .unwrap();
        });

        // 9. Mounting the notification detail dialog resets pending journal swipe state.
        send(11, TouchPhase::Started, strip_x + 60.0, strip_y);
        send(11, TouchPhase::Moved, strip_x, strip_y);
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    let ws = view.state.active_workspace_id().to_string();
                    let now = view.now_ms(cx);
                    view.journal_swipe.touch_start_x = Some(px(strip_x + 60.0));
                    assert!(!view.journal_swipe.strokes.is_empty());
                    assert!(view.set_doc_primary_mode_action(
                        &ws,
                        "doc-arch",
                        crate::state::DocMode::Edgeless,
                        now
                    ));
                    let policy = view.state.motion_policy;
                    let id = view.state.notifications.detail_id().or_else(|| {
                        view.state
                            .notifications
                            .pills(now, policy)
                            .first()
                            .map(|n| n.id)
                    });
                    let id = id.expect("notification pill should exist");
                    assert!(view.state.notifications.open_detail(id, now, policy));
                })
                .unwrap();
        });
        win.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            shell
                .update(cx, |view, _, _| {
                    assert!(
                        view.journal_swipe.strokes.is_empty(),
                        "notice detail dialog must clear owned journal swipe strokes"
                    );
                    assert!(
                        view.journal_swipe.touch_start_x.is_none(),
                        "notice detail dialog must clear pending journal swipe start"
                    );
                })
                .unwrap();
        });
    }
}
