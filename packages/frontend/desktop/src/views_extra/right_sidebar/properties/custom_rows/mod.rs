mod controls;

use std::rc::Rc;

use affine_i18n::Key;
use affine_store::workspace_db::DocCustomPropertyInfoRow;
use ui::{
    App, Div, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, WeakEntity, Window, div, px,
};
use ui_tokens::icons::{self, IconDef};

use crate::{DesktopFlexExt, doc_store::SYSTEM_PROPERTIES};

use super::{
    CELL_PADDING, Properties, PropertiesLocation, PropertyFocusStop, ROW_HEIGHT, icon_secondary,
    property,
    property_input::{Commit, PropertyInput},
    property_row,
    row_order::{MetadataRow, OrderedRow, RenderedRow, merge as merge_rows},
};

pub(super) use controls::{activate, close_menu, date_month, icon};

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
        let ordered = merge_rows(builtins, &rows);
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
                                builtin.definition.is_some() && builtin.id != "tags",
                            );
                            property_row(
                                name,
                                value.p(px(CELL_PADDING)).text_color(palette.text_primary),
                            )
                        } else {
                            property(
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
                            builtin.definition.is_some() && builtin.id != "tags",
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
                .min_h(px(ROW_HEIGHT))
                .p(px(CELL_PADDING))
                .child(icon(row.icon, icon_secondary(palette)))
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
        property_row(name, value)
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
}
