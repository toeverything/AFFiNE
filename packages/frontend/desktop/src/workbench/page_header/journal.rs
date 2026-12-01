//! The Journal checkbox, date, and duplicate entry in the page properties table.

use std::{cell::RefCell, rc::Rc};

use affine_i18n::Key;
use affine_store::workspace_db::{DocCustomPropertyInfoRow, WorkspaceDbTableName};
use ui::{
    AnyElement, App, Context, Div, EntityId, Hsla, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, Stateful, StatefulInteractiveElement, Styled, WeakEntity, Window,
    canvas, div, px,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use crate::{
    DesktopFlexExt, DesktopPalette, DocInspectorTab,
    doc_store::DesktopDocStore,
    locale_format::calendar_date,
    motion::anchored_overlay::{AnchoredOverlay, OverlayPlacement, TriggerBounds},
    split_view::{DocViewMode, PaneId, PaneState},
    views_extra::{duplicate_tag, render_page_header_journal_calendar},
    workbench::DesktopShellView,
};

use super::{
    HeaderTarget, PageHeaderOverlay, PageHeaderOverlayKind,
    properties_table::Table,
    property_cells::{property_checkbox, set_doc_journal_date},
};

pub(super) fn has_conflict(store: &DesktopDocStore, date: &str) -> bool {
    // The workspace view sorts its non-trashed journals by date, newest first.
    let views = store.views();
    let journal_date = |id: &String| {
        store
            .get_doc(id)
            .and_then(|e| e.meta.journal_date.as_deref())
    };
    let start = views
        .journals
        .partition_point(|id| journal_date(id) > Some(date));
    views.journals.get(start + 1).and_then(journal_date) == Some(date)
}

impl HeaderTarget {
    pub(super) fn journal_pane<'a>(
        &self,
        shell: &'a DesktopShellView,
        workspace: &str,
        window: &Window,
        cx: &App,
    ) -> Option<&'a PaneState> {
        let pane = shell.state.split.active();
        (shell.state.store.active_workspace().id == workspace
            && !shell.workbench_input_blocked(window, cx)
            && pane.id == self.pane_id
            && pane.active_tab().id == self.tab_id
            && pane.active_route().doc_id() == Some(self.doc_id.as_str())
            && pane.active_mode() == DocViewMode::Page)
            .then_some(pane)
    }
}

#[derive(Clone)]
pub(super) struct JournalPickerTarget {
    row: SharedString,
    visit: u64,
    bounds: TriggerBounds,
}

impl JournalPickerTarget {
    pub(super) fn is_current(&self, overlay: &PageHeaderOverlay, shell: &DesktopShellView) -> bool {
        let pane = shell.state.split.active();
        let store = &shell.state.store;
        pane.id == overlay.pane_id
            && pane.active_mode() == DocViewMode::Page
            && pane
                .history
                .current()
                .is_some_and(|entry| entry.seq == self.visit)
            && !shell.has_open_shell_overlay()
            && store
                .get_doc(&overlay.doc_id)
                .is_some_and(|entry| entry.meta.journal_date.is_some())
            && self.bounds.get().is_some()
            && shell.journal_row_visible(
                (overlay.pane_id, overlay.tab_id),
                &overlay.doc_id,
                &self.row,
                true,
            )
    }
}

impl Table<'_> {
    pub(super) fn journal_value(
        &self,
        cell: Stateful<Div>,
        row: SharedString,
        date: Option<SharedString>,
        conflict: bool,
    ) -> Stateful<Div> {
        cell.child(ui::ViewElement::new(JournalValue {
            target: self.target.clone(),
            shell: self.shell.clone(),
            workspace: self.snapshot.workspace.clone(),
            theme: self.snapshot.theme,
            locale: self.locale,
            icon_primary: self.icon_primary,
            row,
            date,
            conflict,
        }))
    }
}

struct JournalValue {
    target: HeaderTarget,
    shell: WeakEntity<DesktopShellView>,
    workspace: String,
    theme: ThemeMode,
    locale: Locale,
    icon_primary: Hsla,
    row: SharedString,
    date: Option<SharedString>,
    conflict: bool,
}

#[derive(Default)]
struct JournalValueState {
    last_date: RefCell<Option<SharedString>>,
    anchor: TriggerBounds,
}

impl RenderOnce for JournalValue {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let Self {
            target,
            shell,
            workspace,
            theme,
            locale,
            icon_primary,
            row,
            date,
            conflict,
        } = self;
        let palette = target.palette;
        let checked = date.is_some();
        let value_state = window.use_keyed_state(
            ui::ElementId::NamedInteger(
                "page_header.journal.state".into(),
                ui::hash(&(&workspace, target.pane_id, target.tab_id, &target.doc_id)),
            ),
            app,
            |_, _| JournalValueState::default(),
        );
        let anchor = value_state.read(app).anchor.clone();
        if let Some(date) = &date {
            value_state.read(app).last_date.replace(Some(date.clone()));
        }
        let snapshot = |part| target.snapshot_prop_part(&row, part);
        let mut check = div()
            .id(target.element_id("page_header.journal.checkbox"))
            .snapshot(
                snapshot("checkbox"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .flex()
            .flex_shrink(0.0)
            .size(px(24.0))
            .my(px(-1.0))
            .items_center()
            .justify_center()
            .child(property_checkbox(checked, palette.accent, icon_primary));
        if !target.readonly {
            let target = target.clone();
            let row = row.clone();
            let workspace = workspace.clone();
            let shell = shell.clone();
            check = check.cursor_pointer().on_click(move |_, window, app| {
                let _ = shell.update(app, |this, cx| {
                    let pane = (target.pane_id, target.tab_id);
                    if target.journal_pane(this, &workspace, window, cx).is_none()
                        || this.is_pane_readonly(pane.0, pane.1, &target.doc_id)
                        || !this.journal_row_visible(pane, &target.doc_id, &row, checked)
                    {
                        return;
                    }
                    let Some(entry) = this.state.store.get_doc(&target.doc_id) else {
                        return;
                    };
                    let date = entry.meta.journal_date.as_deref();
                    if date.is_some() != checked {
                        return;
                    }
                    let last_date = &value_state.read(cx).last_date;
                    if let Some(date) = date {
                        last_date.replace(Some(date.to_owned().into()));
                    }
                    let next = (!checked).then(|| {
                        last_date
                            .borrow()
                            .clone()
                            .unwrap_or_else(|| this.state.today_date.clone().into())
                    });
                    this.write_page_header_journal(&target.doc_id, next.as_deref(), cx);
                });
            });
        }
        let root = div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(2.0))
            .child(check);
        let Some(date) = date else {
            return root;
        };
        let label = calendar_date(locale, &date).unwrap_or_else(|| date.to_string());
        let mut date_button = div()
            .id(target.element_id("page_header.journal.date"))
            .snapshot(snapshot("date"), Some(ui::snap_id!("desktop.workbench")))
            .snapshot_text(label.clone())
            .relative()
            .flex()
            .items_center()
            .flex_shrink(0.0)
            .h(px(22.0))
            .px(px(4.0))
            .rounded(px(4.0))
            .child(label);
        if !target.readonly {
            let target = target.clone();
            let row = row.clone();
            let workspace = workspace.clone();
            let shell = shell.clone();
            let probe = anchor.clone();
            date_button = date_button
                .cursor_pointer()
                .hover(move |style| style.bg(palette.hover_overlay))
                .child(
                    canvas(
                        move |bounds, window, _| {
                            let mut visible = window.content_mask().bounds.intersect(&bounds);
                            let shown =
                                visible.size.width > px(0.0) && visible.size.height > px(0.0);
                            visible.origin.x -= px(30.0);
                            probe.set(shown.then_some(visible));
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .on_click(move |_, window, app| {
                    let _ = shell.update(app, |this, cx| {
                        let Some(visit) = target
                            .journal_pane(this, &workspace, window, cx)
                            .and_then(|pane| pane.history.current())
                            .map(|entry| entry.seq)
                        else {
                            return;
                        };
                        let Some(bounds) = anchor.get() else { return };
                        let overlay = PageHeaderOverlay::new(
                            PageHeaderOverlayKind::JournalDate(JournalPickerTarget {
                                row: row.clone(),
                                visit,
                                bounds: anchor.clone(),
                            }),
                            workspace.clone(),
                            target.pane_id,
                            target.tab_id,
                            target.doc_id.clone(),
                            (bounds.left().into(), bounds.bottom().into()),
                            this.new_page_header_search(cx),
                        );
                        this.open_page_header_overlay(overlay, window, cx);
                    });
                });
        }
        let root = root.child(date_button);
        if !conflict {
            return root;
        }
        let label = Key::ShellJournalDuplicated.t(locale);
        root.child(
            div()
                .id(target.element_id("page_header.journal.duplicate"))
                .snapshot(
                    snapshot("duplicate"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .snapshot_text(label)
                .flex_shrink(0.0)
                .cursor_pointer()
                .child(duplicate_tag(theme, label))
                .on_click(move |_, window, app| {
                    let _ = shell.update(app, |this, cx| {
                        if target.journal_pane(this, &workspace, window, cx).is_some()
                            && this.journal_row_visible(
                                (target.pane_id, target.tab_id),
                                &target.doc_id,
                                &row,
                                true,
                            )
                            && this
                                .state
                                .store
                                .get_doc(&target.doc_id)
                                .is_some_and(|entry| {
                                    entry.meta.journal_date.as_deref() == Some(date.as_ref())
                                })
                            && has_conflict(&this.state.store, &date)
                        {
                            this.state.inspector_tab = Some(DocInspectorTab::Journal);
                            cx.notify();
                        }
                    });
                }),
        )
    }
}

impl DesktopShellView {
    fn journal_row_visible(
        &self,
        pane: (PaneId, u64),
        doc: &str,
        row: &str,
        checked: bool,
    ) -> bool {
        let Some(table) = self.properties_table(pane.0, pane.1, doc) else {
            return false;
        };
        if !self.state.editor_settings.display_doc_info || table.section_collapsed {
            return false;
        }
        self.state
            .store
            .try_read_connected_property_db(|db| {
                let definition = db
                    .db_table(WorkspaceDbTableName::DocCustomPropertyInfo)
                    .and_then(|table| {
                        table
                            .get_row::<DocCustomPropertyInfoRow>(row)
                            .ok()
                            .flatten()
                    });
                match definition {
                    Some(def) => {
                        def.property_type == "journal"
                            && def.is_deleted != Some(true)
                            && (table.show_hidden
                                || match def.show.as_deref() {
                                    Some("always-hide") => false,
                                    Some("hide-when-empty") => checked,
                                    _ => true,
                                })
                    }
                    None => row == "journal" && table.show_hidden,
                }
            })
            .unwrap_or(false)
    }

    pub(super) fn has_journal_date_overlay(&self, instance: EntityId) -> bool {
        self.page_header_overlay
            .as_ref()
            .is_some_and(|overlay| overlay.instance_id() == instance)
    }

    fn write_page_header_journal(
        &mut self,
        doc: &str,
        date: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sync_editors(cx);
        let changed = set_doc_journal_date(&mut self.state.store, doc, date);
        if changed {
            self.flush_persistence();
            cx.notify();
        }
        changed
    }
}

pub(super) fn render_calendar(
    shell: &DesktopShellView,
    overlay: &PageHeaderOverlay,
    target: &JournalPickerTarget,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> Option<AnyElement> {
    let date = shell
        .state
        .store
        .get_doc(&overlay.doc_id)?
        .meta
        .journal_date
        .clone()?;
    let doc = overlay.doc_id.clone();
    let instance = overlay.instance_id();
    let shell_handle = cx.weak_entity();
    let expected = date.clone();
    let commit = Rc::new(move |value: String, app: &mut ui::App| {
        shell_handle
            .update(app, |this, cx| {
                if value == expected
                    || !this.page_header_overlay.as_ref().is_some_and(|overlay| {
                        overlay.instance_id() == instance && overlay.is_current(this)
                    })
                    || this
                        .state
                        .store
                        .get_doc(&doc)
                        .and_then(|e| e.meta.journal_date.as_deref())
                        != Some(expected.as_str())
                {
                    return false;
                }
                this.write_page_header_journal(&doc, Some(&value), cx)
            })
            .unwrap_or(false)
    });
    let focus = &shell.page_header_focus;
    target.bounds.set(None);
    let dismiss = cx.weak_entity();
    let missing = dismiss.clone();
    let key = dismiss.clone();
    let calendar = div()
        .id("page_header.journal.calendar")
        .track_focus(focus)
        .on_key_down(move |event, window, app| {
            if event.keystroke.key == "escape" {
                let _ = key.update(app, |this, cx| {
                    if this.has_journal_date_overlay(instance) {
                        this.close_page_header_overlay(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
            }
        })
        .child(render_page_header_journal_calendar(
            cx.entity(),
            overlay,
            focus.clone(),
            palette,
            date,
            commit,
        ));
    Some(
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("page_header.journal.dismiss")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_click(move |_, window, app| {
                        let _ = dismiss.update(app, |this, cx| {
                            if this.has_journal_date_overlay(instance) {
                                this.close_page_header_overlay(window, cx);
                            }
                        });
                    }),
            )
            .child(
                AnchoredOverlay::for_trigger(
                    target.bounds.clone(),
                    OverlayPlacement::Start,
                    calendar,
                )
                .gap(px(10.0))
                .priority(2)
                .on_missing_trigger(move |window, app| {
                    let shell = missing.clone();
                    window.defer(app, move |window, app| {
                        let _ = shell.update(app, |this, cx| {
                            if this.has_journal_date_overlay(instance) {
                                this.close_page_header_overlay(window, cx);
                            }
                        });
                    });
                }),
            )
            .into_any_element(),
    )
}
