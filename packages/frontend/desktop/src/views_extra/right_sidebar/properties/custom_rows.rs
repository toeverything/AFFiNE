use std::rc::Rc;

use affine_store::workspace_db::DocCustomPropertyInfoRow;
use blocksuite_editor::database::{days_from_civil, weekday_from_days};
use ui::{
    Anchor, App, Div, ElementId, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, anchored, deferred, div,
    point, px, svg,
};
use ui_tokens::icons::{self, IconDef};

use crate::DesktopFlexExt;

use super::{
    Properties, PropertyFocusStop,
    property_input::{Commit, PropertyInput},
    row_order::{MetadataRow, OrderedRow, RenderedRow},
};

pub(super) const KINDS: [(&str, &str, IconDef); 4] = [
    ("text", "Text", icons::TEXT),
    ("number", "Number", icons::NUMBER),
    ("checkbox", "Checkbox", icons::CHECKBOX_CHECKED_LINEAR),
    ("date", "Date", icons::DATE_TIME),
];

pub(super) fn property_type_icon(id: &str) -> IconDef {
    crate::workbench::DesktopShellView::workspace_property_icon(id)
}

#[derive(Clone, PartialEq)]
pub(super) enum Menu {
    Add,
    Edit(String),
    Delete(String),
    Date { id: String, month: i32 },
    Journal(i32),
}

#[derive(Default)]
pub(super) struct Controls {
    expanded: bool,
    pub(super) menu: Option<(Menu, PropertyFocusStop)>,
}

#[derive(Clone, Copy)]
pub(super) struct Row<'a> {
    pub(super) info: &'a DocCustomPropertyInfoRow,
    value: &'a str,
    pub(super) label: &'a str,
    pub(super) kind: &'static str,
    pub(super) icon: IconDef,
}

impl Row<'_> {
    pub(super) fn hidden(self) -> bool {
        match self.info.show.as_deref() {
            Some("always-hide") => true,
            Some("hide-when-empty") => self.kind != "Checkbox" && self.value.is_empty(),
            _ => false,
        }
    }
}

pub(super) struct Panel<'a> {
    pub(super) properties: &'a Properties,
    pub(super) target: &'a super::PropertyTarget,
    pub(super) controls: Entity<Controls>,
    stops: &'a mut Vec<PropertyFocusStop>,
    window: &'a mut Window,
    pub(super) app: &'a mut App,
}

impl Properties {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn custom_rows<'a>(
        &self,
        rows: &'a [(DocCustomPropertyInfoRow, String)],
        writable: bool,
        target: &super::PropertyTarget,
        builtins: &[MetadataRow<'a>],
        tag_stop: Option<PropertyFocusStop>,
        window: &mut Window,
        app: &mut App,
    ) -> (Vec<RenderedRow<'a>>, Div, Vec<PropertyFocusStop>) {
        let controls = window.use_keyed_state(self.custom_key(target, "state"), app, |_, _| {
            Controls::default()
        });
        let copy = crate::i18n::page_header(&self.shell.read(app).state.display_language);
        let rows = rows
            .iter()
            .filter(|(info, _)| info.is_deleted != Some(true))
            .filter_map(|(info, value)| {
                let (property_type, kind, icon) = KINDS
                    .iter()
                    .find(|(kind, _, _)| *kind == info.property_type)?;
                let type_label = match *property_type {
                    "number" => copy.prop_number,
                    "checkbox" => copy.prop_checkbox,
                    "date" => copy.prop_date,
                    _ => copy.prop_text,
                };
                Some(Row {
                    info,
                    value,
                    label: info
                        .name
                        .as_deref()
                        .filter(|name| !name.is_empty())
                        .unwrap_or(type_label),
                    kind,
                    icon: *icon,
                })
            })
            .collect::<Vec<_>>();
        let ordered = super::row_order::merge(builtins, &rows);
        let mut stops = Vec::new();
        let (rows, footer) = Panel {
            properties: self,
            target,
            controls,
            stops: &mut stops,
            window,
            app,
        }
        .render(&ordered, writable, tag_stop);
        (rows, footer, stops)
    }

    fn custom_key(&self, target: &super::PropertyTarget, id: &str) -> ElementId {
        ElementId::NamedInteger(
            SharedString::new_static("custom-property"),
            ui::hash(&(target, self.location.snapshot_prefix(), id)),
        )
    }
}

impl Panel<'_> {
    fn render<'a>(
        &mut self,
        rows: &[OrderedRow<'a>],
        writable: bool,
        tag_stop: Option<PropertyFocusStop>,
    ) -> (Vec<RenderedRow<'a>>, Div) {
        let (expanded, menu) = {
            let controls = self.controls.read(self.app);
            (controls.expanded, controls.menu.clone())
        };
        let menu = menu.filter(|_| writable);
        let language = &self.properties.shell.read(self.app).state.display_language;
        let t = crate::i18n::page_header(language);
        let ordered = rows
            .iter()
            .copied()
            .filter(|row| expanded || !row.hidden())
            .map(|row| match row {
                OrderedRow::Metadata(builtin) => {
                    if builtin.kind == "tags" {
                        self.stops.extend(tag_stop.clone());
                    }
                    if let Some(value) = self.metadata_value(builtin, writable, t) {
                        let prefix = self.properties.location.snapshot_prefix();
                        return RenderedRow::Custom(
                            super::property(
                                property_type_icon(builtin.kind),
                                builtin.label,
                                value,
                                self.properties.palette,
                            )
                            .snapshot(
                                ui::snap_id!("{prefix}.builtin.{}", builtin.id),
                                Some(self.properties.location.parent_snapshot()),
                            )
                            .into_any_element(),
                        );
                    }
                    RenderedRow::Metadata(builtin)
                }
                OrderedRow::Custom(row) => {
                    RenderedRow::Custom(self.row(row, writable).into_any_element())
                }
            })
            .collect();
        let mut body = div().flex().flex_col().gap(px(2.0)).w_full();
        if writable {
            body = body.child(self.menu_trigger("add", t.add_property, icons::PLUS, Menu::Add));
        }
        if let Some((open, anchor)) = menu {
            let anchor_index = self
                .stops
                .iter()
                .position(|stop| stop.handle == anchor.handle);
            let first_menu_stop = self.stops.len();
            let custom = |id: &str| {
                rows.iter().find_map(|row| match row {
                    OrderedRow::Custom(row) if row.info.id == id => Some(*row),
                    _ => None,
                })
            };
            let content = match open {
                Menu::Add => Some(self.add_menu(rows)),
                Menu::Edit(ref id) => custom(id).map(|row| self.edit_menu(row)),
                Menu::Delete(ref id) => custom(id).map(|row| self.delete_menu(row)),
                Menu::Date { ref id, month } => custom(id).map(|row| {
                    let save = self.value_commit(id);
                    let calendar = self.date_menu(row.value, save.clone(), month);
                    let (clear, stop) = self.control("date.clear", t.empty, None);
                    let controls = self.controls.clone();
                    calendar.child(activate(clear, stop, move |window, app| {
                        save(String::new(), app);
                        close_menu(&controls, window, app);
                    }))
                }),
                Menu::Journal(month) => {
                    let date = self
                        .properties
                        .shell
                        .read(self.app)
                        .state
                        .store
                        .get_doc(&self.properties.doc)
                        .and_then(|entry| entry.meta.journal_date.clone());
                    date.map(|date| self.date_menu(&date, self.metadata_commit("journal"), month))
                }
            };
            if let Some((content, bounds)) = content.zip(anchor.bounds.get()) {
                let menu_width = self.menu_width();
                let content = if open == Menu::Add {
                    super::menu_scroll::scroll_menu(
                        self.properties.custom_key(self.target, "add-scroll"),
                        content,
                        self.stops[first_menu_stop..].to_vec(),
                        (menu_width, px(260.0)),
                        self.window,
                        self.app,
                    )
                } else {
                    content
                };
                for stop in &mut self.stops[first_menu_stop..] {
                    stop.bounds = anchor.bounds.clone();
                }
                if let Some(index) = anchor_index {
                    let count = self.stops.len() - first_menu_stop;
                    self.stops[index + 1..].rotate_right(count);
                }
                let controls = self.controls.clone();
                let anchor_bounds = anchor.bounds.clone();
                body = body.child(
                    deferred(
                        anchored()
                            .attach(bounds, Anchor::BottomLeft)
                            .offset(point(px(0.0), px(4.0)))
                            .child(content.on_mouse_down_out(move |event, window, app| {
                                if !anchor_bounds
                                    .get()
                                    .is_some_and(|bounds| bounds.contains(&event.position))
                                {
                                    close_menu(&controls, window, app);
                                }
                            })),
                    )
                    .priority(2),
                );
            }
        }
        let hidden = rows.iter().filter(|row| row.hidden()).count();
        if hidden != 0 {
            let locale = crate::i18n::Locale::parse(
                &self.properties.shell.read(self.app).state.display_language,
            );
            let label = if expanded {
                crate::i18n::page_header_hide_properties(locale, hidden)
            } else {
                crate::i18n::page_header_more_properties(locale, hidden)
            };
            let (button, stop) = self.control("more", &label, Some(icons::ARROW_DOWN_SMALL));
            let controls = self.controls.clone();
            body = body.child(activate(button, stop, move |_, app| {
                controls.update(app, |state, cx| {
                    state.expanded = !state.expanded;
                    state.menu = None;
                    cx.notify();
                });
            }));
        }
        let controls = self.controls.clone();
        (
            ordered,
            body.on_key_down(move |event, window, app| {
                if event.keystroke.key == "escape" && close_menu(&controls, window, app) {
                    window.prevent_default();
                    app.stop_propagation();
                }
            }),
        )
    }

    fn row(&mut self, row: Row<'_>, writable: bool) -> Div {
        let id = &row.info.id;
        let palette = self.properties.palette;
        let copy =
            crate::i18n::page_header(&self.properties.shell.read(self.app).state.display_language);
        let name = if writable {
            // The one-pixel focus border and three pixels of padding place the icon at the
            // cell padding of a read-only name.
            div().child(
                self.menu_trigger(
                    &format!("{id}.name"),
                    row.label,
                    row.icon,
                    Menu::Edit(id.clone()),
                )
                .w_full()
                .min_h(px(super::ROW_HEIGHT))
                .px(px(super::CELL_PADDING - 1.0)),
            )
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_h(px(super::ROW_HEIGHT))
                .p(px(super::CELL_PADDING))
                .child(icon(row.icon, super::icon_secondary(palette)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(row.label.to_owned()),
                )
        };
        let name = name.text_color(palette.text_muted);
        let mut value = div().flex().items_start().min_w_0();
        let value_id = format!("{id}.value");
        if row.kind == "Checkbox" {
            let checked = row.value == "true";
            let glyph = if checked {
                icons::CHECKBOX_CHECKED_LINEAR
            } else {
                icons::CHECKBOX_UNCHECKED
            };
            if writable {
                let save = self.value_commit(id);
                let (button, stop) = self.control(&value_id, "", Some(glyph));
                value = value.child(activate(button, stop, move |_, app| {
                    save((!checked).to_string(), app);
                }));
            } else {
                value = value.child(icon(glyph, palette.text_muted));
            }
        } else if writable {
            let hint = if row.kind == "Date" {
                "YYYY-MM-DD"
            } else {
                copy.empty
            };
            let field = self.input(
                &value_id,
                row.value,
                hint,
                Some(self.value_commit(id)),
                row.kind == "Text",
            );
            value = value.child(div().flex_1().min_w_0().child(field));
            if row.kind == "Date" {
                let today = &self.properties.shell.read(self.app).state.today_date;
                let month = date_month(row.value)
                    .or_else(|| date_month(today))
                    .unwrap_or_default();
                value = value.child(
                    self.menu_trigger(
                        &format!("{id}.calendar"),
                        "",
                        icons::TODAY,
                        Menu::Date {
                            id: id.clone(),
                            month,
                        },
                    )
                    .px(px(2.0)),
                );
            }
        } else {
            value = value.child(div().flex_1().min_w_0().line_height(px(22.0)).child(
                if row.value.is_empty() {
                    copy.empty.to_owned()
                } else {
                    row.value.to_owned()
                },
            ));
        }
        super::property_row(name, value)
    }

    fn value_commit(&self, id: &str) -> Commit {
        let shell = self.properties.shell.clone();
        let target = self.target.clone();
        let doc = self.properties.doc.clone();
        let property = id.to_owned();
        Rc::new(move |value: String, app: &mut App| {
            shell.update(app, |shell, cx| {
                if !target.is_readonly(shell)
                    && shell
                        .state
                        .store
                        .set_custom_property_value(&doc, &property, &value)
                {
                    shell.flush_persistence();
                    cx.notify();
                    return true;
                }
                false
            })
        })
    }

    fn date_menu(&mut self, value: &str, save: Commit, ordinal: i32) -> Div {
        let year = ordinal.div_euclid(12);
        let month = ordinal.rem_euclid(12) as u32 + 1;
        let first = days_from_civil(year, month, 1);
        let next = if month == 12 {
            days_from_civil(year + 1, 1, 1)
        } else {
            days_from_civil(year, month + 1, 1)
        };
        let padding = i64::from(weekday_from_days(first));
        let (previous, prev_stop) =
            self.control("date.previous", "", Some(icons::ARROW_LEFT_SMALL));
        let (following, next_stop) = self.control("date.next", "", Some(icons::ARROW_RIGHT_SMALL));
        let step = |delta: i32| {
            let controls = self.controls.clone();
            move |_: &mut Window, app: &mut App| {
                controls.update(app, |state, cx| {
                    if let Some((Menu::Date { month, .. } | Menu::Journal(month), _)) =
                        &mut state.menu
                    {
                        *month = (*month + delta).clamp(0, 119_999);
                        cx.notify();
                    }
                });
            }
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(activate(previous, prev_stop, step(-1)))
            .child(self.menu_label(&format!("{year:04}-{month:02}")))
            .child(activate(following, next_stop, step(1)));
        let locale = crate::i18n::Locale::parse(
            &self.properties.shell.read(self.app).state.display_language,
        );
        let mut calendar = self.menu("date").child(header).child(div().flex().children(
            crate::i18n::property_weekdays(locale).map(|day| {
                div()
                    .w(px(30.0))
                    .flex()
                    .justify_center()
                    .text_size(px(11.0))
                    .truncate()
                    .text_color(self.properties.palette.text_muted)
                    .child(day)
            }),
        ));
        let choices = padding + next - first;
        for week in (0..choices).step_by(7) {
            let mut strip = div().flex();
            for column in 0..7 {
                let day = week + column + 1 - padding;
                if day < 1 || day > next - first {
                    strip = strip.child(div().w(px(30.0)));
                    continue;
                }
                let date = format!("{year:04}-{month:02}-{day:02}");
                let (button, stop) = self.control(&format!("date.{day}"), &day.to_string(), None);
                let button = button.px(px(0.0)).w(px(30.0)).justify_center();
                let button = if date == value {
                    button.bg(self.properties.palette.accent_soft)
                } else {
                    button
                };
                let controls = self.controls.clone();
                let save = save.clone();
                strip = strip.child(activate(button, stop, move |window, app| {
                    save(date.clone(), app);
                    close_menu(&controls, window, app);
                }));
            }
            calendar = calendar.child(strip);
        }
        calendar
    }

    pub(super) fn menu_trigger(
        &mut self,
        id: &str,
        label: &str,
        glyph: IconDef,
        menu: Menu,
    ) -> Stateful<Div> {
        let (button, stop) = self.control(id, label, Some(glyph));
        let controls = self.controls.clone();
        let anchor = stop.clone();
        activate(button, stop, move |_, app| {
            controls.update(app, |state, cx| {
                state.menu = if state
                    .menu
                    .as_ref()
                    .is_some_and(|(open, stop)| open == &menu && stop.handle == anchor.handle)
                {
                    None
                } else {
                    Some((menu.clone(), anchor.clone()))
                };
                cx.notify();
            });
        })
    }

    pub(super) fn input(
        &mut self,
        id: &str,
        text: &str,
        hint: &'static str,
        commit: Option<Commit>,
        multiline: bool,
    ) -> Entity<PropertyInput> {
        let snapshot = format!("{}.custom.{id}", self.properties.location.snapshot_prefix());
        let field = self.window.use_keyed_state(
            self.properties.custom_key(self.target, id),
            self.app,
            |_, cx| {
                PropertyInput::new(
                    text.to_owned(),
                    hint,
                    snapshot,
                    self.properties.palette,
                    commit,
                    multiline,
                    cx,
                )
            },
        );
        field.update(self.app, |field, _| field.sync_source(text, self.window));
        self.stops.push(field.read(self.app).focus_stop());
        field
    }

    fn menu_width(&self) -> ui::Pixels {
        px(220.0_f32.min(f32::from(self.window.viewport_size().width).max(0.0)))
    }

    pub(super) fn menu(&self, id: &str) -> Div {
        let palette = self.properties.palette;
        div()
            .w(self.menu_width())
            .occlude()
            .snapshot(
                ui::snap_id!(
                    "{}.custom.menu.{id}",
                    self.properties.location.snapshot_prefix()
                ),
                None,
            )
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_elevated)
    }

    pub(super) fn menu_label(&self, text: &str) -> Div {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .text_size(px(12.0))
            .text_color(self.properties.palette.text_muted)
            .child(text.to_owned())
    }

    pub(super) fn control(
        &mut self,
        id: &str,
        label: &str,
        glyph: Option<IconDef>,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        let (control, focus) = self.control_row(id);
        let color = super::icon_secondary(self.properties.palette);
        let control = control
            .children(glyph.map(|glyph| icon(glyph, color)))
            .children((!label.is_empty()).then(|| div().truncate().child(label.to_owned())));
        (control, focus)
    }

    pub(super) fn danger_control(
        &mut self,
        id: &str,
        label: &str,
        glyph: Option<IconDef>,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        let (control, focus) = self.control_row_with_hover(id, true);
        let palette = self.properties.palette;
        let color = super::icon_secondary(palette);
        let group = SharedString::from(format!("property-danger.{id}"));
        let control = control
            .group(group.clone())
            .children(glyph.map(|glyph| {
                icon(glyph, color).group_hover(group, move |style| style.text_color(palette.danger))
            }))
            .children((!label.is_empty()).then(|| div().truncate().child(label.to_owned())));
        (control, focus)
    }

    pub(super) fn control_row(&mut self, id: &str) -> (Stateful<Div>, PropertyFocusStop) {
        self.control_row_with_hover(id, false)
    }

    fn control_row_with_hover(
        &mut self,
        id: &str,
        danger: bool,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        let focus = self
            .window
            .use_keyed_state(
                self.properties.custom_key(self.target, id),
                self.app,
                |_, cx| PropertyFocusStop::new(cx),
            )
            .read(self.app)
            .clone();
        self.stops.push(focus.clone());
        let focused = focus.handle.is_focused(self.window);
        let palette = self.properties.palette;
        let snapshot = ui::snap_id!("{}.custom.{id}", self.properties.location.snapshot_prefix());
        let mut control = div()
            .id(self.properties.custom_key(self.target, id))
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .min_h(px(28.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .text_size(px(13.0))
            .text_color(palette.text_primary)
            .tab_stop(true)
            .cursor_pointer()
            .hover(move |style| {
                if danger {
                    style.bg(palette.danger_soft).text_color(palette.danger)
                } else {
                    style.bg(palette.hover_color)
                }
            })
            .snapshot(snapshot, None)
            .snapshot_focused(focused)
            .track_focus(&focus.handle)
            .relative()
            .border_1()
            .border_color(if focused {
                palette.accent
            } else {
                ui::transparent_black()
            })
            .gap(px(6.0))
            .child(focus.measure());
        control.style().justify_content = Some(ui::JustifyContent::FlexStart);
        (control, focus)
    }
}

pub(super) fn date_month(value: &str) -> Option<i32> {
    let (year, rest) = value.split_once('-')?;
    let (month, _) = rest.split_once('-')?;
    let year = year.parse::<i32>().ok()?;
    let month = month.parse::<i32>().ok()?;
    if !(0..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    Some(year * 12 + month - 1)
}

pub(super) fn icon(glyph: IconDef, color: ui::Hsla) -> ui::Svg {
    svg()
        .data(glyph.svg.as_bytes())
        .size(px(16.0))
        .flex_shrink(0.0)
        .text_color(color)
}

pub(super) fn close_menu(controls: &Entity<Controls>, window: &mut Window, app: &mut App) -> bool {
    controls.update(app, |state, cx| {
        let Some((_, anchor)) = state.menu.take() else {
            return false;
        };
        anchor.handle.focus(window, cx);
        cx.notify();
        true
    })
}

pub(super) fn activate(
    button: Stateful<Div>,
    stop: PropertyFocusStop,
    action: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let action = Rc::new(action);
    let keyboard = action.clone();
    button
        .on_click(move |_, window, app| {
            stop.handle.focus(window, app);
            action(window, app);
        })
        .on_key_down(move |event, window, app| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                keyboard(window, app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
}
