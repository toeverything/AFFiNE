//! Value cells, inline editors, checkboxes, radio pills, and tag chips for `WorkspacePropertiesTable`.

use std::rc::Rc;

use affine_i18n::Key;
use affine_store::{directory::DocMode, workspace_db::WorkspaceDbTableName};
use serde_json::json;
use ui::{
    AnyElement, Div, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::icons;

use super::{
    PageHeaderOverlayKind,
    properties_table::{
        CELL_PADDING, NAME_WIDTH, ROW_HEIGHT, TOGGLE_CLOSED, Table, TagChipSnapshot,
    },
    property_rows::{CustomKind, PropertyRow, RowValue},
};
use crate::{
    DesktopFlexExt,
    doc_store::{DesktopDocStore, PageWidth, WorkspaceKind},
    theme_color, theme_shadow, theme_tokens_for,
    views_extra::{PropertyValueField, render_page_header_date_value},
};

const TAG_HEIGHT: f32 = 22.0;
const TAG_MAX_WIDTH: f32 = 128.0;
const TAG_REMOVE_SIZE: f32 = 24.0;

pub(super) type Edit = Rc<dyn Fn(&mut DesktopDocStore, &str) -> bool>;

#[derive(Clone, Debug, Hash, PartialEq)]
pub(crate) enum LastEditor {
    Local,
    NoRecord,
    Unknown,
    Member(SharedString),
}

impl LastEditor {
    pub(crate) fn read(store: &DesktopDocStore, doc_id: &str) -> Self {
        if store.active_workspace().kind == WorkspaceKind::Local {
            return Self::Local;
        }
        let Some(id) = store.doc_updated_by(doc_id).filter(|id| !id.is_empty()) else {
            return Self::NoRecord;
        };
        let Some(name) = store.member_display_name(&id) else {
            return Self::Unknown;
        };
        Self::Member(SharedString::from(name.to_owned()))
    }

    pub(crate) fn label(&self, locale: ui_i18n::Locale) -> &str {
        match self {
            Self::Local => Key::DocPageHeaderLocalUser.t(locale),
            Self::NoRecord => Key::DocPageHeaderNoRecord.t(locale),
            Self::Unknown => Key::CollabDiscussionUnknownUser.t(locale),
            Self::Member(name) => name,
        }
    }

    pub(crate) fn render(&self, locale: ui_i18n::Locale, palette: crate::DesktopPalette) -> Div {
        const SIZE: f32 = 20.0;
        let mut row = div().flex().items_center().min_w_0().gap(px(4.0));
        if let Self::Member(name) = self {
            row = row.child(ui_kit::render_colorful_avatar(
                name,
                SIZE,
                SIZE / 2.0,
                palette.bg_canvas.l < 0.5,
                palette.hover_overlay,
            ));
        }
        row.child(
            div()
                .min_w_0()
                .truncate()
                .child(self.label(locale).to_owned()),
        )
    }
}

impl<'a> Table<'a> {
    pub(super) fn property_name(&self, row: &PropertyRow) -> impl IntoElement {
        let can_edit = !self.target.readonly && row.editable_name;
        let id = &row.id;
        let element = self
            .target
            .keyed_element_id("page_header.property_name", id.clone());
        let name = if can_edit {
            let snapshot = if self.target.pane_idx == 0 {
                ui::snap_id!("desktop.page_header.prop.{id}.name")
            } else {
                ui::snap_id!(
                    "desktop.pane.{}.page_header.prop.{id}.name",
                    self.target.pane_idx
                )
            };
            self.target
                .picker_trigger(
                    element,
                    snapshot,
                    PageHeaderOverlayKind::EditProperty(id.clone()),
                    self.shell,
                )
                .rounded(px(4.0))
        } else {
            div().id(element)
        };
        name.flex()
            .flex_shrink(0.0)
            .items_center()
            .gap(px(6.0))
            .w(px(NAME_WIDTH))
            .h(px(ROW_HEIGHT))
            .p(px(CELL_PADDING))
            .text_color(self.text_tertiary)
            .child(row_icon(row.icon, self.icon_secondary))
            .child(div().flex_1().min_w_0().truncate().child(row.label.clone()))
    }

    pub(super) fn value(&self, row: &PropertyRow) -> AnyElement {
        let editable = !self.target.readonly;
        // As `DesktopTagsInlineEditor`, the whole value of an editable Tags row opens the picker.
        let cell = if editable && row.value == RowValue::Tags {
            self.target
                .picker_trigger(
                    self.target
                        .keyed_element_id("page_header.prop_value", row.id.clone()),
                    self.target.snapshot_prop_value(&row.id),
                    PageHeaderOverlayKind::Tag,
                    self.shell,
                )
                .flex_shrink(1.0)
                .cursor_default()
        } else {
            div()
                .id(self
                    .target
                    .keyed_element_id("page_header.prop_value", row.id.clone()))
                .snapshot(
                    self.target.snapshot_prop_value(&row.id),
                    Some("desktop.workbench"),
                )
        };
        let cell = cell
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(6.0))
            .min_h(px(ROW_HEIGHT))
            .p(px(CELL_PADDING))
            .rounded(px(4.0));
        let hover = self.target.palette.hover_overlay;
        let hoverable = |cell: Stateful<Div>| cell.hover(move |style| style.bg(hover));
        match &row.value {
            RowValue::Tags => {
                // The picker trigger of an editable row has the hover style already.
                let cell = if editable { cell } else { hoverable(cell) };
                cell.flex_wrap().children(self.tags()).into_any_element()
            }
            RowValue::Text(text) => hoverable(cell)
                .child(self.text_or_empty(text))
                .into_any_element(),
            RowValue::Author(author) => {
                let cell = hoverable(cell).snapshot_text(
                    author
                        .clone()
                        .unwrap_or_else(|| Key::DocPageHeaderNoRecord.t(self.locale).into()),
                );
                match author {
                    Some(author) => cell
                        .child(
                            svg()
                                .data(icons::MEMBER.svg.as_bytes())
                                .size(px(16.0))
                                .text_color(self.icon_secondary),
                        )
                        .child(self.text_or_empty(author)),
                    None => cell
                        .text_color(self.text_tertiary)
                        .child(Key::DocPageHeaderNoRecord.t(self.locale)),
                }
                .into_any_element()
            }
            RowValue::LastEditor(editor) => cell
                .snapshot_text(editor.label(self.locale).to_owned())
                .child(editor.render(self.locale, self.target.palette))
                .into_any_element(),
            RowValue::Custom(kind, text) if editable => self.custom_field(row, *kind, text),
            RowValue::Custom(CustomKind::Date, date) => {
                let value = crate::locale_format::calendar_date(self.locale, date)
                    .unwrap_or_default()
                    .into();
                hoverable(cell)
                    .child(self.text_or_empty(&value))
                    .into_any_element()
            }
            RowValue::Custom(_, text) => hoverable(cell)
                .child(self.text_or_empty(text))
                .into_any_element(),
            RowValue::Journal(date) => {
                let cell = hoverable(cell)
                    .child(self.checkbox(date.is_some()))
                    .children(date.clone());
                if editable {
                    let set_today = date.is_none();
                    let target = self.target.clone();
                    let shell = self.shell.clone();
                    cell.cursor_pointer()
                        .on_click(move |_, _, app| {
                            let _ = shell.update(app, |this, cx| {
                                if this.is_pane_readonly(
                                    target.pane_id,
                                    target.tab_id,
                                    &target.doc_id,
                                ) {
                                    return;
                                }
                                this.sync_editors(cx);
                                let next = set_today.then(|| this.state.today_date.clone());
                                if set_doc_journal_date(
                                    &mut this.state.store,
                                    &target.doc_id,
                                    next.as_deref(),
                                ) {
                                    this.flush_persistence();
                                    cx.notify();
                                }
                            });
                        })
                        .into_any_element()
                } else {
                    cell.into_any_element()
                }
            }
            RowValue::Template(checked) => {
                let next = !checked;
                let cell = hoverable(cell).child(self.checkbox(*checked));
                let edit: Edit = Rc::new(move |store, doc| store.set_doc_is_template(doc, next));
                if editable {
                    self.edit_on_click(cell, edit).into_any_element()
                } else {
                    cell.into_any_element()
                }
            }
            RowValue::Checkbox(checked) => {
                let (next, id) = ((!checked).to_string(), row.id.to_string());
                let cell = hoverable(cell).child(self.checkbox(*checked));
                let edit: Edit =
                    Rc::new(move |store, doc| store.set_custom_property_value(doc, &id, &next));
                if editable {
                    self.edit_on_click(cell, edit).into_any_element()
                } else {
                    cell.into_any_element()
                }
            }
            RowValue::DocMode => {
                let current = self.snapshot.default_mode;
                let option = |part, label, mode| {
                    let edit: Edit =
                        Rc::new(move |store, doc| store.set_doc_default_mode(doc, mode));
                    (part, label, current == Some(mode), edit)
                };
                cell.p(px(3.0))
                    .px(px(CELL_PADDING))
                    .child(self.radio_group(
                        row,
                        "docPrimaryMode",
                        [
                            option(
                                "prop.doc_mode.page",
                                Key::DocPageHeaderPage.t(self.locale),
                                DocMode::Page,
                            ),
                            option(
                                "prop.doc_mode.edgeless",
                                Key::DocPageHeaderEdgeless.t(self.locale),
                                DocMode::Edgeless,
                            ),
                        ],
                    ))
                    .into_any_element()
            }
            RowValue::EdgelessTheme(current) => {
                let options = super::DesktopShellView::edgeless_theme_options(self.locale);
                let options = options.map(|(value, label)| {
                    let edit: Edit =
                        Rc::new(move |store, doc| store.set_doc_edgeless_color_theme(doc, value));
                    (value, label, current.as_ref() == value, edit)
                });
                cell.p(px(3.0))
                    .px(px(CELL_PADDING))
                    .child(self.radio_group(row, "edgelessTheme", options))
                    .into_any_element()
            }
            RowValue::PageWidth => {
                let full = self.snapshot.effective_full_width;
                let option = |part, label, width| {
                    let edit: Edit =
                        Rc::new(move |store, doc| store.set_doc_page_width(doc, width));
                    (part, label, full == (width == PageWidth::Full), edit)
                };
                cell.p(px(3.0))
                    .px(px(CELL_PADDING))
                    .child(self.radio_group(
                        row,
                        "pageWidth",
                        [
                            option(
                                "prop.width.standard",
                                Key::DocPageHeaderStandardWidth.t(self.locale),
                                PageWidth::Standard,
                            ),
                            option(
                                "prop.width.full",
                                Key::DocPageHeaderFullWidth.t(self.locale),
                                PageWidth::Full,
                            ),
                        ],
                    ))
                    .into_any_element()
            }
        }
    }

    /// The editable values of a page use the fields and calendar of the properties sidebar.
    fn custom_field(&self, row: &PropertyRow, kind: CustomKind, text: &SharedString) -> AnyElement {
        let (target, shell, id) = (self.target.clone(), self.shell.clone(), row.id.to_string());
        let workspace = self.snapshot.workspace.clone();
        let commit = Rc::new(move |value: String, app: &mut ui::App| {
            shell
                .update(app, |this, cx| {
                    if this.state.store.active_workspace().id != workspace
                        || this.is_pane_readonly(target.pane_id, target.tab_id, &target.doc_id)
                    {
                        return false;
                    }
                    this.sync_editors(cx);
                    let changed =
                        this.state
                            .store
                            .set_custom_property_value(&target.doc_id, &id, &value);
                    if changed {
                        this.flush_persistence();
                        cx.notify();
                    }
                    changed
                })
                .unwrap_or(false)
        });
        let snapshot = if self.target.pane_idx == 0 {
            ui::snap_id!("desktop.page_header.prop.{}.input", row.id)
        } else {
            ui::snap_id!(
                "desktop.pane.{}.page_header.prop.{}.input",
                self.target.pane_idx,
                row.id
            )
        };
        let key = ui::ElementId::NamedInteger(
            SharedString::new_static("page-header-property-value"),
            ui::hash(&(
                self.target.pane_id,
                self.target.tab_id,
                self.snapshot.workspace.as_str(),
                self.target.doc_id.as_str(),
                row.id.as_ref(),
            )),
        );
        let field = match kind {
            CustomKind::Date => self.shell.upgrade().map(|shell| {
                render_page_header_date_value(
                    shell,
                    self.target.doc_id.clone(),
                    self.snapshot.workspace.clone(),
                    (self.target.pane_id, self.target.tab_id),
                    self.target.palette,
                    (row.id.to_string(), text.to_string()),
                    commit,
                )
                .into_any_element()
            }),
            CustomKind::Text | CustomKind::Number => Some(
                ui::ViewElement::new(PropertyValueField {
                    key,
                    value: text.to_string(),
                    placeholder: Key::DocPageHeaderEmpty.t(self.locale),
                    snapshot,
                    palette: self.target.palette,
                    multiline: kind == CustomKind::Text,
                    commit,
                })
                .into_any_element(),
            ),
        };
        div()
            .id(self
                .target
                .keyed_element_id("page_header.prop_value", row.id.clone()))
            .snapshot(
                self.target.snapshot_prop_value(&row.id),
                Some("desktop.workbench"),
            )
            .flex_1()
            .min_w_0()
            .children(field)
            .into_any_element()
    }

    fn text_or_empty(&self, text: &SharedString) -> Div {
        let value = div().flex_1().min_w_0();
        if text.is_empty() {
            value
                .text_color(self.text_tertiary)
                .child(Key::DocPageHeaderEmpty.t(self.locale))
        } else {
            value.child(text.clone())
        }
    }

    fn checkbox(&self, checked: bool) -> impl IntoElement + use<> {
        property_checkbox(checked, self.target.palette.accent, self.icon_primary)
    }

    fn radio_group<const N: usize>(
        &self,
        row: &PropertyRow,
        default_id: &str,
        options: [(&'static str, &'static str, bool, Edit); N],
    ) -> Div {
        property_radio_group(
            self.snapshot.theme,
            options.map(|(part, label, selected, edit)| {
                let editable = !self.target.readonly && !selected;
                let key = format!(
                    "prop.{}.{}",
                    row.id,
                    part.rsplit('.').next().unwrap_or(part)
                );
                let control = if row.id.as_ref() == default_id && part.starts_with("prop.") {
                    self.part(part)
                } else {
                    div()
                        .id(self.target.keyed_element_id(part, row.id.clone()))
                        .snapshot(self.target.snapshot(&key), Some("desktop.workbench"))
                };
                PropertyRadioOption {
                    group: format!("{key}.{}", self.target.pane_idx).into(),
                    label,
                    selected,
                    editable,
                    control: if editable {
                        self.edit_on_click(control, edit)
                    } else {
                        control
                    },
                }
            }),
        )
    }

    fn tags(&self) -> Vec<AnyElement> {
        let mut tags: Vec<AnyElement> = self
            .snapshot
            .tags
            .iter()
            .map(|tag| self.tag(tag).into_any_element())
            .collect();
        if !self.target.readonly {
            let hover = self.target.palette.hover_overlay;
            // The click goes on to the value cell, which opens the picker.
            tags.push(
                self.part("add_tag")
                    .snapshot_text(Key::DocPageHeaderAddTagPill.t(self.locale))
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .h(px(24.0))
                    // The 24 px target keeps the 22 px line of the tags.
                    .my(px(-1.0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .text_color(self.text_tertiary)
                    .child(Key::DocPageHeaderAddTagPill.t(self.locale))
                    .into_any_element(),
            );
        } else if tags.is_empty() {
            let empty = SharedString::new_static("");
            tags.push(self.text_or_empty(&empty).into_any_element());
        }
        tags
    }

    fn tag(&self, tag: &TagChipSnapshot) -> Stateful<Div> {
        let palette = self.target.palette;
        let label = tag.label.clone();
        let mut pill = div()
            .id(self
                .target
                .keyed_element_id("page_header.tag", tag.id.clone()))
            .snapshot(
                self.target.snapshot_tag(tag.id.as_ref()),
                Some("desktop.workbench"),
            )
            .snapshot_text(label.clone())
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .gap(px(4.0))
            .h(px(TAG_HEIGHT))
            .pl(px(8.0))
            .pr(px(if self.target.readonly { 8.0 } else { 0.0 }))
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_canvas)
            .child(
                div()
                    .size(px(8.0))
                    .flex_shrink(0.0)
                    .rounded(px(4.0))
                    .bg(ui::rgb(tag.color_rgb)),
            )
            .child(div().min_w_0().truncate().child(label));
        let remove_width = if self.target.readonly {
            0.0
        } else {
            TAG_REMOVE_SIZE
        };
        pill.style().max_size.width = Some(px(TAG_MAX_WIDTH + remove_width).into());
        if self.target.readonly {
            return pill;
        }
        let target = self.target.clone();
        let removed = tag.id.to_string();
        let shell = self.shell.clone();
        pill.child(
            div()
                .id(self
                    .target
                    .keyed_element_id("page_header.tag_remove", tag.id.clone()))
                .snapshot(
                    self.target.snapshot_tag_remove(tag.id.as_ref()),
                    Some("desktop.workbench"),
                )
                .size(px(TAG_REMOVE_SIZE))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(12.0))
                .cursor_pointer()
                .hover(move |style| style.bg(palette.hover_color))
                .child(
                    svg()
                        .data(icons::CLOSE.svg.as_bytes())
                        .size(px(12.0))
                        .text_color(self.icon_primary),
                )
                .on_click(move |_, _, app| {
                    // The value cell around the tag opens the picker on a click.
                    app.stop_propagation();
                    let _ = shell.update(app, |this, cx| {
                        if !this.is_pane_readonly(target.pane_id, target.tab_id, &target.doc_id)
                            && this.toggle_doc_tag(&target.doc_id, &removed)
                        {
                            this.flush_persistence();
                            cx.notify();
                        }
                    });
                }),
        )
    }
}

pub(super) fn toggle_icon(open: bool, color: Hsla) -> impl IntoElement {
    svg()
        .data(if open {
            icons::TOGGLE_DOWN.svg.as_bytes()
        } else {
            TOGGLE_CLOSED.as_bytes()
        })
        .size(px(20.0))
        .flex_shrink(0.0)
        .text_color(color)
}

pub(super) fn row_icon(icon: icons::IconDef, color: Hsla) -> impl IntoElement {
    svg()
        .data(icon.svg.as_bytes())
        .size(px(16.0))
        .flex_shrink(0.0)
        .text_color(color)
}

pub(crate) fn property_checkbox(checked: bool, accent: Hsla, unchecked: Hsla) -> impl IntoElement {
    let (icon, color) = if checked {
        (icons::CHECKBOX_CHECKED_SOLID, accent)
    } else {
        (icons::CHECKBOX_UNCHECKED, unchecked)
    };
    svg()
        .data(icon.svg.as_bytes())
        .size(px(22.0))
        .flex_shrink(0.0)
        .text_color(color)
}

pub(crate) struct PropertyRadioOption {
    pub(crate) group: SharedString,
    pub(crate) label: &'static str,
    pub(crate) selected: bool,
    pub(crate) editable: bool,
    pub(crate) control: Stateful<Div>,
}

/// `PropertyRadioGroup`: 20 px options in a 194 px track.
pub(crate) fn property_radio_group<const N: usize>(
    mode: ui_tokens::ThemeMode,
    options: [PropertyRadioOption; N],
) -> Div {
    let tokens = theme_tokens_for(mode);
    let color = |name| theme_color(tokens, name, tokens.text_primary);
    let active = color("--affine-v2-switch-buttonBackground-active");
    let hover = color("--affine-v2-switch-buttonBackground-hover");
    let text = color("--affine-v2-switch-fontColor-tertiary");
    let text_selected = color("--affine-v2-switch-fontColor-primary");
    let mut track = div()
        .flex()
        .w(px(194.0))
        .h(px(24.0))
        .px(px(2.0))
        .gap(px(4.0))
        .rounded(px(8.0))
        .bg(color("--affine-v2-switch-switchBackground-background"));
    track.style().max_size.width = Some(ui::relative(1.0).into());
    for PropertyRadioOption {
        group,
        label,
        selected,
        editable,
        control,
    } in options
    {
        let pill = div()
            .flex()
            .flex_1()
            .min_w_0()
            .h(px(20.0))
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .text_size(px(12.0))
            .whitespace_nowrap()
            .text_color(if selected { text_selected } else { text })
            .when(selected, |pill| {
                pill.bg(active)
                    .shadow(theme_shadow(mode, "--affine-button-shadow"))
            })
            .when(editable, |pill| {
                pill.group_hover(group.clone(), move |style| style.bg(hover))
            })
            .child(label);
        let option = control
            .snapshot_text(label)
            .group(group)
            .flex()
            .flex_1()
            .min_w_0()
            .h(px(24.0))
            .items_center()
            .child(pill);
        track = track.child(option);
    }
    track
}

pub(crate) fn set_doc_journal_date(
    store: &mut DesktopDocStore,
    doc_id: &str,
    date: Option<&str>,
) -> bool {
    let Some(entry) = store.get_doc(doc_id) else {
        return false;
    };
    if store.is_readonly_sqlite()
        || entry.meta.trashed
        || entry.meta.journal_date.as_deref() == date
    {
        return false;
    }
    let default_mode = entry.meta.default_mode;
    let now = store.writer_now();
    let session_sync = store.with_session(now, |session| {
        session.set_doc_journal_date(doc_id, date, now)?;
        Ok(session
            .directory()
            .lock_directory()
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .and_then(|table| table.encode_update_v1().ok()))
    });
    match session_sync {
        Some(Ok(Some(bytes))) => {
            let _ = store
                .directory
                .db_mut()
                .load_db_table(WorkspaceDbTableName::DocProperties, &bytes);
        }
        Some(Ok(None)) => {}
        Some(Err(_)) => return false,
        None => {
            let value = date.map(|d| json!(d));
            let db = store.directory.db_mut();
            match db.patch_db_row_fields(
                WorkspaceDbTableName::DocProperties,
                doc_id,
                &[("journal", value.clone())],
            ) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    if let Some(value) = value {
                        let has_row = db
                            .has_db_row_entry(WorkspaceDbTableName::DocProperties, doc_id)
                            .unwrap_or(false);
                        if !has_row
                            && db
                                .upsert_db_row(
                                    WorkspaceDbTableName::DocProperties,
                                    &json!({
                                        "id": doc_id,
                                        "primaryMode": default_mode.as_str(),
                                        "journal": value,
                                    }),
                                )
                                .is_err()
                        {
                            return false;
                        }
                    }
                }
                Err(_) => return false,
            }
        }
    }
    if let Some(entry) = store.docs.get_mut(doc_id) {
        entry.meta.journal_date = date.map(str::to_owned);
    }
    store.touch_meta();
    true
}
