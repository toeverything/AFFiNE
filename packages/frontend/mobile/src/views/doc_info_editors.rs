//! The editors of `Doc Info`: the field of a `text` or `number` value, the calendar of a `date`
//! value, and the type list of `+ Add property`.

use affine_client::domain::PropertyKind;
use affine_i18n::Key;
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, ElementInputHandler, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, Window, canvas, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use crate::a11y::a11y_bounds_probe_clipped;
use crate::locale_format;
use crate::state::{ADDABLE_PROPERTY_KINDS, CLOUD_FIELD_TEXT_SIZE, MobileAppState, PropertyEdit};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    doc_info_properties::{BORDER, property_icon},
    doc_info_sheet::{info_row, info_row_frame},
    field_text::{FieldText, LineText, field_text},
    row_dir,
};

const ROW_H: f32 = MobileAppState::BACKLINK_ROW_HEIGHT;
/// Height of the weekday names above the days of the calendar.
pub(crate) const WEEKDAY_H: f32 = 24.0;

/// Accessibility ID of `+ Add property`.
pub(crate) const DOC_INFO_ADD_PROPERTY: &str = "mobile.sheet.doc_info.add_property";
/// Accessibility ID of the field of the edited value.
pub(crate) const DOC_INFO_PROPERTY_FIELD: &str = "mobile.sheet.doc_info.property_field";
/// Accessibility ID of the button that writes the edited value.
pub(crate) const DOC_INFO_PROPERTY_DONE: &str = "mobile.sheet.doc_info.property_done_btn";
/// Accessibility IDs of the buttons that show the previous and the next month.
pub(crate) const DOC_INFO_DATE_PREV: &str = "mobile.sheet.doc_info.date.prev_btn";
pub(crate) const DOC_INFO_DATE_NEXT: &str = "mobile.sheet.doc_info.date.next_btn";
pub(crate) const DOC_INFO_DATE_MONTH: &str = "mobile.sheet.doc_info.date.month";

/// Accessibility ID of the row of the type list that adds a property of `kind`.
pub(crate) fn doc_info_add_kind_id(kind: PropertyKind) -> String {
    let wire = crate::state::property_kind_wire(kind).unwrap_or("text");
    format!("{DOC_INFO_ADD_PROPERTY}.{wire}")
}

/// Accessibility ID of the day `date` of the calendar.
pub(crate) fn doc_info_day_id(date: &str) -> String {
    format!("mobile.sheet.doc_info.date.day.{date}")
}

/// Name of the property type `kind`.
pub(crate) fn property_kind_name(kind: PropertyKind, locale: Locale) -> &'static str {
    match kind {
        PropertyKind::Number => Key::MobileShellPropertyNumber.t(locale),
        PropertyKind::Checkbox => Key::MobileShellPropertyCheckbox.t(locale),
        PropertyKind::Date => Key::MobileShellPropertyDate.t(locale),
        PropertyKind::Text | PropertyKind::Other => Key::MobileShellPropertyText.t(locale),
    }
}

fn icon(def: IconDef, size: f32, color: ui::Hsla) -> ui::Svg {
    svg()
        .data(def.svg.as_bytes())
        .w(px(size))
        .h(px(size))
        .flex_shrink(0.0)
        .text_color(color)
}

/// `+ Add property`, and below it the type list while it is open. A read-only or fenced
/// workspace (`MobileAppState::can_create_workspace_property`, the check of the desktop shell)
/// shows the row without an action, as `0.27.5` shows it without `Workspace_Properties_Update`.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_add_property(
    state: &MobileAppState,
    (accepts_input, separated): (bool, bool),
    visible: &dyn Fn(f32) -> bool,
    top: &mut f32,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> Vec<ui::AnyElement> {
    let enabled = state.can_create_workspace_property();
    let open = enabled
        && state
            .page_session
            .doc_info
            .as_ref()
            .is_some_and(|info| info.add_property_open);
    let mut row = info_row(
        DOC_INFO_ADD_PROPERTY.to_string(),
        (
            icons::PLUS,
            Key::DocPageHeaderAddProperty.t(locale),
            String::new(),
        ),
        false,
        palette,
        dir,
        visible(*top),
        Some(a11y_bounds),
    )
    .when(!enabled, |row| row.opacity(0.5))
    .when(separated, |row| {
        row.border_t(px(BORDER)).border_color(palette.border)
    });
    if enabled && accepts_input {
        row = row.on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.commit_doc_property_field(t);
            this.state.toggle_doc_info_add_property();
            cx.notify();
        }));
    }
    *top += ROW_H;
    let mut rows = vec![row.into_any_element()];
    if !open {
        return rows;
    }
    for kind in ADDABLE_PROPERTY_KINDS {
        let mut row = info_row(
            doc_info_add_kind_id(kind),
            (
                property_icon(kind),
                property_kind_name(kind, locale),
                String::new(),
            ),
            false,
            palette,
            dir,
            visible(*top),
            Some(a11y_bounds),
        )
        .ps(px(28.0), dir)
        .border_t(px(BORDER))
        .border_color(palette.border);
        if accepts_input {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.create_doc_property_action(kind, t);
                cx.notify();
            }));
        }
        rows.push(row.into_any_element());
        *top += ROW_H;
    }
    rows
}

/// The row of a `text` or `number` value in edit: the icon and the name of the property, the
/// field, and the button that writes the value.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_property_field_row(
    state: &MobileAppState,
    (row_id, icon_def, name): (String, IconDef, &str),
    published: bool,
    (text_focus, focused): (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> ui::Stateful<ui::Div> {
    let field = &state.page_session.property_field;
    let inner = field_text(
        FieldText {
            id: DOC_INFO_PROPERTY_FIELD,
            line: LineText::from_field_state(field, CLOUD_FIELD_TEXT_SIZE, focused, false),
            placeholder: Key::MobileShellPropertyEmpty.t(locale),
            scroll: field.scroll,
            scroll_slot: |s| &mut s.page_session.property_field.scroll,
        },
        palette,
        dir,
        window,
        cx,
    );
    let entity = cx.entity();
    let handle = text_focus.clone();
    let mut input = row_dir(dir)
        .id(DOC_INFO_PROPERTY_FIELD)
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .h(px(32.0))
        .px(px(8.0))
        .rounded(px(8.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(if focused {
            palette.accent
        } else {
            palette.border
        })
        .overflow_hidden()
        .when(published, |input| {
            input.snapshot(DOC_INFO_PROPERTY_FIELD, Some("mobile.sheet.panel"))
        })
        .child(a11y_bounds_probe_clipped(
            DOC_INFO_PROPERTY_FIELD,
            a11y_bounds.clone(),
        ))
        .child(inner)
        .on_click(cx.listener(|this, event, window, cx| this.click_field(event, window, cx)));
    if focused {
        input = input.child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    window.handle_input(
                        &handle,
                        ElementInputHandler::new(bounds, entity.clone()),
                        cx,
                    );
                },
            )
            .absolute()
            .inset_0(),
        );
    }
    let done = div()
        .id(DOC_INFO_PROPERTY_DONE)
        .relative()
        .w(px(44.0))
        .h(px(44.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .when(published, |done| {
            done.snapshot(DOC_INFO_PROPERTY_DONE, Some("mobile.sheet.panel"))
        })
        .child(a11y_bounds_probe_clipped(
            DOC_INFO_PROPERTY_DONE,
            a11y_bounds.clone(),
        ))
        .child(icon(icons::DONE, 20.0, palette.accent))
        .on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.commit_doc_property_field(t);
            cx.notify();
        }));
    info_row_frame(row_id, dir, false, None)
        .pe(px(0.0), dir)
        .child(icon(icon_def, 18.0, palette.text_secondary))
        .child(
            div()
                .w(px(96.0))
                .flex_shrink(0.0)
                .truncate()
                .text_size(px(14.0))
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(name.to_string()),
        )
        .child(input)
        .child(done)
}

/// The calendar of the edited `date` value below its row: the month with the buttons to the
/// previous and the next month, the weekday names, and one row of days for each week. A tap on
/// a day writes it and closes the calendar.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_date_picker(
    state: &MobileAppState,
    (month, value): (&str, &str),
    accepts_input: bool,
    visible: &dyn Fn(f32) -> bool,
    top: &mut f32,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> Vec<ui::AnyElement> {
    let locale = state.locale();
    let cell = |id: String, published: bool| {
        div()
            .id(id.clone())
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h(px(ROW_H))
            .flex()
            .items_center()
            .justify_center()
            .when(published, |cell| {
                cell.snapshot(ui::snap_id!("{id}"), Some("mobile.sheet.panel"))
            })
            .child(a11y_bounds_probe_clipped(id, a11y_bounds.clone()))
    };
    let published = visible(*top);
    let arrow = |id: &'static str, def: IconDef, step: i64, cx: &mut Context<MobileShellView>| {
        let mut button = cell(id.to_string(), published)
            .child(icon(def, 16.0, palette.text_secondary).mirror_in_rtl(true));
        if accepts_input {
            button = button.on_click(cx.listener(move |this, _, _, cx| {
                this.state.shift_doc_property_month(step);
                cx.notify();
            }));
        }
        button
    };
    let mut rows = Vec::new();
    // The month spans the five middle columns of the days below it.
    let mut title = cell(DOC_INFO_DATE_MONTH.to_string(), false)
        .text_size(px(14.0))
        .font_weight(ui::FontWeight::SEMIBOLD)
        .text_color(palette.text_primary)
        .child(locale_format::journal_month_title(locale, month));
    title.style().flex_grow = Some(5.0);
    let header = row_dir(dir)
        .w_full()
        .h(px(ROW_H))
        .flex_shrink(0.0)
        .border_t(px(BORDER))
        .border_color(palette.border)
        .child(arrow(DOC_INFO_DATE_PREV, icons::ARROW_LEFT_SMALL, -1, cx))
        .child(title)
        .child(arrow(DOC_INFO_DATE_NEXT, icons::ARROW_RIGHT_SMALL, 1, cx));
    rows.push(header.into_any_element());
    *top += ROW_H;
    let mut weekdays = row_dir(dir).w_full().h(px(WEEKDAY_H)).flex_shrink(0.0);
    for key in locale_format::WEEKDAY_SHORT {
        weekdays = weekdays.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .justify_center()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(key.t(locale)),
        );
    }
    rows.push(weekdays.into_any_element());
    *top += WEEKDAY_H;
    let shown_month = month.get(..7);
    for week in super::month_weeks(month) {
        let mut line = row_dir(dir).w_full().h(px(ROW_H)).flex_shrink(0.0);
        for (_, day, date) in week {
            let selected = date == value;
            let in_month = date.get(..7) == shown_month;
            let today = date == state.today_date;
            let color = if selected {
                ui::white()
            } else if today {
                palette.accent
            } else if in_month {
                palette.text_primary
            } else {
                palette.text_muted
            };
            let mut day_cell = cell(doc_info_day_id(&date), visible(*top)).child(
                div()
                    .size(px(32.0))
                    .rounded(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected, |dot| dot.bg(palette.accent))
                    .text_size(px(14.0))
                    .text_color(color)
                    .child(day),
            );
            if accepts_input {
                day_cell = day_cell.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    this.pick_doc_property_date(&date, t);
                    cx.notify();
                }));
            }
            line = line.child(day_cell);
        }
        rows.push(line.into_any_element());
        *top += ROW_H;
    }
    rows
}

impl MobileShellView {
    /// Run the accessibility action of a control of the property editors or the database rows
    /// of `Doc Info`. The checkbox, tag, and link rows take their action elsewhere.
    pub(crate) fn perform_doc_info_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<MobileShellView>,
    ) -> bool {
        use super::doc_info_databases::{doc_info_database_doc_id, doc_info_database_id};
        if self.state.active_sheet != crate::state::MobileSheet::DocInfo {
            return false;
        }
        let now_ms = self.now_ms(cx);
        match node_id {
            DOC_INFO_ADD_PROPERTY => {
                self.commit_doc_property_field(now_ms);
                return self.state.toggle_doc_info_add_property();
            }
            // The field takes text while it shows; activating it keeps the edit.
            DOC_INFO_PROPERTY_FIELD => return self.state.doc_property_field_shown(),
            DOC_INFO_PROPERTY_DONE => {
                // `Done` ends the edit also when the value stays.
                let editing = self.state.doc_property_field_shown();
                self.commit_doc_property_field(now_ms);
                return editing;
            }
            DOC_INFO_DATE_PREV => return self.state.shift_doc_property_month(-1),
            DOC_INFO_DATE_NEXT => return self.state.shift_doc_property_month(1),
            _ => {}
        }
        if let Some(kind) = ADDABLE_PROPERTY_KINDS
            .into_iter()
            .find(|kind| doc_info_add_kind_id(*kind) == node_id)
        {
            return self.create_doc_property_action(kind, now_ms);
        }
        if let Some(date) = node_id.strip_prefix("mobile.sheet.doc_info.date.day.") {
            let date = date.to_owned();
            return self.pick_doc_property_date(&date, now_ms);
        }
        if let Some(property_id) =
            node_id.strip_prefix(super::doc_info_properties::DOC_INFO_PROPERTY_PREFIX)
        {
            let edits = self
                .state
                .active_workspace()
                .doc_properties
                .iter()
                .any(|property| {
                    property.id == property_id
                        && !matches!(property.kind, PropertyKind::Checkbox | PropertyKind::Other)
                });
            if !edits {
                return false;
            }
            let in_field = self
                .state
                .page_session
                .doc_info
                .as_ref()
                .and_then(|info| info.editing.as_ref())
                .is_some_and(|edit| *edit == PropertyEdit::Field(property_id.to_owned()));
            let property_id = property_id.to_owned();
            self.commit_doc_property_field(now_ms);
            // Activating the row in edit ends the edit, as `Done` does.
            return in_field || self.state.toggle_doc_property_edit(&property_id);
        }
        let rows = self
            .state
            .page_session
            .doc_info
            .as_ref()
            .map_or(0, |info| info.database_rows.len());
        for index in 0..rows {
            if node_id == doc_info_database_id(index) {
                return self.state.toggle_doc_info_database_row(index);
            }
            if node_id == doc_info_database_doc_id(index) {
                return self.state.activate_doc_info_database_doc(index, now_ms);
            }
        }
        false
    }
}
