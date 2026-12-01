//! The `link` cell of a database backlink row, as `0.27.5` `LinkCell` shows it: a link that
//! opens its URL or document, and a field to edit it.

use std::rc::Rc;

use affine_i18n::Key;
use blocksuite_playground_doc::{
    read::{DatabaseCellValue, DatabaseColumn},
    schema::DatabaseCellSpec,
};
use ui::{
    InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px,
};
use ui_tokens::icons;

use super::{Panel, PropertiesLocation, activate};
use crate::{
    DesktopFlexExt,
    doc_store::{DatabaseBacklink, DatabaseCellEdit},
};

impl Panel<'_> {
    pub(super) fn link(
        &mut self,
        row: &DatabaseBacklink,
        column: &DatabaseColumn,
        value: &DatabaseCellValue,
        key: &str,
    ) -> ui::AnyElement {
        let palette = self.properties.palette;
        let url = value.as_str().unwrap_or_default().trim().to_owned();
        let edit = self
            .sections
            .read(self.app)
            .editing
            .as_ref()
            .filter(|(editing, _)| self.writable && editing == key)
            .map(|(_, seen)| *seen);
        if let Some(seen) = edit {
            let sections = self.sections.clone();
            let save = self.commit(row, &column.id, |text| {
                Some(DatabaseCellEdit::Value(DatabaseCellSpec::Text(
                    text.trim().to_owned(),
                )))
            });
            let close = Rc::new(move |text: String, app: &mut ui::App| {
                let saved = save(text, app);
                sections.update(app, |state, cx| {
                    state.editing = None;
                    cx.notify();
                });
                saved
            });
            let empty = Key::DocPageHeaderEmpty.t(self.locale());
            let field = self.input(&format!("{key}.value"), &url, empty, close, false);
            let handle = field.read(self.app).focus_stop().handle;
            let focused = handle.is_focused(self.window);
            if seen && !focused {
                // The field lost focus: leave edit mode, as the `0.27.5` field does on blur.
                self.stops.pop();
                self.sections
                    .update(self.app, |state, _| state.editing = None);
            } else {
                if focused {
                    self.sections.update(self.app, |state, _| {
                        if let Some((_, seen)) = state.editing.as_mut() {
                            *seen = true;
                        }
                    });
                } else {
                    self.window
                        .defer(self.app, move |window, app| handle.focus(window, app));
                }
                return field.into_any_element();
            }
        }
        let prefix = self.properties.location.snapshot_prefix();
        let parent = Some(ui::snap_id!(
            "{}",
            self.properties.location.parent_snapshot()
        ));
        let mut cell = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .min_h(px(30.0))
            .px(px(6.0));
        if url.is_empty() {
            let empty = Key::DocPageHeaderEmpty.t(self.locale());
            cell = cell.child(div().flex_1().text_color(palette.text_muted).child(empty));
        } else {
            let label = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))
                .unwrap_or(&url)
                .to_owned();
            let shell = self.properties.shell.clone();
            let workspace = self.properties.workspace.clone();
            let in_dialog = matches!(
                self.properties.location,
                PropertiesLocation::PageInformation(_)
            );
            let target = url.clone();
            cell = cell.child(
                div()
                    .id(self
                        .properties
                        .database_key(self.target, &format!("{key}.open")))
                    .snapshot(ui::snap_id!("{prefix}.database.{key}.open"), parent)
                    .snapshot_text(label.clone())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(palette.accent)
                    .cursor_pointer()
                    .child(label)
                    .on_click(move |_, window, app| {
                        shell.update(app, |shell, cx| {
                            if shell.state.store.active_workspace().id != workspace {
                                return;
                            }
                            shell.navigate_from_doc_info(
                                in_dialog,
                                false,
                                window,
                                cx,
                                |shell, cx| {
                                    shell.open_cell_link(&target, cx);
                                },
                            );
                        });
                    }),
            );
        }
        if self.writable {
            let sections = self.sections.clone();
            let edit_key = key.to_owned();
            let (control, stop) = self.control(&format!("{key}.edit"), Some(icons::EDIT));
            cell = cell.child(activate(control.px(px(4.0)), stop, move |_, app| {
                sections.update(app, |state, cx| {
                    state.editing = Some((edit_key.clone(), false));
                    cx.notify();
                });
            }));
        }
        cell.into_any_element()
    }
}
