mod conflict;
mod panel;
mod template_setting;
mod tz;

use affine_i18n::Key;
pub(crate) use panel::duplicate_tag;
pub(crate) use tz::LocalZone;

use affine_client::nav::{LocationChoice, LocationRef};
use blocksuite_editor::{block_flow::civil_from_days, database::parse_date_input_ms};
use ui::{
    App, ClickEvent, Context, Div, ElementId, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, SnapshotId, Stateful, StatefulInteractiveElement,
    Styled, Window, div, px, svg,
};
use ui_tokens::{FONT_SANS, icons};

use super::{
    PaneLocation, button, button_with_fill, docs_explorer::TrashPrompt, max_width, vertical_scroll,
};
use crate::{
    DesktopAppState, DesktopFlexExt, DesktopPalette, JOURNAL_ICON_SVG,
    locale_format::{
        CALENDAR_DATE_MONTHS, CALENDAR_LONG_WEEKDAYS, CALENDAR_MONTHS, CALENDAR_NARROW_WEEKDAYS,
        CALENDAR_WEEKDAYS,
    },
    split_view::{DesktopRoute, PaneState},
    workbench::DesktopShellView,
};

const DAY_MS: i64 = 86_400_000;
/// The labels of the dates of a month, so that no frame formats them.
const DATE_LABELS: [&str; 31] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16", "17",
    "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31",
];
pub(crate) fn render_journals(
    pane_idx: usize,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    ui::ViewElement::new(JournalPlaceholder {
        pane_idx,
        palette,
        shell: cx.entity(),
    })
}

fn iso_date(day: i64) -> String {
    let (year, month, date) = civil_from_days(day);
    format!("{year:04}-{month:02}-{date:02}")
}

fn parse_day(date: &str) -> Option<i64> {
    let day = parse_date_input_ms(date, &|_| 0)?.div_euclid(DAY_MS);
    (iso_date(day) == date).then_some(day)
}

fn date_label(day: i64) -> &'static str {
    let date = civil_from_days(day).2 as usize;
    DATE_LABELS
        .get(date.wrapping_sub(1))
        .copied()
        .unwrap_or_default()
}

fn weekday(day: i64) -> usize {
    (day + 4).rem_euclid(7) as usize
}

fn week_start(day: i64) -> i64 {
    day - weekday(day) as i64
}

fn month_start(day: i64) -> i64 {
    day - i64::from(civil_from_days(day).2) + 1
}

fn next_month(day: i64) -> i64 {
    month_start(month_start(day) + 32)
}

struct JournalPlaceholder {
    pane_idx: usize,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

impl RenderOnce for JournalPlaceholder {
    fn render(self, _: &mut Window, app: &mut App) -> impl IntoElement {
        let shell = self.shell.read(app);
        let Some(location) = PaneLocation::read(shell, self.pane_idx) else {
            return div().into_any_element();
        };
        let date = shell
            .state
            .journal_date(&shell.state.split.panes[self.pane_idx]);
        let Some(day) = parse_day(date) else {
            return div().into_any_element();
        };
        let palette = self.palette;
        let writable = !shell.is_workspace_readonly();
        let locale = shell.state.locale();
        let create = button_with_fill(
            "desktop.journals.create",
            Key::ShellJournalCreateJournal.t(locale),
            palette,
            writable,
            Some(palette.accent),
        )
        .snapshot(
            ui::snap_id!("desktop.journals.create"),
            Some("desktop.journals.view"),
        );
        let create = if writable {
            let date = date.to_owned();
            let shell = self.shell.clone();
            let location = location.clone();
            create.on_click(move |_, _, app| {
                shell.update(app, |shell, cx| {
                    if shell.is_workspace_readonly() {
                        return;
                    }
                    if let Some(pane) = location.pane_index(shell) {
                        shell.sync_editors(cx);
                        shell.state.split.focus_pane(pane);
                        let id = shell.state.create_journal(&date);
                        if !id.is_empty() {
                            shell.state.store.ensure_doc_journal_property(&id, &date);
                            shell.flush_persistence();
                        }
                        cx.notify();
                    }
                });
            })
        } else {
            create
        };
        let (year, month, number) = civil_from_days(day);
        let scroll_key = location.key("desktop.journals.scroll");
        let mut placeholder = div()
            .h(px(200.0))
            .border_1()
            .border_color(palette.border)
            .rounded(px(8.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .child(
                div()
                    .size(px(36.0))
                    .rounded(px(18.0))
                    .bg(palette.bg_pill)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .data(JOURNAL_ICON_SVG)
                            .size(px(20.0))
                            .text_color(palette.text_secondary),
                    ),
            )
            .child(
                div()
                    .text_size(px(14.0))
                    .text_color(palette.text_muted)
                    .child(Key::ShellJournalNoJournal.t(locale)),
            )
            .child(
                div()
                    .text_size(px(14.0))
                    .text_color(palette.text_secondary)
                    .child(Key::ShellJournalJournalDescription.t(locale)),
            )
            .child(create);
        placeholder.style().border_style = Some(ui::BorderStyle::Dashed);
        let date_text = affine_i18n::shell_calendar_date(
            locale,
            &CALENDAR_DATE_MONTHS[month as usize - 1].t(locale),
            &number,
            &year,
        );
        let is_today = date == shell.state.today_date;
        let mut title = div()
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .py(px(38.0))
            .child(
                div()
                    .text_size(px(40.0))
                    .line_height(px(50.0))
                    .font_weight(FontWeight::BOLD)
                    .child(date_text),
            )
            .child(
                div()
                    .pb(px(6.0))
                    .text_size(px(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if is_today {
                        palette.accent
                    } else {
                        palette.text_secondary
                    })
                    .child(if is_today {
                        Key::ShellJournalToday.t(locale)
                    } else {
                        CALENDAR_LONG_WEEKDAYS[weekday(day)].t(locale)
                    }),
            );
        title.style().align_items = Some(ui::AlignItems::FlexEnd);
        let body = max_width(div().w_full(), px(944.0))
            .px(px(50.0))
            .flex()
            .flex_col()
            .child(title)
            .child(placeholder);
        div()
            .id("desktop.journals.view")
            .snapshot(
                ui::snap_id!("desktop.journals.view"),
                Some("desktop.workbench"),
            )
            .flex()
            .flex_col()
            .size_full()
            .font_family(FONT_SANS)
            .text_color(palette.text_primary)
            .child(vertical_scroll(
                scroll_key,
                div().flex().justify_center().w_full().child(body),
            ))
            .into_any_element()
    }
}

fn journal_action<F: Fn(&mut DesktopAppState) + 'static>(
    shell: &Entity<DesktopShellView>,
    location: &PaneLocation,
    action: F,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<F> {
    let shell = shell.clone();
    let location = location.clone();
    move |_, _, app| {
        shell.update(app, |shell, cx| {
            if let Some(pane) = location.pane_index(shell) {
                shell.sync_editors(cx);
                shell.state.split.focus_pane(pane);
                action(&mut shell.state);
                cx.notify();
            }
        });
    }
}

impl DesktopAppState {
    pub(crate) fn journal_date<'a>(&'a self, pane: &'a PaneState) -> &'a str {
        if let Some(id) = pane.active_route().doc_id()
            && let Some(date) = self
                .store
                .get_doc(id)
                .and_then(|e| e.meta.journal_date.as_deref())
        {
            return date;
        }
        if pane.active_route() == &DesktopRoute::Journals
            && let Some(LocationChoice::Location(LocationRef::JournalDate(date))) =
                pane.history.current().and_then(|entry| entry.pick.as_ref())
        {
            return date;
        }
        &self.today_date
    }
}

impl DesktopShellView {
    pub(crate) fn journal_week_picker(
        pane_idx: usize,
        width: f32,
        show_doc_today: bool,
        _split_visible: bool,
        palette: DesktopPalette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .min_w_0()
            .flex()
            .items_center()
            // Keep equal gaps after the header divider and the layout snap.
            .pt(px(2.0))
            .overflow_hidden()
            .child(ui::ViewElement::new(CalendarView {
                kind: CalendarKind::Week {
                    pane_idx,
                    width,
                    show_doc_today,
                },
                palette,
                shell: cx.entity(),
            }))
    }
}

/// The month calendar and the panel of the Journal tab in one scroll container with the ID
/// `scroll_key`.
pub(super) fn journal_month_picker(
    scroll_key: ElementId,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
) -> impl IntoElement + use<> {
    ui::ViewElement::new(CalendarView {
        kind: CalendarKind::Month { scroll_key },
        palette,
        shell,
    })
}

enum CalendarKind {
    Week {
        pane_idx: usize,
        width: f32,
        show_doc_today: bool,
    },
    Month {
        scroll_key: ElementId,
    },
}

struct CalendarView {
    kind: CalendarKind,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

impl RenderOnce for CalendarView {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell = self.shell.read(app);
        let (index, width, prefix) = match self.kind {
            CalendarKind::Week {
                pane_idx, width, ..
            } => {
                let prefix = if pane_idx == 0 {
                    String::from("desktop.topbar")
                } else {
                    format!("desktop.pane.{pane_idx}.topbar")
                };
                (pane_idx, width, prefix)
            }
            CalendarKind::Month { .. } => (
                shell.state.split.active_pane,
                0.0,
                "desktop.inspector.journal".into(),
            ),
        };
        let Some(location) = PaneLocation::read(shell, index) else {
            return div().into_any_element();
        };
        let pane = &shell.state.split.panes[index];
        let Some(today) = parse_day(&shell.state.today_date) else {
            return div().into_any_element();
        };
        let placeholder = pane.active_route() == &DesktopRoute::Journals;
        let selected = parse_day(shell.state.journal_date(pane)).unwrap_or(today);
        let key: SharedString = format!("{}.{selected}", location.key(&prefix)).into();
        let cursor = window.use_keyed_state(key, app, |_, _| selected);
        let day = *cursor.read(app);
        let shell = self.shell.read(app);
        let palette = self.palette;
        let (_, month_number, _) = civil_from_days(day);
        let locale = shell.state.locale();
        let select = |target| {
            journal_action(&self.shell, &location, move |state| {
                state.select_journal_date(&iso_date(target))
            })
        };
        let browse = |target| {
            let cursor = cursor.clone();
            move |_: &ClickEvent, _: &mut Window, app: &mut App| {
                cursor.update(app, |cursor, cx| {
                    *cursor = target;
                    cx.notify();
                });
            }
        };
        let control = |id: ElementId, snapshot: SnapshotId, label, enabled| {
            button(id, label, palette, enabled).snapshot(snapshot, None)
        };
        let arrow = |id, snapshot, icon: icons::IconDef| {
            control(id, snapshot, "", true).child(
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(16.0))
                    .text_color(palette.text_secondary),
            )
        };
        if let CalendarKind::Week { show_doc_today, .. } = self.kind {
            let show_today = if placeholder {
                selected != today && width >= 120.0
            } else {
                show_doc_today
            };
            let size_factor = ((width - 180.0) / 180.0).clamp(0.0, 1.0);
            let cell_width = (20.0 + 14.0 * size_factor).floor();
            let today_width = (46.0 + 8.0 * size_factor).floor();
            let gap = 2.0;
            let today_reserve = if show_today { today_width + gap } else { 0.0 };
            // Web shows the arrows as 24 px icon buttons. Only a picker too narrow for them,
            // Today, and one day scales them down.
            let arrow_width = if width >= 48.0 + gap + today_reserve + cell_width + gap {
                24.0
            } else {
                (14.0 + 10.0 * size_factor).floor()
            };
            let reserve = 2.0 * arrow_width + gap + today_reserve;
            let count = (((width - reserve) / (cell_width + gap)) as i64).clamp(1, 7);
            let start = week_start(day);
            let first = (day - count / 2).clamp(start, start + 7 - count);
            let browse_step = |direction: i64| {
                if count == 7 {
                    day + 7 * direction
                } else if direction < 0 && first == start {
                    start - count + count / 2
                } else if direction > 0 && first + count == start + 7 {
                    start + 7 + count / 2
                } else {
                    (day + count * direction).clamp(start, start + 6)
                }
            };
            let week = div()
                .id(("calendar-week", index))
                .snapshot(ui::snap_id!("{prefix}.journal_week"), None)
                .flex()
                .items_center()
                .gap(px(gap))
                .child(
                    arrow(
                        "calendar-back".into(),
                        ui::snap_id!("{prefix}.journal_previous"),
                        icons::ARROW_LEFT_SMALL,
                    )
                    .px(px(0.0))
                    .w(px(arrow_width))
                    .block_mouse_except_scroll()
                    .on_click(browse(browse_step(-1))),
                )
                .children((first..first + count).map(|target| {
                    let labels = if cell_width >= 30.0 {
                        CALENDAR_WEEKDAYS
                    } else {
                        CALENDAR_NARROW_WEEKDAYS
                    };
                    let label = labels[weekday(target)].t(locale);
                    day_button(
                        ui::snap_id!("{prefix}.day.{}", iso_date(target)),
                        target,
                        selected,
                        today,
                        true,
                        palette,
                    )
                    .w(px(cell_width))
                    .h(px(36.0))
                    .child(div().text_size(px(10.0)).child(label))
                    .child(date_label(target))
                    .block_mouse_except_scroll()
                    .on_click(select(target))
                }))
                .child(
                    arrow(
                        "calendar-forward".into(),
                        ui::snap_id!("{prefix}.journal_next"),
                        icons::ARROW_RIGHT_SMALL,
                    )
                    .px(px(0.0))
                    .w(px(arrow_width))
                    .block_mouse_except_scroll()
                    .on_click(browse(browse_step(1))),
                );
            let mut row = div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(gap))
                .child(week);
            if show_today {
                let enabled = placeholder
                    || !shell.state.store.is_readonly_sqlite()
                    || shell
                        .state
                        .journal_doc_id(&shell.state.today_date)
                        .is_some();
                let today_button = control(
                    ("calendar-week-today", index).into(),
                    ui::snap_id!("{prefix}.today"),
                    Key::ShellJournalToday.t(locale),
                    enabled,
                )
                .px(px(0.0))
                .w(px(today_width));
                row = row.child(if enabled {
                    today_button
                        .block_mouse_except_scroll()
                        .on_click(journal_action(&self.shell, &location, move |state| {
                            if placeholder {
                                state.select_journal_date(&state.today_date.clone());
                            } else {
                                state.replace_with_today_journal();
                            }
                        }))
                } else {
                    today_button
                });
            }
            return row.into_any_element();
        }

        let CalendarKind::Month { scroll_key } = self.kind else {
            return div().into_any_element();
        };
        let activity = panel::Activity::cached(&location, &self.shell, window, app);
        let (year, _, _) = civil_from_days(day);
        let title = affine_i18n::shell_calendar_month(
            locale,
            &CALENDAR_MONTHS[month_number as usize - 1].t(locale),
            &year,
        );
        let theme = self.shell.read(app).state.theme;
        let reset_month = browse(today);
        let select_today = select(today);
        let previous = month_start(month_start(day) - 1);
        let next = next_month(day);
        let start = week_start(month_start(day));
        let end = week_start(next - 1) + 7;
        let calendar = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .text_color(palette.text_primary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        arrow(
                            "calendar-month-back".into(),
                            ui::snap_id!("desktop.inspector.journal.previous"),
                            icons::ARROW_LEFT_SMALL,
                        )
                        .on_click(browse(previous)),
                    )
                    .child(
                        control(
                            "calendar-month-today".into(),
                            ui::snap_id!("desktop.inspector.journal.today"),
                            Key::ShellJournalToday.t(locale),
                            true,
                        )
                        .on_click(move |event, window, app| {
                            reset_month(event, window, app);
                            select_today(event, window, app);
                        }),
                    )
                    .child(
                        arrow(
                            "calendar-month-forward".into(),
                            ui::snap_id!("desktop.inspector.journal.next"),
                            icons::ARROW_RIGHT_SMALL,
                        )
                        .on_click(browse(next)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.0))
                    .children(CALENDAR_WEEKDAYS.map(|label| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .justify_center()
                            .text_size(px(11.0))
                            .text_color(palette.text_secondary)
                            .child(label.t(locale))
                    })),
            )
            .children((start..end).step_by(7).map(|week| {
                div()
                    .flex()
                    .gap(px(4.0))
                    .children((week..week + 7).map(|target| {
                        let in_month = civil_from_days(target).1 == month_number;
                        let dots = (activity.has_journal(target), activity.has_activity(target));
                        day_button(
                            ui::snap_id!("desktop.inspector.journal.day.{}", iso_date(target)),
                            target,
                            selected,
                            today,
                            in_month,
                            palette,
                        )
                        .flex_1()
                        .min_w_0()
                        .h(px(36.0))
                        .child(date_label(target))
                        .gap(px(2.0))
                        .child(panel::date_dots(target, dots, target == selected, theme))
                        .on_click(select(target))
                    }))
            }));
        let scroll = panel::JournalScroll::keyed(scroll_key.clone(), window, app);
        let panel = panel::journal_panel(
            selected,
            &activity,
            &self.shell,
            &location,
            &scroll,
            palette,
            window,
            app,
        );
        let content = div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .w_full()
            .p(px(16.0))
            .child(calendar)
            .child(panel);
        panel::scroll_view(scroll_key, &scroll, content, app).into_any_element()
    }
}

fn day_button(
    snapshot: SnapshotId,
    day: i64,
    selected: i64,
    today: i64,
    in_month: bool,
    palette: DesktopPalette,
) -> Stateful<Div> {
    div()
        .id(("calendar-date", day as u64))
        .snapshot(snapshot, None)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .tab_stop(true)
        .cursor_pointer()
        .hover(move |style| {
            style.bg(if day == selected {
                palette.accent
            } else {
                palette.hover_color
            })
        })
        .focus_visible(move |style| style.border_1().border_color(palette.accent))
        .bg(if day == selected {
            palette.accent
        } else {
            ui::transparent_black()
        })
        .text_size(px(13.0))
        .text_color(if day == selected {
            ui::white()
        } else if day == today {
            palette.accent
        } else if in_month {
            palette.text_primary
        } else {
            palette.text_muted
        })
}

#[cfg(test)]
mod tests;
