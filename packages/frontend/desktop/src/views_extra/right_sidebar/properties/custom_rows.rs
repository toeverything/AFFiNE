use std::rc::Rc;

use affine_i18n::Key;
use affine_store::workspace_db::DocCustomPropertyInfoRow;
use blocksuite_editor::database::{days_from_civil, weekday_from_days};
use ui::{
    App, Div, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px, svg,
};
use ui_tokens::icons::{self, IconDef};

use crate::{
    DesktopFlexExt,
    doc_store::SYSTEM_PROPERTIES,
    widgets::menu_item::{apply_menu_row_hover, menu_row_icon},
};

use super::{
    Properties, PropertiesLocation, PropertyFocusStop,
    property_input::{Commit, PropertyInput},
    row_order::{MetadataRow, OrderedRow, RenderedRow},
};

const DAY_STRS: [&str; 32] = [
    "", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16",
    "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31",
];

#[derive(Clone, Copy, Hash)]
pub(super) enum ControlKey<'a> {
    Dynamic(&'a str),
    Field(&'a str, &'static str),
    Day(i32),
}

impl<'a> From<&'a str> for ControlKey<'a> {
    fn from(value: &'a str) -> Self {
        Self::Dynamic(value)
    }
}

impl<'a> From<&'a String> for ControlKey<'a> {
    fn from(value: &'a String) -> Self {
        Self::Dynamic(value.as_str())
    }
}

impl std::fmt::Display for ControlKey<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dynamic(value) => f.write_str(value),
            Self::Field(id, suffix) => write!(f, "{id}.{suffix}"),
            Self::Day(day) => write!(f, "date.{day}"),
        }
    }
}

/// The custom property types with the key of their name and their icon.
pub(super) const KINDS: [(&str, Key, IconDef); 4] = [
    ("text", Key::DocPageHeaderPropText, icons::TEXT),
    ("number", Key::DocPageHeaderPropNumber, icons::NUMBER),
    (
        "checkbox",
        Key::DocPageHeaderPropCheckbox,
        icons::CHECKBOX_CHECKED_LINEAR,
    ),
    ("date", Key::DocPageHeaderPropDate, icons::DATE_TIME),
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
    collapsed: bool,
    pub(super) menu: Option<(Menu, PropertyFocusStop)>,
    pub(super) menu_focus: Option<FocusHandle>,
    pub(super) rename: Option<WeakEntity<PropertyInput>>,
}

pub(super) fn discard_menu(controls: &Entity<Controls>, app: &mut App) {
    let rename = controls.update(app, |state, _| {
        state.menu = None;
        state.rename.take()
    });
    if let Some(field) = rename.and_then(|field| field.upgrade()) {
        field.update(app, |field, _| field.discard_draft());
    }
}

#[derive(Clone, Copy)]
pub(super) struct Row<'a> {
    pub(super) info: &'a DocCustomPropertyInfoRow,
    pub(super) value: &'a str,
    pub(super) label: &'a str,
    /// The property type used by the value or definition editor.
    pub(super) kind: &'static str,
    /// The name of the property type in the shell language.
    pub(super) type_label: &'static str,
    pub(super) icon: IconDef,
}

impl<'a> Row<'a> {
    pub(super) fn new(
        info: &'a DocCustomPropertyInfoRow,
        value: &'a str,
        locale: ui_i18n::Locale,
    ) -> Option<Self> {
        let property_type = info.property_type.as_str();
        let (kind, type_label) = if let Some(&(kind, key, _)) =
            KINDS.iter().find(|(kind, _, _)| *kind == property_type)
        {
            (kind, key.t(locale))
        } else {
            let kind = if property_type == "updatedBy" {
                "updatedBy"
            } else {
                SYSTEM_PROPERTIES
                    .iter()
                    .find(|(id, _, _)| *id == property_type)?
                    .0
            };
            let label = match kind {
                "tags" => Key::DocPageHeaderTags.t(locale),
                "docPrimaryMode" => Key::DocPageHeaderDocMode.t(locale),
                "journal" => Key::DocPageHeaderJournal.t(locale),
                "template" => Key::DocPageHeaderTemplate.t(locale),
                "createdAt" => Key::DocPageHeaderCreated.t(locale),
                "updatedAt" => Key::DocPageHeaderUpdated.t(locale),
                "pageWidth" => Key::DocPageHeaderPageWidth.t(locale),
                _ => crate::workbench::DesktopShellView::workspace_property_name(locale, kind)?,
            };
            (kind, label)
        };
        let icon = property_type_icon(kind);
        let label = info
            .name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(type_label);
        Some(Self {
            info,
            value,
            label,
            kind,
            type_label,
            icon,
        })
    }

    pub(super) fn renameable(self) -> bool {
        !matches!(self.kind, "tags" | "createdAt" | "updatedAt")
    }

    pub(super) fn hidden(self) -> bool {
        match self.info.show.as_deref() {
            Some("always-hide") => true,
            Some("hide-when-empty") => self.kind != "checkbox" && self.value.is_empty(),
            _ => false,
        }
    }
}

pub(super) struct Panel<'a> {
    pub(super) properties: &'a Properties,
    pub(super) target: &'a super::PropertyTarget,
    pub(super) controls: Entity<Controls>,
    pub(super) stops: &'a mut Vec<PropertyFocusStop>,
    pub(super) window: &'a mut Window,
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
        let controls =
            window.use_keyed_state(self.custom_key(target, "state"), app, |_, cx| Controls {
                menu_focus: Some(cx.focus_handle()),
                ..Controls::default()
            });
        let locale = self.shell.read(app).state.locale();
        let rows = rows
            .iter()
            .filter(|(info, _)| info.is_deleted != Some(true))
            .filter(|(info, _)| {
                KINDS
                    .iter()
                    .any(|(kind, _, _)| *kind == info.property_type.as_str())
            })
            .filter_map(|(info, value)| Row::new(info, value, locale))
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

    pub(super) fn custom_key<'a>(
        &self,
        target: &super::PropertyTarget,
        key: impl Into<ControlKey<'a>>,
    ) -> ElementId {
        let hash = ui::hash(&(target, self.location.snapshot_prefix(), key.into()));
        ElementId::NamedInteger(SharedString::new_static("custom-property"), hash)
    }
}

impl Panel<'_> {
    pub(super) fn shell_state(&self) -> &crate::DesktopAppState {
        &self.properties.shell.read(self.app).state
    }

    fn render<'a>(
        &mut self,
        rows: &[OrderedRow<'a>],
        writable: bool,
        tag_stop: Option<PropertyFocusStop>,
    ) -> (Vec<RenderedRow<'a>>, Div) {
        let hidden = rows.iter().filter(|row| row.hidden()).count();
        let expanded = hidden == 0 || !self.controls.read(self.app).collapsed;
        let locale = self.shell_state().locale();
        let visible = rows.iter().copied().filter(|row| expanded || !row.hidden());
        let ordered = visible
            .clone()
            .map(|row| match row {
                OrderedRow::Metadata(builtin) => {
                    if builtin.kind == "tags" {
                        self.stops.extend(tag_stop.clone());
                    }
                    if let Some(value) = self.metadata_value(builtin, writable, locale) {
                        let prefix = self.properties.location.snapshot_prefix();
                        let parent = self.properties.location.parent_snapshot();
                        let palette = self.properties.palette;
                        let prop = if writable {
                            let name = self.editable_name(
                                builtin.id,
                                builtin.label,
                                property_type_icon(builtin.kind),
                                matches!(builtin.kind, "template" | "updatedBy")
                                    && builtin.definition.is_some(),
                            );
                            super::property_row(
                                name,
                                value
                                    .p(px(super::CELL_PADDING))
                                    .text_color(palette.text_primary),
                            )
                        } else {
                            super::property(
                                property_type_icon(builtin.kind),
                                builtin.label,
                                value,
                                palette,
                            )
                        }
                        .snapshot(
                            ui::snap_id!("{prefix}.builtin.{}", builtin.id),
                            Some(ui::snap_id!("{parent}")),
                        );
                        return RenderedRow::Custom(
                            builtin.id,
                            builtin.label,
                            prop.into_any_element(),
                        );
                    }
                    let name = writable.then(|| {
                        Box::new(self.editable_name(
                            builtin.id,
                            builtin.label,
                            property_type_icon(builtin.kind),
                            matches!(builtin.kind, "template" | "updatedBy")
                                && builtin.definition.is_some(),
                        ))
                    });
                    RenderedRow::Metadata(builtin, name)
                }
                OrderedRow::Custom(row) => RenderedRow::Custom(
                    row.info.id.as_str(),
                    row.label,
                    self.row(row, writable).into_any_element(),
                ),
            })
            .collect();
        let mut body = div().flex().flex_col().gap(px(2.0)).w_full();
        if writable && expanded {
            body = body.child(self.menu_trigger(
                "add",
                Key::DocPageHeaderAddProperty.t(locale),
                icons::PLUS,
                Menu::Add,
            ));
        }
        body = body.children(self.render_menu(rows, visible, writable));
        if hidden != 0 {
            let label = if expanded {
                affine_i18n::doc_page_header_hide_properties(locale, hidden as u64)
            } else {
                affine_i18n::doc_page_header_more_properties(locale, hidden as u64)
            };
            let glyph = [icons::ARROW_DOWN_SMALL, icons::ARROW_UP_SMALL][usize::from(expanded)];
            let (button, stop) = self.control("more", label, Some(glyph));
            let controls = self.controls.clone();
            body = body.child(activate(button, stop, move |_, app| {
                controls.update(app, |state, cx| {
                    state.collapsed = !state.collapsed;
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
        let locale = self.shell_state().locale();
        let name = if writable {
            self.editable_name(id, row.label, row.icon, true)
        } else {
            let label = div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(row.label.to_owned());
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_h(px(super::ROW_HEIGHT))
                .p(px(super::CELL_PADDING))
                .child(icon(row.icon, super::icon_secondary(palette)))
                .child(label)
        };
        let name = name.text_color(palette.text_muted);
        let mut value = div().flex().items_start().min_w_0();
        let value_id = ControlKey::Field(id, "value");
        if row.kind == "checkbox" {
            let checked = row.value == "true";
            let checkbox = if checked {
                icon(icons::CHECKBOX_CHECKED_SOLID, palette.accent)
            } else {
                icon(icons::CHECKBOX_UNCHECKED, palette.text_muted)
            };
            if writable {
                let save = self.value_commit(id);
                let (button, stop) = self.control(value_id, "", None);
                value = value.child(activate(button.child(checkbox), stop, move |_, app| {
                    save((!checked).to_string(), app);
                }));
            } else {
                value = value.child(checkbox);
            }
        } else if writable {
            let hint = if row.kind == "date" {
                "YYYY-MM-DD"
            } else {
                Key::DocPageHeaderEmpty.t(locale)
            };
            let field = self.input(
                value_id,
                row.value,
                hint,
                Some(self.value_commit(id)),
                row.kind == "text",
            );
            value = value.child(div().flex_1().min_w_0().child(field));
            if row.kind == "date" {
                let today = &self.shell_state().today_date;
                let month = date_month(row.value)
                    .or_else(|| date_month(today))
                    .unwrap_or_default();
                let menu = Menu::Date {
                    id: id.clone(),
                    month,
                };
                let btn =
                    self.menu_trigger(ControlKey::Field(id, "calendar"), "", icons::TODAY, menu);
                value = value.child(btn.px(px(2.0)));
            }
        } else {
            let text = if row.value.is_empty() {
                Key::DocPageHeaderEmpty.t(locale)
            } else {
                row.value
            }
            .to_owned();
            value = value.child(div().flex_1().min_w_0().line_height(px(22.0)).child(text));
        }
        super::property_row(name, value)
    }

    pub(super) fn value_commit(&self, id: &str) -> Commit {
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

    pub(super) fn custom_date_menu(&mut self, value: &str, save: Commit, ordinal: i32) -> Div {
        let locale = self.shell_state().locale();
        let calendar = self.date_menu(value, save.clone(), ordinal);
        let (clear, stop) = self.control("date.clear", Key::DocPageHeaderEmpty.t(locale), None);
        let controls = self.controls.clone();
        calendar.child(activate(clear, stop, move |window, app| {
            save(String::new(), app);
            close_menu(&controls, window, app);
        }))
    }

    pub(super) fn date_menu(&mut self, value: &str, save: Commit, ordinal: i32) -> Div {
        let menu = &self.controls.read(self.app).menu;
        let on_page = matches!(self.properties.location, PropertiesLocation::PageHeader);
        let keep_open = on_page && matches!(menu, Some((Menu::Journal(_), _)));
        let year = ordinal.div_euclid(12);
        let month = ordinal.rem_euclid(12) as u32 + 1;
        let first = days_from_civil(year, month, 1);
        let next = days_from_civil(year + i32::from(month == 12), (month % 12) + 1, 1);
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
        let palette = self.properties.palette;
        let locale = self.shell_state().locale();
        let weekdays = crate::locale_format::PROPERTY_WEEKDAYS.map(|day| {
            div()
                .w(px(30.0))
                .flex()
                .justify_center()
                .text_size(px(11.0))
                .truncate()
                .text_color(palette.text_muted)
                .child(day.t(locale))
        });
        let mut calendar = self
            .menu("date")
            .child(header)
            .child(div().flex().children(weekdays));
        let selected_date = parse_iso_date(value);
        let choices = padding + next - first;
        for week in (0..choices).step_by(7) {
            let mut strip = div().flex();
            for column in 0..7 {
                let day = week + column + 1 - padding;
                if day < 1 || day > next - first {
                    strip = strip.child(div().w(px(30.0)));
                    continue;
                }
                let day_label = SharedString::new_static(DAY_STRS[day as usize]);
                let (button, stop) = self.control(ControlKey::Day(day as i32), day_label, None);
                let mut button = button.px(px(0.0)).w(px(30.0)).justify_center();
                if selected_date == Some((year, month, day)) {
                    button = button.bg(palette.accent_soft);
                }
                let controls = self.controls.clone();
                let save = save.clone();
                strip = strip.child(activate(button, stop, move |window, app| {
                    save(format!("{year:04}-{month:02}-{day:02}"), app);
                    if !keep_open {
                        close_menu(&controls, window, app);
                    }
                }));
            }
            calendar = calendar.child(strip);
        }
        calendar
    }

    pub(super) fn menu_trigger<'a>(
        &mut self,
        id: impl Into<ControlKey<'a>>,
        label: impl Into<SharedString>,
        glyph: IconDef,
        menu: Menu,
    ) -> Stateful<Div> {
        self.menu_trigger_with_tab_stop(id, label, glyph, menu, true)
    }

    pub(super) fn menu_trigger_with_tab_stop<'a>(
        &mut self,
        id: impl Into<ControlKey<'a>>,
        label: impl Into<SharedString>,
        glyph: IconDef,
        menu: Menu,
        in_tab_order: bool,
    ) -> Stateful<Div> {
        let (button, stop) =
            self.build_control(id.into(), label, Some(glyph), "", false, in_tab_order);
        let controls = self.controls.clone();
        let anchor = stop.clone();
        activate(button, stop, move |_, app| {
            controls.update(app, |state, cx| {
                let same = state
                    .menu
                    .as_ref()
                    .is_some_and(|(open, s)| open == &menu && s.handle == anchor.handle);
                state.menu = (!same).then(|| (menu.clone(), anchor.clone()));
                cx.notify();
            });
        })
    }

    pub(super) fn input<'a>(
        &mut self,
        id: impl Into<ControlKey<'a>>,
        text: &str,
        hint: &'static str,
        commit: Option<Commit>,
        multiline: bool,
    ) -> Entity<PropertyInput> {
        let key = id.into();
        let prefix = self.properties.location.snapshot_prefix();
        let palette = self.properties.palette;
        let field = self.window.use_keyed_state(
            self.properties.custom_key(self.target, key),
            self.app,
            |_, cx| {
                PropertyInput::new(
                    text.to_owned(),
                    hint,
                    ui::snap_id!("{prefix}.custom.{key}"),
                    palette,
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

    pub(super) fn menu_width(&self) -> ui::Pixels {
        px(220.0_f32.min(f32::from(self.window.viewport_size().width).max(0.0)))
    }

    pub(super) fn menu(&self, id: &str) -> Div {
        let palette = self.properties.palette;
        let prefix = self.properties.location.snapshot_prefix();
        div()
            .w(self.menu_width())
            .occlude()
            .snapshot(ui::snap_id!("{prefix}.custom.menu.{id}"), None)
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

    pub(super) fn control<'a>(
        &mut self,
        id: impl Into<ControlKey<'a>>,
        label: impl Into<SharedString>,
        glyph: Option<IconDef>,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        self.build_control(id.into(), label, glyph, "", false, true)
    }

    pub(super) fn danger_control(
        &mut self,
        id: &'static str,
        label: impl Into<SharedString>,
        glyph: Option<IconDef>,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        let group = match id {
            "delete" => "property-danger.delete",
            "delete.confirm" => "property-danger.delete.confirm",
            other => other,
        };
        self.build_control(ControlKey::Dynamic(id), label, glyph, group, true, true)
    }

    pub(super) fn control_row<'a>(
        &mut self,
        id: impl Into<ControlKey<'a>>,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        self.build_control(
            id.into(),
            SharedString::new_static(""),
            None,
            "",
            false,
            true,
        )
    }

    fn build_control(
        &mut self,
        key: ControlKey<'_>,
        label: impl Into<SharedString>,
        glyph: Option<IconDef>,
        group: &'static str,
        danger: bool,
        in_tab_order: bool,
    ) -> (Stateful<Div>, PropertyFocusStop) {
        let element_id = self.properties.custom_key(self.target, key);
        let focus = self
            .window
            .use_keyed_state(element_id.clone(), self.app, |_, cx| {
                PropertyFocusStop::new(cx)
            })
            .read(self.app)
            .clone();
        if in_tab_order {
            self.stops.push(focus.clone());
        }
        let focused = focus.handle.is_focused(self.window);
        let palette = self.properties.palette;
        let prefix = self.properties.location.snapshot_prefix();
        let snapshot = ui::snap_id!("{prefix}.custom.{key}");
        let tab_stop = self.properties.accepts_input && in_tab_order;
        let base = div()
            .id(element_id)
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .min_h(px(28.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .text_size(px(13.0))
            .text_color(palette.text_primary)
            .tab_stop(tab_stop)
            .cursor_pointer();
        let border = if focused {
            palette.accent
        } else {
            ui::transparent_black()
        };
        let color = super::icon_secondary(palette);
        let label: SharedString = label.into();
        let icon =
            glyph.map(|g| menu_row_icon(g.svg.as_bytes(), 16.0, color, group, danger, palette));
        let text = (!label.is_empty()).then(|| div().truncate().child(label));
        let mut control = apply_menu_row_hover(base, group, true, danger, palette)
            .snapshot(snapshot, None)
            .snapshot_focused(focused)
            .track_focus(&focus.set_tab_stop(tab_stop))
            .relative()
            .border_1()
            .border_color(border)
            .gap(px(6.0))
            .child(focus.measure())
            .children(icon)
            .children(text);
        control.style().justify_content = Some(ui::JustifyContent::FlexStart);
        (control, focus)
    }
}

fn parse_year_month(value: &str) -> Option<(i32, u32, &str)> {
    let (year, rest) = value.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    let (y, m) = (year.parse::<i32>().ok()?, month.parse::<u32>().ok()?);
    ((0..=9999).contains(&y) && (1..=12).contains(&m)).then_some((y, m, day))
}

fn parse_iso_date(value: &str) -> Option<(i32, u32, i64)> {
    let b = value.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || b.iter()
            .enumerate()
            .any(|(i, c)| i != 4 && i != 7 && !c.is_ascii_digit())
    {
        return None;
    }
    let (y, m, day) = parse_year_month(value)?;
    let d = day.parse::<i64>().ok()?;
    (1..=31).contains(&d).then_some((y, m, d))
}

pub(super) fn date_month(value: &str) -> Option<i32> {
    parse_year_month(value).map(|(year, month, _)| year * 12 + month as i32 - 1)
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
