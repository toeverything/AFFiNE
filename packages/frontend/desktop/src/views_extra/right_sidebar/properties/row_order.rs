use std::rc::Rc;

use affine_client::WorkspaceSession;
use affine_i18n::Key;
use affine_store::{directory::DocMode, workspace_db::DocCustomPropertyInfoRow};
use ui::{AnyElement, Div, InteractiveElement, ParentElement, Styled, div, px};
use ui_i18n::Locale;
use ui_tokens::icons;

use crate::{
    doc_store::{DesktopDocStore, PageWidth, SYSTEM_PROPERTIES},
    workbench::{
        DesktopShellView,
        page_header::property_cells::{
            LastEditor, PropertyRadioOption, property_checkbox, property_radio_group,
            set_doc_journal_date,
        },
    },
};

use super::{
    custom_rows::{Menu, Panel, Row, activate, date_month},
    property_input::Commit,
};

#[derive(Clone, Copy)]
pub(super) struct MetadataRow<'a> {
    pub(super) id: &'a str,
    pub(super) kind: &'static str,
    pub(super) label: &'a str,
    pub(super) definition: Option<&'a DocCustomPropertyInfoRow>,
    index: &'a str,
    hidden: bool,
}

pub(super) enum RenderedRow<'a> {
    Metadata(MetadataRow<'a>, Option<Box<Div>>),
    Custom(&'a str, &'a str, AnyElement),
}

#[derive(Clone, Copy)]
pub(super) enum OrderedRow<'a> {
    Metadata(MetadataRow<'a>),
    Custom(Row<'a>),
}

impl OrderedRow<'_> {
    fn key(&self) -> (&str, &str) {
        match self {
            Self::Metadata(row) => {
                WorkspaceSession::workspace_property_order_key(Some(row.index), row.id)
            }
            Self::Custom(row) => WorkspaceSession::workspace_property_order_key(
                row.info.index.as_deref(),
                &row.info.id,
            ),
        }
    }

    pub(super) fn hidden(self) -> bool {
        match self {
            Self::Metadata(row) => row.hidden,
            Self::Custom(row) => row.hidden(),
        }
    }
}

pub(super) fn metadata_rows<'a>(
    definitions: &'a [(DocCustomPropertyInfoRow, String)],
    store: &DesktopDocStore,
    doc: &str,
    has_created: bool,
    locale: Locale,
) -> Vec<MetadataRow<'a>> {
    let Some(entry) = store.get_doc(doc) else {
        return Vec::new();
    };
    let meta = &entry.meta;
    let stored = definitions
        .iter()
        .filter(|(row, _)| row.is_deleted != Some(true))
        .map(|(row, _)| {
            (
                row.id.as_str(),
                row.property_type.as_str(),
                row.name.as_deref(),
                row.index.as_deref().unwrap_or_default(),
                row.show.as_deref(),
                Some(row),
            )
        });
    let defaults = SYSTEM_PROPERTIES
        .into_iter()
        .filter(|(id, _, _)| definitions.iter().all(|(row, _)| row.id != *id))
        .map(|(id, index, show)| (id, id, None, index, Some(show), None));
    stored
        .chain(defaults)
        .filter_map(|(id, kind, name, index, show, definition)| {
            let kind = if kind == "updatedBy" {
                "updatedBy"
            } else {
                SYSTEM_PROPERTIES.iter().find(|(key, _, _)| *key == kind)?.0
            };
            let (label, populated) = match kind {
                "tags" => (
                    Key::DocPageHeaderTags.t(locale),
                    !store.views().defined_doc_tags(&meta.tags).is_empty(),
                ),
                "docPrimaryMode" => (Key::DocPageHeaderDocMode.t(locale), true),
                "journal" => (
                    Key::DocPageHeaderJournal.t(locale),
                    meta.journal_date.is_some(),
                ),
                "template" => (Key::DocPageHeaderTemplate.t(locale), true),
                "updatedBy" => (
                    Key::SettingsWorkspacePropertyKindsLastEditedBy.t(locale),
                    true,
                ),
                "createdAt" => (Key::DocPageHeaderCreated.t(locale), has_created),
                "updatedAt" => (
                    Key::DocPageHeaderUpdated.t(locale),
                    meta.updated_date_ms
                        .and_then(super::normalize_timestamp)
                        .is_some(),
                ),
                "pageWidth" => (
                    Key::DocPageHeaderPageWidth.t(locale),
                    meta.page_width.is_some(),
                ),
                "createdBy" => (
                    DesktopShellView::workspace_property_name(locale, kind)?,
                    store.doc_author_label(doc, locale).is_some(),
                ),
                "edgelessTheme" => (
                    DesktopShellView::workspace_property_name(locale, kind)?,
                    true,
                ),
                _ => return None,
            };
            Some(MetadataRow {
                id,
                kind,
                index,
                label: name.filter(|name| !name.is_empty()).unwrap_or(label),
                definition,
                hidden: show == Some("always-hide")
                    || show == Some("hide-when-empty") && !populated,
            })
        })
        .collect()
}

pub(super) fn merge<'a>(builtins: &[MetadataRow<'a>], custom: &[Row<'a>]) -> Vec<OrderedRow<'a>> {
    let mut rows = builtins
        .iter()
        .copied()
        .map(OrderedRow::Metadata)
        .chain(custom.iter().copied().map(OrderedRow::Custom))
        .collect::<Vec<_>>();
    affine_client::sort_slice_by(&mut rows, |a, b| a.key().cmp(&b.key()));
    rows
}

impl Panel<'_> {
    pub(super) fn metadata_value(
        &mut self,
        row: MetadataRow<'_>,
        writable: bool,
        locale: Locale,
    ) -> Option<Div> {
        let shell = self.properties.shell.read(self.app);
        let store = &shell.state.store;
        let meta = &store.get_doc(&self.properties.doc)?.meta;
        let MetadataRow { id, kind, .. } = row;
        match kind {
            "docPrimaryMode" => {
                let options = [
                    ("page", Key::DocPageHeaderPage.t(locale)),
                    ("edgeless", Key::DocPageHeaderEdgeless.t(locale)),
                ];
                Some(self.metadata_radio(row, meta.default_mode.as_str(), options, writable))
            }
            "pageWidth" if id != kind => {
                let current = if shell.state.effective_page_full_width(&self.properties.doc) {
                    "fullWidth"
                } else {
                    "standard"
                };
                let options = [
                    ("standard", Key::DocPageHeaderStandardWidth.t(locale)),
                    ("fullWidth", Key::DocPageHeaderFullWidth.t(locale)),
                ];
                Some(self.metadata_radio(row, current, options, writable))
            }
            "edgelessTheme" => {
                let current = store.doc_edgeless_color_theme(&self.properties.doc);
                Some(self.metadata_radio(
                    row,
                    current.as_deref().unwrap_or("system"),
                    DesktopShellView::edgeless_theme_options(locale),
                    writable,
                ))
            }
            "journal" => {
                let date = meta.journal_date.clone();
                let today = shell.state.today_date.clone();
                let checked = date.is_some();
                let display_date = date.as_deref().map(|date| {
                    crate::locale_format::calendar_date(locale, date)
                        .unwrap_or_else(|| date.to_owned())
                });
                let palette = self.properties.palette;
                let check =
                    property_checkbox(checked, palette.accent, super::icon_secondary(palette));
                let mut value = div().flex().items_center().gap(px(4.0));
                if writable {
                    let (button, stop) = self.control_row(id);
                    let save = self.metadata_commit(kind);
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
                                &format!("{id}.date"),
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
            "updatedBy" => {
                let editor = LastEditor::read(store, &self.properties.doc);
                let prefix = self.properties.location.snapshot_prefix();
                Some(
                    editor
                        .render(locale, self.properties.palette)
                        .snapshot(
                            ui::snap_id!("{prefix}.value.{id}"),
                            Some(ui::snap_id!(
                                "{}",
                                self.properties.location.parent_snapshot()
                            )),
                        )
                        .snapshot_text(editor.label(locale).to_owned()),
                )
            }
            "template" => {
                let checked = store.doc_is_template(&self.properties.doc);
                let palette = self.properties.palette;
                let check =
                    property_checkbox(checked, palette.accent, super::icon_secondary(palette));
                Some(if writable {
                    let (button, stop) = self.control_row(id);
                    let save = self.metadata_commit(kind);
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

    fn metadata_radio<const N: usize>(
        &mut self,
        row: MetadataRow<'_>,
        current: &str,
        options: [(&'static str, &'static str); N],
        writable: bool,
    ) -> Div {
        let theme = self.properties.shell.read(self.app).state.theme;
        let prefix = self.properties.location.snapshot_prefix();
        super::row_layout::radio_value(property_radio_group(
            theme,
            options.map(|(value, label)| {
                let key = if row.id == "docPrimaryMode" {
                    value.to_owned()
                } else {
                    format!("{}.{value}", row.id)
                };
                let selected = current == value;
                let editable = writable && !selected;
                let control = if editable {
                    let (button, stop) = self.control_row(&key);
                    let save = self.metadata_commit(row.kind);
                    activate(button.min_h(px(0.0)).p(px(0.0)), stop, move |_, app| {
                        save(value.to_owned(), app);
                    })
                } else {
                    div()
                        .id(ui::SharedString::from(key.clone()))
                        .snapshot(ui::snap_id!("{prefix}.custom.{key}"), None)
                };
                PropertyRadioOption {
                    group: key.into(),
                    label,
                    selected,
                    editable,
                    control,
                }
            }),
        ))
    }

    pub(super) fn metadata_commit(&self, key: &'static str) -> Commit {
        let shell = self.properties.shell.clone();
        let target = self.target.clone();
        let doc = self.properties.doc.clone();
        Rc::new(move |value, app| {
            shell.update(app, |shell, cx| {
                if target.is_readonly(shell) {
                    return false;
                }
                let store = &mut shell.state.store;
                let mut changed_mode = None;
                let changed = match key {
                    "docPrimaryMode" => {
                        let mode = if value == "edgeless" {
                            DocMode::Edgeless
                        } else {
                            DocMode::Page
                        };
                        let ok = store.set_doc_default_mode(&doc, mode);
                        if ok {
                            changed_mode = Some(mode);
                        }
                        ok
                    }
                    "pageWidth" => store.set_doc_page_width(
                        &doc,
                        if value == "fullWidth" {
                            PageWidth::Full
                        } else {
                            PageWidth::Standard
                        },
                    ),
                    "edgelessTheme" => store.set_doc_edgeless_color_theme(&doc, &value),
                    "template" => store.set_doc_is_template(&doc, value == "true"),
                    "journal" => set_doc_journal_date(
                        store,
                        &doc,
                        (!value.is_empty()).then_some(value.as_str()),
                    ),
                    _ => false,
                };
                if let Some(mode) = changed_mode {
                    shell.notify_default_mode_changed(mode, cx);
                }
                if changed {
                    shell.flush_persistence();
                    cx.notify();
                }
                changed
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::metadata_rows;
    use crate::doc_store::DesktopDocStore;
    use ui_i18n::Locale;

    #[test]
    fn hide_when_empty_tags_row_hides_when_doc_has_only_undefined_tag_ids() {
        const DOC: &str = "doc-arch";
        let mut store = DesktopDocStore::seed_showcase("2026-12-10");
        assert!(store.edit_workspace_custom_property("tags", None, Some("hide-when-empty"), false));
        store.docs.get_mut(DOC).expect("doc").meta.tags = vec!["ZMUt3P1UEZ".into()];
        store.touch_meta();
        let definitions = store.custom_property_rows(DOC);
        let row = metadata_rows(&definitions, &store, DOC, true, Locale::En)
            .into_iter()
            .find(|row| row.id == "tags")
            .expect("tags row");
        assert!(row.hidden);

        store.docs.get_mut(DOC).expect("doc").meta.tags = vec!["ZMUt3P1UEZ".into(), "rust".into()];
        store.touch_meta();
        let definitions = store.custom_property_rows(DOC);
        let row = metadata_rows(&definitions, &store, DOC, true, Locale::En)
            .into_iter()
            .find(|row| row.id == "tags")
            .expect("tags row");
        assert!(!row.hidden);
    }

    #[test]
    fn hide_when_empty_updated_at_row_hides_until_real_edit() {
        const DOC: &str = "doc-arch";
        let mut store = DesktopDocStore::seed_showcase("2026-12-10");
        assert!(store.edit_workspace_custom_property(
            "updatedAt",
            None,
            Some("hide-when-empty"),
            false,
        ));
        store.docs.get_mut(DOC).expect("doc").meta.updated_date_ms = None;
        store.touch_meta();
        let definitions = store.custom_property_rows(DOC);
        let row = metadata_rows(&definitions, &store, DOC, true, Locale::En)
            .into_iter()
            .find(|row| row.id == "updatedAt")
            .expect("updatedAt row");
        assert!(row.hidden);

        assert!(store.rename_doc(DOC, "Edited Doc", 1_765_350_000_000));
        let definitions = store.custom_property_rows(DOC);
        let row = metadata_rows(&definitions, &store, DOC, true, Locale::En)
            .into_iter()
            .find(|row| row.id == "updatedAt")
            .expect("updatedAt row");
        assert!(!row.hidden);
    }
}
