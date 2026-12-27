use affine_client::domain::PropertyKind;
use affine_i18n::Key;
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, FocusHandle, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, px,
};
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use super::{
    A11yBoundsMap, BORDER, DOC_INFO_ADD_PROPERTY, DOC_INFO_DATE_CLEAR_JOURNAL,
    DOC_INFO_DEFINITION_CANCEL, DOC_INFO_DEFINITION_CONFIRM, DOC_INFO_DEFINITION_CONTROL_PREFIX,
    DOC_INFO_DEFINITION_DELETE, DOC_INFO_DEFINITION_DELETE_MESSAGE, DOC_INFO_DEFINITION_NAME,
    DOC_INFO_DEFINITION_PREFIX, DOC_INFO_DEFINITION_TYPE, DOC_INFO_PROPERTY_DONE,
    DOC_INFO_PROPERTY_FIELD, DOC_INFO_PROPERTY_PREFIX, DOC_INFO_VISIBILITY, MobileFlexExt,
    MobilePalette, MobileShellView, ROW_H, doc_info_add_kind_id, icon, info_row, info_row_frame,
    property_name, property_wire_icon, property_wire_name, render_property_field_row,
};
use crate::state::{
    ADDABLE_PROPERTY_KINDS, MobileAppState, MobileDocProperty, PropertyDefinitionChange,
    PropertyEdit, property_kind_renameable, property_wire_interactive,
};

pub(crate) struct DefinitionItem {
    pub(crate) id: &'static str,
    pub(crate) label: String,
    pub(crate) detail: String,
    icon: IconDef,
    pub(crate) control: Option<bool>,
    pub(crate) selected: bool,
}

impl DefinitionItem {
    pub(crate) fn wraps_label(&self) -> bool {
        matches!(
            self.id,
            DOC_INFO_DEFINITION_DELETE_MESSAGE | DOC_INFO_DEFINITION_NAME
        )
    }
}

pub(crate) fn property_definition_items(
    state: &MobileAppState,
    property: &MobileDocProperty,
    confirming: bool,
) -> Vec<DefinitionItem> {
    let locale = state.locale();
    let writable = state.can_create_workspace_property();
    let name = property_name(property, locale);
    let wire = property.wire_type();
    let kind_icon = property_wire_icon(wire);
    let renameable = property_kind_renameable(wire);
    let action = |id, icon, label: String| DefinitionItem {
        id,
        label,
        detail: String::new(),
        icon,
        control: Some(writable),
        selected: false,
    };
    let delete = Key::SettingsWorkspaceDeleteProperty.t(locale);
    if confirming && writable {
        return vec![
            DefinitionItem {
                control: None,
                ..action(
                    DOC_INFO_DEFINITION_DELETE_MESSAGE,
                    icons::DELETE,
                    affine_i18n::settings_workspace_delete_property_desc(locale, &name),
                )
            },
            action(DOC_INFO_DEFINITION_CONFIRM, icons::DELETE, delete.into()),
            action(
                DOC_INFO_DEFINITION_CANCEL,
                icons::CLOSE,
                Key::MobileShellCancelLabel.t(locale).into(),
            ),
        ];
    }
    let mut items = vec![
        DefinitionItem {
            control: (writable && renameable).then_some(true),
            ..action(DOC_INFO_DEFINITION_NAME, icons::EDIT, name)
        },
        DefinitionItem {
            detail: property_wire_name(wire, locale).into(),
            control: None,
            ..action(
                DOC_INFO_DEFINITION_TYPE,
                kind_icon,
                Key::SettingsWorkspacePropertyType.t(locale).into(),
            )
        },
    ];
    let current = match property.show.as_str() {
        "hide-when-empty" | "always-hide" => property.show.as_str(),
        _ => "always-show",
    };
    for (id, show, key) in DOC_INFO_VISIBILITY {
        let icon = if show == "always-show" {
            icons::VIEW
        } else {
            icons::INVISIBLE
        };
        items.push(DefinitionItem {
            selected: current == show,
            ..action(id, icon, key.t(locale).into())
        });
    }
    items.push(action(
        DOC_INFO_DEFINITION_DELETE,
        icons::DELETE,
        delete.into(),
    ));
    items
}

#[allow(clippy::too_many_arguments)]
pub(in crate::views) fn render_property_definition(
    state: &MobileAppState,
    property: &MobileDocProperty,
    confirm_delete: bool,
    accepts_input: bool,
    visible: &dyn Fn(f32) -> bool,
    top: &mut f32,
    text_focus: (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    content_width: f32,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> Vec<ui::AnyElement> {
    property_definition_items(state, property, confirm_delete)
        .into_iter()
        .map(|item| {
            let id = item.id;
            let mut height = ROW_H;
            let published = visible(*top);
            let name_field =
                id == DOC_INFO_DEFINITION_NAME && state.doc_property_name_field_shown();
            let mut row = if item.wraps_label() && !name_field {
                let line_height = px(20.0);
                let font_size = px(14.0);
                let mut run = window.text_style().to_run(item.label.len());
                run.font = ui::font(ui_tokens::FONT_SANS);
                let direction = if dir.is_rtl() {
                    ui::BaseDirection::Rtl
                } else {
                    ui::BaseDirection::Ltr
                };
                let text: ui::SharedString = item.label.into();
                let shows_icon = item.control == Some(true);
                let icon_width = if shows_icon { 28.0 } else { 0.0 };
                let wrap_width = px((content_width - 34.0 - icon_width).max(1.0));
                if let Ok(lines) = window.text_system().shape_text_with_direction(
                    text.clone(),
                    font_size,
                    &[run],
                    Some(wrap_width),
                    None,
                    direction,
                ) {
                    let text_height: f32 = lines
                        .iter()
                        .map(|line| f32::from(line.size(line_height).height))
                        .sum();
                    height = height.max(text_height + 16.0 + BORDER);
                }
                if let Some(info) = &state.page_session.doc_info {
                    info.definition_label_height.set(height);
                }
                info_row_frame(
                    id.into(),
                    dir,
                    published && visible(*top + height - ROW_H),
                    Some(a11y_bounds),
                )
                .h(px(height))
                .ps(px(20.0), dir)
                .when(shows_icon, |row| {
                    row.child(icon(item.icon, 18.0, palette.text_secondary))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .font_family(ui_tokens::FONT_SANS)
                        .text_size(font_size)
                        .line_height(line_height)
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .child(text),
                )
            } else if name_field {
                state
                    .page_session
                    .property_field_span
                    .set(Some((*top, *top + ROW_H)));
                render_property_field_row(
                    state,
                    (
                        id.into(),
                        property_wire_icon(property.wire_type()),
                        &item.label,
                    ),
                    published,
                    text_focus,
                    palette,
                    dir,
                    state.locale(),
                    a11y_bounds,
                    window,
                    cx,
                )
            } else {
                info_row(
                    id.into(),
                    (item.icon, &item.label, item.detail),
                    item.selected,
                    palette,
                    dir,
                    published,
                    Some(a11y_bounds),
                )
                .ps(px(20.0), dir)
                .when(item.control == Some(false), |row| row.opacity(0.55))
                .when(item.selected, |row| {
                    row.child(icon(icons::DONE, 16.0, palette.accent))
                })
            };
            if accepts_input && item.control == Some(true) && !name_field {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let now_ms = this.now_ms(cx);
                    this.activate_doc_property_definition_control(id, now_ms);
                    cx.notify();
                }));
            }
            *top += height;
            row.border_t(px(BORDER))
                .border_color(palette.border)
                .into_any_element()
        })
        .collect()
}

impl MobileShellView {
    fn activate_doc_property_definition_control(&mut self, node_id: &str, now_ms: f64) -> bool {
        if !self.state.can_create_workspace_property() {
            return false;
        }
        let Some((id, confirming)) = self.state.doc_property_definition_open() else {
            return false;
        };
        let id = id.to_owned();
        if confirming {
            return match node_id {
                DOC_INFO_DEFINITION_CANCEL => self.state.set_doc_property_delete_confirm(false),
                DOC_INFO_DEFINITION_CONFIRM => {
                    let scope = self.state.active_workspace().scope.clone();
                    self.edit_doc_property_definition_action(
                        &scope,
                        &id,
                        PropertyDefinitionChange::Delete,
                        now_ms,
                    )
                }
                _ => false,
            };
        }
        if node_id == DOC_INFO_DEFINITION_NAME {
            let Some(property) = self
                .state
                .active_workspace()
                .doc_properties
                .iter()
                .find(|property| property.id == id)
            else {
                return false;
            };
            let name = property_name(property, self.state.locale());
            return self.state.start_doc_property_name(&id, name);
        }
        if node_id == DOC_INFO_DEFINITION_DELETE {
            self.commit_doc_property_field(now_ms);
            return self.state.set_doc_property_delete_confirm(true);
        }
        let Some((_, visibility, _)) = DOC_INFO_VISIBILITY
            .into_iter()
            .find(|(action, ..)| *action == node_id)
        else {
            return false;
        };
        self.commit_doc_property_field(now_ms);
        let scope = self.state.active_workspace().scope.clone();
        self.edit_doc_property_definition_action(
            &scope,
            &id,
            PropertyDefinitionChange::Visibility(visibility),
            now_ms,
        )
    }

    /// Run the accessibility action of a control of the property editors or the database rows
    /// of `Doc Info`. Returns `Some(changed)` when `node_id` belongs to a doc-info control handled
    /// here (preventing bridge failures from falling back to state-only handlers), or `None` when
    /// `node_id` should be dispatched elsewhere (e.g. checkbox, tag, and link rows).
    pub(crate) fn perform_doc_info_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<MobileShellView>,
    ) -> Option<bool> {
        if self.state.active_sheet != crate::state::MobileSheet::DocInfo {
            return None;
        }
        let now_ms = self.now_ms(cx);
        if let Some(id) = node_id.strip_prefix(DOC_INFO_DEFINITION_PREFIX) {
            if !self.state.doc_property_definition_exists(id) {
                return Some(false);
            }
            self.commit_doc_property_field(now_ms);
            return Some(self.state.toggle_doc_property_definition(id));
        }
        if node_id.starts_with(DOC_INFO_DEFINITION_CONTROL_PREFIX) {
            return Some(self.activate_doc_property_definition_control(node_id, now_ms));
        }
        match node_id {
            DOC_INFO_ADD_PROPERTY => {
                self.commit_doc_property_field(now_ms);
                return Some(self.state.toggle_doc_info_add_property());
            }
            // The field takes text while it shows; activating it keeps the edit.
            DOC_INFO_PROPERTY_FIELD => return Some(self.state.doc_property_field_shown()),
            DOC_INFO_PROPERTY_DONE => {
                // `Done` ends the edit also when the value stays.
                let editing = self.state.doc_property_field_shown();
                self.commit_doc_property_field(now_ms);
                return Some(editing);
            }
            DOC_INFO_DATE_CLEAR_JOURNAL => {
                return Some(self.clear_journal_property_date_action(now_ms));
            }
            _ => {}
        }
        if let Some(wire) = ADDABLE_PROPERTY_KINDS
            .into_iter()
            .find(|wire| doc_info_add_kind_id(wire) == node_id)
        {
            return Some(self.create_doc_property_kind_action(wire, now_ms));
        }
        if let Some((index, cell)) = node_id
            .strip_prefix("mobile.sheet.doc_info.database.")
            .and_then(|rest| rest.split_once(".cell."))
            .and_then(|(index, cell)| Some((index.parse::<usize>().ok()?, cell.to_owned())))
        {
            // A cell opens its editor or flips; an option of the open list is picked.
            return Some(match cell.split_once(".option.") {
                Some((_, option)) => self.pick_database_option_action(option, now_ms),
                None => self.tap_database_cell_action(index, &cell, now_ms),
            });
        }
        if let Some(date) = node_id.strip_prefix("mobile.sheet.doc_info.date.day.") {
            let date = date.to_owned();
            return Some(self.pick_doc_property_date(&date, now_ms));
        }
        if let Some(property_id) = node_id.strip_prefix(DOC_INFO_PROPERTY_PREFIX) {
            let prop_info = self
                .state
                .active_workspace()
                .doc_properties
                .iter()
                .find(|property| property.id == property_id)
                .map(|property| {
                    (
                        property.kind,
                        property_wire_interactive(property.wire_type()),
                    )
                });
            match prop_info {
                Some((PropertyKind::Checkbox, _)) => return None,
                Some((_, true)) => {}
                _ => return Some(false),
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
            if in_field {
                return Some(true);
            }
            let ws_id = self.state.active_workspace_id().to_string();
            let Some(doc_id) = self.state.page_doc_id().map(str::to_owned) else {
                return Some(false);
            };
            return Some(self.activate_doc_property_action(&ws_id, &doc_id, &property_id, now_ms));
        }
        None
    }
}
