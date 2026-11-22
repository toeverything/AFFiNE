use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseDownEvent, SharedString, div, prelude::*, px,
};

use crate::{
    block_flow::{FlowRect, civil_from_days},
    database::{
        CELL_H, CELL_W, DatePickerMode, FOOTER_H, HEADER_H, MAX_YEAR, MIN_YEAR, PAD, WEEKDAY_H,
        WEEKDAYS, days_from_civil, measure_date_picker, month_abbr, month_grid, step_month,
        year_page,
    },
    i18n::Key,
    overlays::{
        OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_EDGE_MARGIN, POPOVER_GAP,
        Placement, Presence, emit, icon, place, place_popover,
    },
    theme::{Palette, TYPOGRAPHY},
};

/// Actions handled by the `@` menu `Select a specific date` calendar popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkedDocDatePickerAction {
    Step(i32),
    ToggleMonths,
    ToggleYears,
    Today,
    PickMonth(u32),
    PickYear(i32),
}

/// Transient calendar date picker opened from `@` menu's `Select a specific date` row.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkedDocDatePickerState {
    pub block_id: String,
    pub table_cell: Option<(String, String)>,
    pub utf16_offset: usize,
    pub query: String,
    pub query_in_document: bool,
    pub calendar_now: (i64, i32),
    pub today_day: i64,
    pub shown: (i32, u32),
    pub mode: DatePickerMode,
    pub focused_day: i64,
    pub presence: Presence,
    pub rect: Option<FlowRect>,
}

impl LinkedDocDatePickerState {
    pub fn open(
        block_id: String,
        table_cell: Option<(String, String)>,
        utf16_offset: usize,
        query: String,
        query_in_document: bool,
        calendar_now: (i64, i32),
        now_ms: f64,
    ) -> Self {
        let today_day = super::local_today_days(calendar_now.0, calendar_now.1);
        let (y, m, _) = civil_from_days(today_day);
        Self {
            block_id,
            table_cell,
            utf16_offset,
            query,
            query_in_document,
            calendar_now,
            today_day,
            shown: (y as i32, m),
            mode: DatePickerMode::Days,
            focused_day: today_day,
            presence: Presence::opening(now_ms),
            rect: None,
        }
    }

    pub fn move_day(&mut self, delta: i64) {
        let min_day = days_from_civil(MIN_YEAR, 1, 1);
        let max_day = days_from_civil(MAX_YEAR, 12, 31);
        let next = (self.focused_day + delta).clamp(min_day, max_day);
        self.focused_day = next;
        let (y, m, _) = civil_from_days(next);
        self.shown = (y as i32, m);
    }

    pub fn apply_action(&mut self, action: LinkedDocDatePickerAction) {
        match action {
            LinkedDocDatePickerAction::Step(delta) => match self.mode {
                DatePickerMode::Days => {
                    self.shown = step_month(self.shown, delta);
                }
                DatePickerMode::Months(year) => {
                    self.mode = DatePickerMode::Months(
                        year.saturating_add(delta).clamp(MIN_YEAR, MAX_YEAR),
                    );
                }
                DatePickerMode::Years(year) => {
                    self.mode = DatePickerMode::Years(
                        year.saturating_add(delta * 12).clamp(MIN_YEAR, MAX_YEAR),
                    );
                }
            },
            LinkedDocDatePickerAction::ToggleMonths => {
                self.mode = match self.mode {
                    DatePickerMode::Months(_) => DatePickerMode::Days,
                    _ => DatePickerMode::Months(self.shown.0.clamp(MIN_YEAR, MAX_YEAR)),
                };
            }
            LinkedDocDatePickerAction::ToggleYears => {
                self.mode = match self.mode {
                    DatePickerMode::Years(_) => DatePickerMode::Days,
                    _ => DatePickerMode::Years(self.shown.0.clamp(MIN_YEAR, MAX_YEAR)),
                };
            }
            LinkedDocDatePickerAction::Today => {
                let (y, m, _) = civil_from_days(self.today_day);
                self.shown = (y as i32, m);
                self.focused_day = self.today_day;
                self.mode = DatePickerMode::Days;
            }
            LinkedDocDatePickerAction::PickMonth(month) => {
                let year = match self.mode {
                    DatePickerMode::Months(y) => y,
                    _ => self.shown.0,
                };
                self.shown = (year.clamp(MIN_YEAR, MAX_YEAR), month.clamp(1, 12));
                self.mode = DatePickerMode::Days;
            }
            LinkedDocDatePickerAction::PickYear(year) => {
                self.shown.0 = year.clamp(MIN_YEAR, MAX_YEAR);
                self.mode = DatePickerMode::Days;
            }
        }
    }
}

pub(in crate::overlays) fn render_linked_doc_date_picker<V: OverlayHost>(
    overlays: &mut Overlays,
    scene: &OverlayScene<'_>,
    palette: &Palette,
    now_ms: f64,
    cx: &mut Context<V>,
) -> Vec<AnyElement> {
    let Some(picker_snapshot) = overlays.linked_doc_date_picker.as_ref() else {
        return Vec::new();
    };
    let progress = picker_snapshot.presence.progress(now_ms);
    if picker_snapshot.presence.closing && progress <= 0.0 {
        return Vec::new();
    }
    let interactive = !picker_snapshot.presence.closing;
    let progress = if interactive {
        progress.max(0.01)
    } else {
        progress
    };
    let Some(anchor) = super::linked_doc_anchor(
        overlays,
        scene,
        &picker_snapshot.block_id,
        picker_snapshot.table_cell.as_ref(),
        picker_snapshot.utf16_offset,
    ) else {
        if let Some(state) = overlays.linked_doc_date_picker.as_mut() {
            state.rect = None;
        }
        return Vec::new();
    };

    let (w, h) = measure_date_picker();
    let placed = place_popover(
        anchor,
        (w, h),
        scene.popover_viewport(),
        Placement::BelowStart,
        POPOVER_GAP,
        POPOVER_EDGE_MARGIN,
    );
    let rect = placed.rect;
    let Some(picker) = overlays.linked_doc_date_picker.as_mut() else {
        return Vec::new();
    };
    picker.rect = Some(rect);
    let picker = picker.clone();
    let locale = scene.locale;

    let (can_prev, can_next) = match picker.mode {
        DatePickerMode::Days => (picker.shown > (MIN_YEAR, 1), picker.shown < (MAX_YEAR, 12)),
        DatePickerMode::Months(y) => (y > MIN_YEAR, y < MAX_YEAR),
        DatePickerMode::Years(cursor) => {
            let range = year_page(cursor);
            (*range.start() > MIN_YEAR, *range.end() < MAX_YEAR)
        }
    };

    let mut card = place(rect)
        .id("linked-doc-date-picker")
        .flex()
        .flex_col()
        .p(px(PAD))
        .rounded(px(12.0))
        .bg(palette.panel)
        .shadow(
            palette
                .theme
                .shadows("--affine-overlay-panel-shadow")
                .into(),
        )
        .opacity(progress)
        .snapshot(ui::snap_id!("overlay.linked_doc_date_picker"), None);

    if interactive {
        card = card
            .occlude()
            .on_mouse_down_out(emit(cx, |_: &MouseDownEvent| {
                OverlayEvent::CloseLinkedDocDatePicker
            }));
    }

    let display_year = match picker.mode {
        DatePickerMode::Months(y) | DatePickerMode::Years(y) => y,
        DatePickerMode::Days => picker.shown.0,
    };
    let month_label = month_abbr(picker.shown.1).t(locale).to_string();
    let year_label = format!("{display_year}");
    let brand_soft = palette.brand.opacity(0.14);

    let header_btn = |dom_id: &'static str,
                      snap_id: ui::SnapshotId,
                      label: String,
                      active: bool,
                      action: LinkedDocDatePickerAction| {
        let mut btn = div()
            .id(dom_id)
            .h(px(24.0))
            .px(px(6.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(TYPOGRAPHY.font_sm_px))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if active {
                palette.brand
            } else {
                palette.text_primary
            })
            .bg(if active {
                brand_soft
            } else {
                ui::transparent_black()
            })
            .hover(|s| s.bg(palette.hover))
            .snapshot(
                snap_id,
                Some(ui::snap_id!("overlay.linked_doc_date_picker")),
            )
            .child(label);
        if interactive {
            btn = btn
                .cursor_pointer()
                .on_click(emit(cx, move |_: &ClickEvent| {
                    OverlayEvent::LinkedDocDatePickerAction(action)
                }));
        }
        btn
    };

    let nav_btn = |dom_id: &'static str,
                   snap_id: ui::SnapshotId,
                   name: &'static str,
                   enabled: bool,
                   action: LinkedDocDatePickerAction| {
        let mut btn = div()
            .id(dom_id)
            .w(px(24.0))
            .h(px(24.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .when(enabled, |s| s.hover(|h| h.bg(palette.hover)))
            .when(!enabled, |s| s.opacity(0.35))
            .snapshot(
                snap_id,
                Some(ui::snap_id!("overlay.linked_doc_date_picker")),
            )
            .child(icon(
                name,
                16.0,
                if enabled {
                    palette.text_secondary
                } else {
                    palette.placeholder
                },
            ));
        if interactive && enabled {
            btn = btn
                .cursor_pointer()
                .on_click(emit(cx, move |_: &ClickEvent| {
                    OverlayEvent::LinkedDocDatePickerAction(action)
                }));
        }
        btn
    };

    let header = div()
        .h(px(HEADER_H))
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(header_btn(
                    "linked-doc-dp-header-month",
                    ui::snap_id!("overlay.linked_doc_date_picker.month"),
                    month_label,
                    matches!(picker.mode, DatePickerMode::Months(_)),
                    LinkedDocDatePickerAction::ToggleMonths,
                ))
                .child(header_btn(
                    "linked-doc-dp-header-year",
                    ui::snap_id!("overlay.linked_doc_date_picker.year"),
                    year_label,
                    matches!(picker.mode, DatePickerMode::Years(_)),
                    LinkedDocDatePickerAction::ToggleYears,
                )),
        )
        .child(div().flex_1())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(nav_btn(
                    "linked-doc-dp-nav-prev",
                    ui::snap_id!("overlay.linked_doc_date_picker.prev"),
                    "ArrowLeftSmallIcon",
                    can_prev,
                    LinkedDocDatePickerAction::Step(-1),
                ))
                .child(nav_btn(
                    "linked-doc-dp-nav-next",
                    ui::snap_id!("overlay.linked_doc_date_picker.next"),
                    "ArrowRightSmallIcon",
                    can_next,
                    LinkedDocDatePickerAction::Step(1),
                )),
        );

    card = card.child(header);

    match picker.mode {
        DatePickerMode::Days => {
            let mut weekdays = div()
                .h(px(WEEKDAY_H))
                .w_full()
                .flex()
                .flex_row()
                .items_center();
            for key in WEEKDAYS {
                weekdays = weekdays.child(
                    div()
                        .w(px(CELL_W))
                        .h(px(WEEKDAY_H))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .text_color(palette.text_secondary)
                        .child(key.t(locale).to_string()),
                );
            }
            card = card.child(weekdays);

            let days = month_grid(picker.shown);
            for week in days.chunks(7) {
                let mut row = div().w_full().flex().flex_row().items_center();
                for &day in week {
                    let (y, m, d) = civil_from_days(day);
                    let in_month = (y as i32, m) == picker.shown;
                    let is_today = day == picker.today_day;
                    let is_focused = day == picker.focused_day;
                    let mut cell = div()
                        .id(SharedString::from(format!("linked-doc-day-{day}")))
                        .w(px(CELL_W))
                        .h(px(CELL_H))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .bg(if is_focused {
                            palette.brand
                        } else if is_today {
                            brand_soft
                        } else {
                            ui::transparent_black()
                        })
                        .when(!is_focused, |s| s.hover(|h| h.bg(palette.hover)))
                        .text_color(if is_focused {
                            ui::white()
                        } else if is_today {
                            palette.brand
                        } else if in_month {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        })
                        .snapshot(
                            ui::snap_id!("overlay.linked_doc_date_picker.day.{y:04}-{m:02}-{d:02}"),
                            Some(ui::snap_id!("overlay.linked_doc_date_picker")),
                        )
                        .child(format!("{d}"));
                    if interactive {
                        cell = cell
                            .cursor_pointer()
                            .on_click(emit(cx, move |_: &ClickEvent| {
                                OverlayEvent::LinkedDocPickDate(day)
                            }));
                    }
                    row = row.child(cell);
                }
                card = card.child(row);
            }
        }
        DatePickerMode::Months(_) => {
            let cell_w = (7.0 * CELL_W) / 3.0;
            let cell_h = (WEEKDAY_H + 6.0 * CELL_H) / 4.0;
            for chunk in (1..=12_u32).collect::<Vec<_>>().chunks(3) {
                let mut row = div().w_full().flex().flex_row().items_center();
                for &month in chunk {
                    let active = month == picker.shown.1;
                    let mut cell = div()
                        .id(SharedString::from(format!("linked-doc-month-{month}")))
                        .w(px(cell_w))
                        .h(px(cell_h))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .bg(if active {
                            palette.brand
                        } else {
                            ui::transparent_black()
                        })
                        .when(!active, |s| s.hover(|h| h.bg(palette.hover)))
                        .text_color(if active {
                            ui::white()
                        } else {
                            palette.text_primary
                        })
                        .snapshot(
                            ui::snap_id!("overlay.linked_doc_date_picker.month.{month}"),
                            Some(ui::snap_id!("overlay.linked_doc_date_picker")),
                        )
                        .child(month_abbr(month).t(locale).to_string());
                    if interactive {
                        cell = cell
                            .cursor_pointer()
                            .on_click(emit(cx, move |_: &ClickEvent| {
                                OverlayEvent::LinkedDocDatePickerAction(
                                    LinkedDocDatePickerAction::PickMonth(month),
                                )
                            }));
                    }
                    row = row.child(cell);
                }
                card = card.child(row);
            }
        }
        DatePickerMode::Years(cursor) => {
            let cell_w = (7.0 * CELL_W) / 3.0;
            let cell_h = (WEEKDAY_H + 6.0 * CELL_H) / 4.0;
            let years: Vec<i32> = year_page(cursor).collect();
            for chunk in years.chunks(3) {
                let mut row = div().w_full().flex().flex_row().items_center();
                for &yr in chunk {
                    let active = yr == picker.shown.0;
                    let mut cell = div()
                        .id(SharedString::from(format!("linked-doc-year-{yr}")))
                        .w(px(cell_w))
                        .h(px(cell_h))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(TYPOGRAPHY.font_xs_px))
                        .bg(if active {
                            palette.brand
                        } else {
                            ui::transparent_black()
                        })
                        .when(!active, |s| s.hover(|h| h.bg(palette.hover)))
                        .text_color(if active {
                            ui::white()
                        } else {
                            palette.text_primary
                        })
                        .snapshot(
                            ui::snap_id!("overlay.linked_doc_date_picker.year.{yr}"),
                            Some(ui::snap_id!("overlay.linked_doc_date_picker")),
                        )
                        .child(format!("{yr}"));
                    if interactive {
                        cell = cell
                            .cursor_pointer()
                            .on_click(emit(cx, move |_: &ClickEvent| {
                                OverlayEvent::LinkedDocDatePickerAction(
                                    LinkedDocDatePickerAction::PickYear(yr),
                                )
                            }));
                    }
                    row = row.child(cell);
                }
                card = card.child(row);
            }
        }
    }

    let mut today_btn = div()
        .id("linked-doc-dp-today")
        .mt(px(6.0))
        .h(px(FOOTER_H))
        .w_full()
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(TYPOGRAPHY.font_xs_px))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.brand)
        .hover(|s| s.bg(palette.hover))
        .snapshot(
            ui::snap_id!("overlay.linked_doc_date_picker.today"),
            Some(ui::snap_id!("overlay.linked_doc_date_picker")),
        )
        .child(Key::EditorDatabaseDatePickerToday.t(locale).to_string());
    if interactive {
        today_btn = today_btn
            .cursor_pointer()
            .on_click(emit(cx, |_: &ClickEvent| {
                OverlayEvent::LinkedDocDatePickerAction(LinkedDocDatePickerAction::Today)
            }));
    }
    card = card.child(today_btn);

    vec![card.into_any_element()]
}
