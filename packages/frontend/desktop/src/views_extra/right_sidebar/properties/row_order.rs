use std::rc::Rc;

use affine_store::{directory::DocMode, workspace_db::DocCustomPropertyInfoRow};
use ui::{AnyElement, Div, InteractiveElement, ParentElement, Styled, div, px};
use ui_tokens::icons;

use crate::workbench::page_header::property_cells::{
    PropertyRadioOption, property_checkbox, property_radio_group, set_doc_journal_date,
};

use super::{
    custom_rows::{Menu, Panel, Row, activate, date_month},
    property_input::Commit,
};

#[derive(Clone, Copy)]
pub(super) struct Builtin<'a> {
    pub(super) id: &'static str,
    pub(super) label: &'a str,
    index: &'a str,
    hidden: bool,
}

pub(super) enum RenderedRow<'a> {
    Builtin(Builtin<'a>),
    Custom(AnyElement),
}

#[derive(Clone, Copy)]
pub(super) enum OrderedRow<'a> {
    Builtin(Builtin<'a>),
    Custom(Row<'a>),
}

impl OrderedRow<'_> {
    fn key(&self) -> (&str, &str) {
        match self {
            Self::Builtin(row) => (row.index, row.id),
            Self::Custom(row) => (row.info.index.as_deref().unwrap_or_default(), &row.info.id),
        }
    }

    pub(super) fn hidden(self) -> bool {
        match self {
            Self::Builtin(row) => row.hidden,
            Self::Custom(row) => row.hidden(),
        }
    }
}

pub(super) fn builtins<'a>(
    definitions: &'a [(DocCustomPropertyInfoRow, String)],
    has_tags: bool,
    has_created: bool,
    has_width: bool,
    has_journal: bool,
    is_template: bool,
    t: &crate::i18n::PageHeaderStrings,
) -> Vec<Builtin<'a>> {
    [
        ("tags", t.tags, "a0000001", has_tags, true),
        ("docPrimaryMode", t.doc_mode, "a0000002", true, false),
        ("journal", t.journal, "a0000003", has_journal, false),
        ("template", t.template, "a00000031", is_template, false),
        ("createdAt", t.created, "a0000004", has_created, true),
        ("updatedAt", t.updated, "a0000005", true, true),
        ("pageWidth", t.page_width, "a0000008", has_width, false),
    ]
    .into_iter()
    .filter_map(|(id, label, index, populated, default_visible)| {
        let row = definitions.iter().find(|(row, _)| row.id == id);
        match row {
            Some((row, _)) if row.is_deleted == Some(true) => None,
            Some((row, _)) => Some(Builtin {
                id,
                label: row
                    .name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(label),
                index: row.index.as_deref().unwrap_or_default(),
                hidden: match row.show.as_deref() {
                    Some("always-hide") => true,
                    Some("hide-when-empty") => !populated,
                    _ => false,
                },
            }),
            None if default_visible => Some(Builtin {
                id,
                label,
                index,
                hidden: false,
            }),
            None => None,
        }
    })
    .collect()
}

pub(super) fn merge<'a>(builtins: &[Builtin<'a>], custom: &[Row<'a>]) -> Vec<OrderedRow<'a>> {
    let mut rows = builtins
        .iter()
        .copied()
        .map(OrderedRow::Builtin)
        .chain(custom.iter().copied().map(OrderedRow::Custom))
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| a.key().cmp(&b.key()));
    rows
}

impl Panel<'_> {
    pub(super) fn builtin_value(
        &mut self,
        id: &'static str,
        writable: bool,
        t: &crate::i18n::PageHeaderStrings,
    ) -> Option<Div> {
        let shell = self.properties.shell.read(self.app);
        let store = &shell.state.store;
        let meta = &store.get_doc(&self.properties.doc)?.meta;
        match id {
            "docPrimaryMode" => {
                let current = meta.default_mode;
                let mode = shell.state.theme;
                let options = [
                    ("page", t.page, DocMode::Page),
                    ("edgeless", t.edgeless, DocMode::Edgeless),
                ]
                .map(|(value, label, option)| {
                    let selected = current == option;
                    let editable = writable && !selected;
                    let control = if editable {
                        let (button, stop) = self.control_row(value);
                        let save = self.builtin_commit("docPrimaryMode");
                        activate(button.min_h(px(0.0)).p(px(0.0)), stop, move |_, app| {
                            save(value.to_owned(), app);
                        })
                    } else {
                        div().id(value)
                    };
                    PropertyRadioOption {
                        group: value.into(),
                        label,
                        selected,
                        editable,
                        control,
                    }
                });
                Some(property_radio_group(mode, options))
            }
            "journal" => {
                let date = meta.journal_date.clone();
                let today = shell.state.today_date.clone();
                let checked = date.is_some();
                let calendar = crate::i18n::shell_menu(&shell.state.display_language).calendar;
                let display_date = date.as_deref().map(|date| {
                    calendar
                        .format_date(date)
                        .unwrap_or_else(|| date.to_owned())
                });
                let palette = self.properties.palette;
                let check =
                    property_checkbox(checked, palette.accent, super::icon_secondary(palette));
                let mut value = div().flex().items_center().gap(px(4.0));
                if writable {
                    let (button, stop) = self.control_row(id);
                    let save = self.builtin_commit(id);
                    value = value.child(activate(
                        button.px(px(1.0)).child(check),
                        stop,
                        move |_, app| {
                            save(
                                if checked {
                                    String::new()
                                } else {
                                    today.clone()
                                },
                                app,
                            );
                        },
                    ));
                    if let Some((date, label)) = date.zip(display_date) {
                        let month = date_month(&date).unwrap_or_default();
                        value = value.child(
                            self.menu_trigger(
                                "journal.date",
                                &label,
                                icons::TODAY,
                                Menu::Journal(month),
                            )
                            .snapshot_text(label),
                        );
                    }
                } else {
                    value = value.child(check).children(display_date);
                }
                Some(value)
            }
            "template" => {
                let checked = store.doc_is_template(&self.properties.doc);
                let palette = self.properties.palette;
                let check =
                    property_checkbox(checked, palette.accent, super::icon_secondary(palette));
                Some(if writable {
                    let (button, stop) = self.control_row(id);
                    let save = self.builtin_commit(id);
                    div().child(activate(
                        button.px(px(1.0)).child(check),
                        stop,
                        move |_, app| {
                            save((!checked).to_string(), app);
                        },
                    ))
                } else {
                    div().child(check)
                })
            }
            _ => None,
        }
    }

    pub(super) fn builtin_commit(&self, key: &'static str) -> Commit {
        let shell = self.properties.shell.clone();
        let target = self.target.clone();
        let doc = self.properties.doc.clone();
        Rc::new(move |value, app| {
            shell.update(app, |shell, cx| {
                if target.is_readonly(shell) {
                    return false;
                }
                let store = &mut shell.state.store;
                let changed = match key {
                    "docPrimaryMode" => store.set_doc_default_mode(
                        &doc,
                        if value == "edgeless" {
                            DocMode::Edgeless
                        } else {
                            DocMode::Page
                        },
                    ),
                    "template" => store.set_doc_is_template(&doc, value == "true"),
                    "journal" => set_doc_journal_date(
                        store,
                        &doc,
                        (!value.is_empty()).then_some(value.as_str()),
                    ),
                    _ => false,
                };
                if changed {
                    shell.flush_persistence();
                    cx.notify();
                }
                changed
            })
        })
    }
}
