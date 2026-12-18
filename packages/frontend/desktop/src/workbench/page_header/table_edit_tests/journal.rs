//! Journal date editing and calendar interaction tests for the page properties table.

use serde_json::json;
use ui::{point, px};

use super::{DOC, Shell, TODAY};
use crate::{DesktopRoute, workbench::page_header::set_doc_journal_date};

#[test]
fn journal_checkbox_pointer_release_before_modal_paints_keeps_date() {
    use ui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
    use ui_kit::DismissStack;

    const CHECKBOX: &str = "desktop.page_header.prop.journal.checkbox";
    let shell = Shell::open(|state| {
        assert!(set_doc_journal_date(&mut state.store, DOC, Some(TODAY)));
    });
    shell.open_table();
    let bounds = shell.bounds(CHECKBOX).expect("journal checkbox");
    let position = point(
        px(bounds.x + bounds.width * 0.5),
        px(bounds.y + bounds.height * 0.5),
    );
    shell
        .window
        .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
    shell.update(|view, window, cx| {
        view.open_search(window, cx);
        assert!(view.state.quick_search.open);
        assert!(!DismissStack::has_blocking_modal(window, cx));
    });
    shell
        .window
        .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));

    let date = || {
        shell.update(|view, _, _| {
            view.state
                .store
                .get_doc(DOC)
                .unwrap()
                .meta
                .journal_date
                .clone()
        })
    };
    assert_eq!(
        date().as_deref(),
        Some(TODAY),
        "the old checkbox must not write"
    );

    shell.frame();
    shell.key("escape");
    shell.click(CHECKBOX);
    assert_eq!(date(), None, "an unobstructed click clears the date");
}

#[test]
fn journal_picker_preserves_focus_handoff_and_escape_returns_focus() {
    const DATE: &str = "desktop.page_header.prop.journal.date";
    const CALENDAR: &str = "desktop.page_header.custom.menu.date";
    let mut fields = Vec::new();
    let shell = Shell::open(|state| {
        assert!(set_doc_journal_date(&mut state.store, DOC, Some(TODAY)));
        for name in ["First input", "Second input"] {
            let id = state
                .store
                .create_custom_property(DOC, name, "text")
                .unwrap();
            fields.push(format!("desktop.page_header.prop.{id}.input"));
        }
    });
    shell.open_table();
    let focus = || shell.update(|_, window, cx| window.focused(cx).unwrap());
    shell.click(&fields[1]);
    let second = focus();
    shell.click(&fields[0]);
    let first = focus();
    assert_ne!(first, second);
    shell.click(DATE);
    assert!(shell.bounds(CALENDAR).is_some());
    shell.update(|_, window, cx| window.focus(&second, cx));
    shell.frame();
    assert!(shell.bounds(CALENDAR).is_none());
    assert!(
        focus() == second,
        "the new input keeps focus after the calendar closes"
    );

    shell.click(DATE);
    assert!(shell.bounds(CALENDAR).is_some());
    shell.key("escape");
    assert!(shell.bounds(CALENDAR).is_none());
    assert!(
        focus() == second,
        "Escape returns focus to the original input"
    );
}

#[test]
fn journal_date_picker_only_writes_a_changed_day_and_checkbox_restores_it() {
    use std::sync::{Arc, Mutex};

    use affine_client::{HostKind, WorkspaceSession};
    use affine_store::workspace_db::{WORKSPACE_DB_TABLE_NAMES, WorkspaceDb, WorkspaceDbTableName};

    use crate::doc_store::SessionWriter;

    const CHECKBOX: &str = "desktop.page_header.prop.journal.checkbox";
    const DATE: &str = "desktop.page_header.prop.journal.date";
    const CALENDAR: &str = "desktop.page_header.custom.menu.date";
    const NEXT: &str = "2026-12-24";
    const TABLE: WorkspaceDbTableName = WorkspaceDbTableName::DocProperties;
    let mut persisted = None;
    let mut writer = None;
    let shell = Shell::open(|state| {
        assert!(set_doc_journal_date(&mut state.store, DOC, Some(TODAY)));
        let db = state.store.directory.db();
        let root = db.root().encode_update_v1().expect("workspace root");
        let frames: Vec<_> = WORKSPACE_DB_TABLE_NAMES
            .iter()
            .filter_map(|&table| {
                Some((
                    table,
                    db.db_table(table)?.encode_update_v1().expect("table"),
                ))
            })
            .collect();
        let tables: Vec<_> = frames
            .iter()
            .map(|(t, bytes)| (*t, bytes.as_slice()))
            .collect();
        persisted = Some(
            WorkspaceDb::from_root_update_v1(db.space_id(), db.user_id(), 24, &root, &tables)
                .expect("stored workspace"),
        );
        let workspace = db.space_id().to_owned();
        let db = WorkspaceDb::from_root_update_v1(&workspace, db.user_id(), 25, &root, &tables)
            .expect("writer database");
        let session = Arc::new(Mutex::new(
            WorkspaceSession::from_local_workspace_db(db, 25, HostKind::Native, 1)
                .expect("writer session"),
        ));
        state.store.bind_writer(SessionWriter::new(
            &workspace,
            session.clone(),
            Default::default(),
            1,
        ));
        writer = Some(session);
    });
    let writer = writer.expect("bound writer");
    let updates = || writer.lock().expect("writer lock").drain_persist_updates();
    let date = || {
        shell.update(|shell, _, _| {
            shell
                .state
                .store
                .get_doc(DOC)
                .unwrap()
                .meta
                .journal_date
                .clone()
        })
    };
    shell.open_table();
    assert!(updates().is_empty());
    for dismiss in ["escape", "outside", "focus", "same day"] {
        shell.click(DATE);
        assert!(
            shell.bounds(CALENDAR).is_some(),
            "{dismiss}: calendar opens"
        );
        assert_eq!(date().as_deref(), Some(TODAY));
        assert!(updates().is_empty(), "{dismiss}: opening writes nothing");
        match dismiss {
            "escape" => shell.key("escape"),
            "outside" => {
                shell.window.simulate_click(point(px(380.0), px(380.0)));
                shell.frame();
            }
            "focus" => {
                shell.update(|_, window, cx| window.blur(cx));
                shell.frame();
            }
            "same day" => {
                shell.click("desktop.page_header.custom.date.7");
                assert!(shell.bounds(CALENDAR).is_some());
                shell.key("escape");
            }
            _ => unreachable!(),
        }
        assert!(
            shell.bounds(CALENDAR).is_none(),
            "{dismiss}: calendar closes"
        );
        assert_eq!(date().as_deref(), Some(TODAY));
        assert!(updates().is_empty(), "{dismiss}: selection stays unchanged");
    }

    shell.click(DATE);
    shell.click("desktop.page_header.custom.date.24");
    assert_eq!(date().as_deref(), Some(NEXT));
    assert_eq!(
        shell.text(DATE),
        crate::locale_format::calendar_date(ui_i18n::Locale::En, NEXT),
    );
    assert!(shell.bounds("desktop.topbar.day.2026-12-24").is_some());
    assert!(shell.bounds("desktop.topbar.day.2026-12-07").is_none());
    let writes = updates();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].doc_id, TABLE.local_doc_id());
    let mut reopened = persisted.expect("cold workspace");
    reopened
        .load_db_table(TABLE, &writes[0].update)
        .expect("persisted journal update");
    let table = reopened.db_table(TABLE).unwrap();
    assert_eq!(table.get_raw_row(DOC).unwrap()["journal"], json!(NEXT));
    shell.key("escape");

    shell.update(|shell, _, cx| {
        let pane = shell.state.split.active();
        assert!(shell.toggle_pane_lock(pane.id, pane.active_tab().id, DOC));
        cx.notify();
    });
    for control in [DATE, CHECKBOX] {
        shell.frame();
        shell.click(control);
        assert!(shell.bounds(CALENDAR).is_none());
        assert_eq!(date().as_deref(), Some(NEXT));
        assert!(updates().is_empty());
    }
    shell.update(|shell, _, cx| {
        let pane = shell.state.split.active();
        assert!(!shell.toggle_pane_lock(pane.id, pane.active_tab().id, DOC));
        cx.notify();
    });
    shell.frame();
    shell.click(CHECKBOX);
    assert_eq!(date(), None);
    assert!(shell.bounds("desktop.topbar.journal_week").is_none());
    let writes = updates();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].doc_id, TABLE.local_doc_id());
    shell.click(CHECKBOX);
    assert_eq!(date().as_deref(), Some(NEXT));
    let writes = updates();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].doc_id, TABLE.local_doc_id());

    const EDITED_ELSEWHERE: &str = "2027-01-05";
    shell.click(DATE);
    shell.update(|shell, _, cx| {
        assert!(set_doc_journal_date(
            &mut shell.state.store,
            DOC,
            Some(EDITED_ELSEWHERE)
        ));
        cx.notify();
    });
    shell.frame();
    assert_eq!(
        shell.text(DATE),
        crate::locale_format::calendar_date(ui_i18n::Locale::En, EDITED_ELSEWHERE),
    );
    assert_eq!(updates().len(), 1);
    shell.click("desktop.page_header.custom.date.5");
    assert_eq!(date().as_deref(), Some(EDITED_ELSEWHERE));
    assert!(updates().is_empty());
    shell.key("escape");
    shell.click(CHECKBOX);
    shell.click(CHECKBOX);
    assert_eq!(date().as_deref(), Some(EDITED_ELSEWHERE));

    shell.click(CHECKBOX);
    shell.click("desktop.page_header.properties.section");
    assert!(shell.bounds(CHECKBOX).is_none());
    shell.click("desktop.page_header.properties.section");
    shell.click(CHECKBOX);
    assert_eq!(date().as_deref(), Some(TODAY));
}

#[test]
fn journal_calendar_follows_its_own_row_and_closes_without_an_anchor() {
    const DATE: &str = "desktop.page_header.prop.journal.date";
    const CALENDAR: &str = "desktop.page_header.custom.menu.date";
    for change in ["delete", "hide", "collapse", "scroll"] {
        let mut id = None;
        let shell = Shell::open(|state| {
            id = state
                .store
                .create_workspace_property_before("Second Journal", "journal");
            assert!(state.store.edit_workspace_custom_property(
                "journal",
                None,
                Some("always-show"),
                false
            ));
            assert!(set_doc_journal_date(&mut state.store, DOC, Some(TODAY)));
        });
        let id = id.unwrap();
        let second = format!("desktop.page_header.prop.{id}.date");
        shell.open_table();
        let primary = shell.bounds(DATE).expect("built-in journal date");
        let secondary = shell.bounds(&second).expect("additional journal date");
        assert_ne!(primary.y, secondary.y);
        shell.click(&second);
        let popup = shell.bounds(CALENDAR).expect("second row calendar");
        let aligned = |popup: ui::SnapshotRect, trigger: ui::SnapshotRect| {
            let below = trigger.y + trigger.height + 10.0;
            let above = trigger.y - popup.height - 10.0;
            (popup.y - below).abs() <= 1.0 || (popup.y - above).abs() <= 1.0
        };
        assert!(
            aligned(popup, secondary),
            "{change}: calendar follows the second row"
        );
        shell.update(|shell, _, cx| {
            let pane = shell.state.split.active();
            let (pane, tab) = (pane.id, pane.active_tab().id);
            let mut table = shell.properties_table(pane, tab, DOC).unwrap();
            match change {
                "delete" => assert!(
                    shell
                        .state
                        .store
                        .edit_workspace_custom_property(&id, None, None, true)
                ),
                "hide" => {
                    assert!(shell.state.store.edit_workspace_custom_property(
                        &id,
                        None,
                        Some("always-hide"),
                        false
                    ));
                    table.show_hidden = false;
                    shell.set_properties_table(pane, tab, DOC, Some(table));
                }
                "collapse" => {
                    table.section_collapsed = true;
                    shell.set_properties_table(pane, tab, DOC, Some(table));
                }
                "scroll" => {
                    let editor = shell.editor_host.pane_entity(pane).expect("editor");
                    assert!(editor.update(cx, |view, cx| view.scroll_to_block("p-sync", cx)));
                    return;
                }
                _ => unreachable!(),
            }
            cx.notify();
        });
        shell.frame();
        if change == "scroll" {
            assert_ne!(shell.bounds(&second), Some(secondary));
            if let Some(current) = shell.bounds(CALENDAR) {
                assert!(aligned(
                    current,
                    shell.bounds(&second).expect("live anchor")
                ));
            }
        } else {
            assert!(shell.bounds(&second).is_none(), "{change}");
            assert!(shell.bounds(CALENDAR).is_none(), "{change}");
            if change != "collapse" {
                assert!(shell.bounds(DATE).is_some(), "{change}: built-in row stays");
            }
        }
    }
}

#[test]
fn journal_duplicate_entry_uses_the_journal_sidebar_and_ignores_trashed_docs() {
    const PEER: &str = "doc-arch";
    const CONFLICT_DATE: &str = "2026-12-09";
    const DUPLICATE: &str = "desktop.page_header.prop.journal.duplicate";
    const CONFLICT: &str = "desktop.inspector.journal.conflict";
    let shell = Shell::open(|state| {
        for doc in [DOC, PEER] {
            assert!(set_doc_journal_date(
                &mut state.store,
                doc,
                Some(CONFLICT_DATE)
            ));
        }
        let trashed = state
            .store
            .docs
            .get_mut("doc-legacy-draft")
            .expect("trashed fixture");
        assert!(trashed.meta.trashed);
        trashed.meta.journal_date = Some(CONFLICT_DATE.into());
    });
    shell.open_table();
    shell.click(DUPLICATE);
    assert!(shell.bounds(CONFLICT).is_some());
    assert!(shell.bounds(&format!("{CONFLICT}.item.{PEER}")).is_some());
    shell.update(|shell, _, cx| {
        assert!(set_doc_journal_date(&mut shell.state.store, PEER, None));
        cx.notify();
    });
    shell.frame();
    assert!(shell.bounds(DUPLICATE).is_none());
    assert!(shell.bounds(CONFLICT).is_none());
}

#[test]
fn journal_picker_scope_expires_on_document_tab_pane_or_workspace_switch() {
    use crate::DocViewMode;

    const DATE: &str = "desktop.page_header.prop.journal.date";
    const CALENDAR: &str = "desktop.page_header.custom.menu.date";
    for target in ["document", "tab", "pane", "workspace"] {
        let shell = Shell::open(|state| {
            assert!(set_doc_journal_date(&mut state.store, DOC, Some(TODAY)));
        });
        if target == "pane" {
            shell.update(|shell, _, cx| {
                let scope = shell.state.current_scope();
                shell.state.split.open_in_split(
                    scope,
                    DesktopRoute::Doc("doc-arch".into()),
                    DocViewMode::Page,
                );
                cx.notify();
            });
            shell.frame();
        }
        shell.open_table();
        shell.click(DATE);
        assert!(shell.bounds(CALENDAR).is_some(), "{target}");
        shell.update(|shell, _, cx| {
            assert!(
                shell
                    .page_header_overlay
                    .as_ref()
                    .unwrap()
                    .is_current(shell)
            );
            match target {
                "document" => {
                    shell
                        .state
                        .navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
                    shell
                        .state
                        .navigate_active_pane(DesktopRoute::Doc(DOC.into()));
                }
                "tab" => {
                    let scope = shell.state.current_scope();
                    shell.state.split.active_mut().push_tab(
                        scope,
                        DesktopRoute::Doc(DOC.into()),
                        DocViewMode::Page,
                    );
                }
                "pane" => shell.state.split.focus_pane(1),
                "workspace" => {
                    let index = shell.state.store.append_local_workspace("Other".into());
                    shell.state.switch_workspace(index);
                }
                _ => unreachable!(),
            }
            assert!(
                !shell
                    .page_header_overlay
                    .as_ref()
                    .unwrap()
                    .is_current(shell)
            );
            cx.notify();
        });
        shell.frame();
        assert!(shell.bounds(CALENDAR).is_none(), "{target}");
    }
}
