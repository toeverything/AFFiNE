use affine_i18n::Key;
use ui::{
    App, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::icons;

use super::{PaneLocation, TrashPrompt};
use crate::{
    DesktopPalette,
    motion::anchored_overlay::{OverlayPlacement, TriggerBounds},
    sidebar::popover::{measure_trigger, menu_popover},
    sidebar_tree::nav_row,
    widgets::menu_item::{MenuRowStyle, menu_divider, menu_row},
    workbench::DesktopShellView,
};

const REMOVE_MARK_ICON: icons::IconDef = icons::CALENDAR_XMARK;

pub(super) fn conflict_menu(
    (id, date): (&str, &str),
    (shell, location): (&Entity<DesktopShellView>, &PaneLocation),
    prompt: &Entity<TrashPrompt>,
    palette: DesktopPalette,
    window: &mut Window,
    app: &mut App,
) -> impl IntoElement + use<> {
    let view = shell.read(app);
    let locale = view.state.locale();
    let theme = view.state.theme;
    let writable = view.can_edit_doc(id);
    let menu = window.use_keyed_state(location.tab_key("journal-conflict-menu"), app, |_, _| {
        None::<(FocusHandle, String, String)>
    });
    let bounds = TriggerBounds::default();
    let button_menu = menu.clone();
    let (open_date, open_id) = (date.to_owned(), id.to_owned());
    let trigger = div()
        .id(("journal-conflict-edit", ui::hash(&id)))
        .snapshot(
            ui::snap_id!("desktop.inspector.journal.conflict.edit.{id}"),
            None,
        )
        .size(px(24.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_color))
        .relative()
        .child(measure_trigger(bounds.clone()))
        .child(
            svg()
                .data(icons::EDIT.svg.as_bytes())
                .size(px(16.0))
                .text_color(palette.text_secondary),
        )
        .on_click(move |_, window, app| {
            app.stop_propagation();
            button_menu.update(app, |focus, cx| {
                let same = focus
                    .take()
                    .is_some_and(|(_, date, id)| date == open_date && id == open_id);
                if !same {
                    let handle = cx.focus_handle();
                    window.focus(&handle, cx);
                    *focus = Some((handle, open_date.clone(), open_id.clone()));
                }
                cx.notify();
            });
        });
    let popover = menu
        .read(app)
        .clone()
        .filter(|(_, open_date, open_id)| open_date == date && open_id == id)
        .map(|(focus, conflict_date, _)| {
            let panel_id = "desktop.inspector.journal.conflict.menu";
            let mut panel = div()
                .id("journal-conflict-menu")
                .snapshot(
                    ui::snap_id!("desktop.inspector.journal.conflict.menu"),
                    None,
                )
                .w(px(237.0))
                .p(px(4.0))
                .rounded(px(8.0))
                .bg(palette.bg_elevated)
                .shadow(crate::theme_shadow(theme, "--affine-popover-shadow"))
                .flex()
                .flex_col();
            for (trash, kind, label, icon, snapshot) in [
                (
                    false,
                    "remove_mark",
                    Key::ShellJournalRemoveJournal.t(locale),
                    REMOVE_MARK_ICON,
                    ui::snap_id!("desktop.inspector.journal.conflict.remove_mark.{id}"),
                ),
                (
                    true,
                    "trash",
                    Key::ShellJournalTrash.t(locale),
                    icons::DELETE,
                    ui::snap_id!("desktop.inspector.journal.conflict.trash.{id}"),
                ),
            ] {
                let shell = shell.clone();
                let location = location.clone();
                let id = id.to_owned();
                let conflict_date = conflict_date.clone();
                let prompt = prompt.clone();
                let menu = menu.clone();
                if trash {
                    panel = panel.child(menu_divider(palette));
                }
                let row = if trash {
                    let style = MenuRowStyle::new(30.0, 6.0, 4.0, 8.0, 14.0, 20.0, palette)
                        .disabled_opacity(1.0);
                    menu_row(
                        kind,
                        "journal-conflict-trash",
                        label,
                        icon.svg.as_bytes(),
                        style,
                        writable,
                        true,
                        palette,
                    )
                } else {
                    nav_row(kind, icon.svg.as_bytes(), label, false, palette)
                };
                panel = panel.child(
                    row.snapshot(snapshot, Some(ui::snap_id!("{panel_id}")))
                        .snapshot_text(label)
                        .when(!writable, |row| row.opacity(0.55))
                        .when(writable, |row| {
                            row.on_click(move |_, window, app| {
                                app.stop_propagation();
                                menu.update(app, |focus, cx| {
                                    *focus = None;
                                    cx.notify();
                                });
                                if location.pane_index(shell.read(app)).is_none()
                                    || !shell.read(app).can_edit_doc(&id)
                                {
                                    return;
                                }
                                if trash {
                                    TrashPrompt::open(&prompt, vec![id.clone()], None, window, app);
                                } else {
                                    shell.update(app, |shell, cx| {
                                        shell.sync_editors(cx);
                                        if remove_mark(&mut shell.state.store, &id, &conflict_date)
                                        {
                                            shell.flush_persistence();
                                            cx.notify();
                                        }
                                    });
                                }
                            })
                        }),
                );
            }
            menu_popover(
                bounds,
                OverlayPlacement::End,
                panel,
                focus,
                move |_, app| {
                    menu.update(app, |focus, cx| {
                        *focus = None;
                        cx.notify();
                    });
                },
            )
            .gap(px(8.0))
        });
    trigger.children(popover)
}

fn remove_mark(store: &mut crate::DesktopDocStore, id: &str, conflict_date: &str) -> bool {
    let matches_date = |entry: &crate::doc_store::LiveDocEntry| {
        !entry.meta.trashed && entry.meta.journal_date.as_deref() == Some(conflict_date)
    };
    if !store.docs.get(id).is_some_and(matches_date)
        || !store
            .docs
            .iter()
            .any(|(other, entry)| other != id && matches_date(entry))
    {
        return false;
    }
    crate::workbench::page_header::set_doc_journal_date(store, id, None)
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::super::tests::TestShell;
    use crate::{DesktopAppState, DocInspectorTab, workbench::page_header::set_doc_journal_date};

    #[test]
    fn conflict_menu_remove_mark_uses_calendar_xmark_icon() {
        assert_eq!(super::REMOVE_MARK_ICON, ui_tokens::icons::CALENDAR_XMARK);
    }

    #[test]
    fn conflict_menu_changes_only_the_document_it_opened_for() {
        let today = "2026-12-04";
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, today);
        for id in ["doc-arch", "doc-sync"] {
            assert!(set_doc_journal_date(&mut state.store, id, Some(today)));
        }
        state.select_journal_date(today);
        state.inspector_tab = Some(DocInspectorTab::Journal);
        let ui = TestShell::open(state, 1280);
        let edit = |id| format!("desktop.inspector.journal.conflict.edit.{id}");
        let remove = |id| format!("desktop.inspector.journal.conflict.remove_mark.{id}");
        ui.click(&edit("doc-arch"));
        assert!(ui.frame().elements.contains_key(&remove("doc-arch")));
        ui.click(&edit("doc-arch"));
        assert!(!ui.frame().elements.contains_key(&remove("doc-arch")));
        ui.click(&edit("doc-sync"));
        let frame = ui.frame();
        assert!(!frame.elements.contains_key(&remove("doc-arch")));
        assert!(frame.elements.contains_key(&remove("doc-sync")));
        ui.click(&remove("doc-sync"));
        ui.state(|state| {
            let date = |id| {
                state
                    .store
                    .get_doc(id)
                    .unwrap()
                    .meta
                    .journal_date
                    .as_deref()
            };
            assert_eq!(date("doc-arch"), Some(today));
            assert_eq!(date("doc-sync"), None);
        });
    }
}
