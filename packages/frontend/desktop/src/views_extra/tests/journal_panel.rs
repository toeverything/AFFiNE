use std::{path::PathBuf, rc::Rc};

use affine_store::directory::DocMode;
use ui::{Modifiers, MouseButton};
use ui_tokens::ThemeMode;

use super::{DesktopAppState, DesktopRoute, Shell};
use crate::{sqlite_loader::SqliteLazyBacking, workbench::StoredWorkspaces};

const DAY_MS: i64 = 86_400_000;
/// Midnight UTC of 2026-12-01.
const DEC_1: i64 = 1_796_083_200_000;

fn at(day: i64) -> i64 {
    DEC_1 + (day - 1) * DAY_MS + 12 * 3_600_000
}

fn journal_shell(state: DesktopAppState) -> Shell {
    let app = Shell::with_state(1280, state);
    app.click("desktop.topbar.inspector_toggle");
    app.click("desktop.inspector.tab.journal");
    app
}

fn seeded() -> DesktopAppState {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.web_chrome = true;
    state.navigate_active_pane(DesktopRoute::AllDocs);
    state
}

#[test]
fn journal_calendar_dots_mark_journal_and_activity_dates_except_the_selected_one() {
    let mut state = seeded();
    state
        .store
        .create_doc("Third", DocMode::Page, Some("2026-12-03".into()), at(3));
    state.store.create_doc("Fifth", DocMode::Page, None, at(5));
    let sixth = state.store.create_doc("Sixth", DocMode::Page, None, 1_000);
    state.store.docs.get_mut(&sixth).unwrap().meta.journal_date = Some("2026-12-06".into());
    state.store.touch_meta();
    let app = journal_shell(state);
    // (date, journal dot, activity dot)
    for (date, journal, activity) in [
        ("2026-12-02", false, false),
        ("2026-12-03", true, true),
        ("2026-12-05", false, true),
        ("2026-12-06", true, false),
        ("2026-12-07", false, false),
    ] {
        for (kind, expected) in [("journal", journal), ("activity", activity)] {
            assert_eq!(
                app.contains(&format!("desktop.inspector.journal.dot.{kind}.{date}")),
                expected,
                "{kind} {date}"
            );
        }
    }
}

#[test]
fn journal_activity_tabs_list_created_and_updated_documents_and_open_them() {
    let mut state = seeded();
    let created = state.store.create_doc("Made", DocMode::Page, None, at(5));
    let edited = state
        .store
        .create_doc("Edited", DocMode::Edgeless, None, at(1));
    state
        .store
        .docs
        .get_mut(&edited)
        .unwrap()
        .meta
        .updated_at_ms = at(5) + 1;
    state.store.touch_meta();
    let app = journal_shell(state);
    app.click("desktop.inspector.journal.day.2026-12-05");
    let item = |id: &str| format!("desktop.inspector.journal.activity.{id}");
    // (tab, listed documents, documents left out)
    let tabs = [
        ("created", vec![&created], vec![&edited]),
        ("updated", vec![&created, &edited], vec![]),
    ];
    for (tab, listed, absent) in tabs {
        app.click(&format!("desktop.inspector.journal.tab.{tab}"));
        let rows: Vec<f32> = listed.iter().map(|id| app.bounds(&item(id)).y).collect();
        assert!(
            rows.windows(2).all(|pair| pair[0] < pair[1]),
            "{tab}: {rows:?}"
        );
        for id in absent {
            assert!(!app.contains(&item(id)), "{tab}");
        }
        assert!(!app.contains("desktop.inspector.journal.activity.empty"));
    }
    app.click("desktop.inspector.journal.day.2026-12-20");
    assert!(app.contains("desktop.inspector.journal.activity.empty"));

    app.click("desktop.inspector.journal.day.2026-12-05");
    app.click("desktop.inspector.journal.tab.created");
    let platform = Modifiers {
        platform: true,
        ..Modifiers::default()
    };
    // `Cmd/Ctrl+Click` and a middle click open a background tab.
    for (button, modifiers) in [
        (MouseButton::Left, platform),
        (MouseButton::Middle, Modifiers::default()),
    ] {
        let tabs_before = app.update(|shell, _, _| shell.state.split.panes[0].tabs.len());
        let route_before = app.route();
        app.press(&item(&created), button, modifiers);
        app.update(|shell, _, _| {
            let pane = &shell.state.split.panes[0];
            assert_eq!(pane.tabs.len(), tabs_before + 1, "{button:?}");
            assert_eq!(
                pane.tabs[tabs_before].route,
                DesktopRoute::Doc(created.clone())
            );
        });
        assert_eq!(app.route(), route_before, "{button:?}");
    }
    // `Cmd/Ctrl+Alt+Click` opens a split view.
    app.press(
        &item(&created),
        MouseButton::Left,
        Modifiers {
            alt: true,
            ..platform
        },
    );
    app.update(|shell, _, _| assert_eq!(shell.state.split.panes.len(), 2));
    assert_eq!(app.route(), DesktopRoute::Doc(created.clone()));
    app.update(|shell, _, cx| {
        shell.state.split.close_pane(1);
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        cx.notify();
    });
    app.window.request_frame();
    app.click("desktop.inspector.journal.day.2026-12-05");
    app.click(&item(&created));
    assert_eq!(app.route(), DesktopRoute::Doc(created));
}

#[test]
fn journal_conflict_block_lists_same_day_journals_and_trashes_only_after_confirmation() {
    for readonly in [false, true] {
        let mut state = seeded();
        let other = state.store.create_doc(
            "Second journal",
            DocMode::Page,
            Some("2026-12-02".into()),
            at(2),
        );
        if readonly {
            state.store.sqlite_backing = Some(SqliteLazyBacking::new(
                PathBuf::from("readonly.affine"),
                "ws-ro",
                0,
            ));
        }
        let app = journal_shell(state);
        assert!(app.contains("desktop.inspector.journal.conflict"));
        for id in ["doc-journal-today", other.as_str()] {
            assert!(app.contains(&format!("desktop.inspector.journal.conflict.item.{id}")));
        }
        let trash = format!("desktop.inspector.journal.conflict.trash.{other}");
        let edit = format!("desktop.inspector.journal.conflict.edit.{other}");
        app.click(&edit);
        let interactive =
            app.update(|_, window, _| window.frame_snapshot().elements[&trash].interactive);
        assert_eq!(interactive, !readonly);
        app.key("escape");
        assert!(!app.contains(&trash));
        app.click(&format!("desktop.inspector.journal.conflict.item.{other}"));
        assert_eq!(app.route(), DesktopRoute::Doc(other.clone()));
        if readonly {
            continue;
        }

        app.click("desktop.inspector.tab.journal");
        let before = app.root_update();
        app.click(&edit);
        app.click(&trash);
        assert!(app.contains("desktop.trash_prompt"));
        app.key("escape");
        assert!(!app.contains("desktop.trash_prompt"));
        assert_eq!(app.root_update(), before);
        app.click(&edit);
        app.click(&trash);
        app.click("desktop.trash_prompt.confirm");
        app.update(|shell, _, _| {
            assert!(shell.state.store.get_doc(&other).unwrap().meta.trashed);
            assert!(
                !shell
                    .state
                    .store
                    .get_doc("doc-journal-today")
                    .unwrap()
                    .meta
                    .trashed
            );
        });
        assert!(!app.contains("desktop.inspector.journal.conflict"));
    }
}

#[test]
fn showcase_journal_panel_counts_today_activity_and_preserves_doc_order() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
    let visible_ids: Vec<&str> = state
        .store
        .visible_docs()
        .iter()
        .map(|doc| doc.id.as_str())
        .collect();
    assert_eq!(
        visible_ids,
        ["doc-arch", "doc-journal-today", "doc-sync", "doc-board"]
    );
    state.web_chrome = true;
    state.navigate_active_pane(DesktopRoute::AllDocs);
    let app = journal_shell(state);
    for tab in ["created", "updated"] {
        app.click(&format!("desktop.inspector.journal.tab.{tab}"));
        assert!(
            !app.contains("desktop.inspector.journal.activity.empty"),
            "{tab} must not be empty for today"
        );
        for id in ["doc-arch", "doc-journal-today"] {
            assert!(
                app.contains(&format!("desktop.inspector.journal.activity.{id}")),
                "{tab} must list {id} on 2026-12-08"
            );
        }
    }
}

#[test]
fn wall_clock_new_doc_lands_in_today_journal_activity_and_sorts_first() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
    state.web_chrome = true;
    state.navigate_active_pane(DesktopRoute::AllDocs);
    let app = journal_shell(state);
    let dec8_ms = at(8) + 3_600_000;
    let created_id = app.update(|shell, _, cx| {
        shell.set_clock(Rc::new(move || dec8_ms), cx);
        let id = shell.state.create_new_doc(DocMode::Page);
        cx.notify();
        id
    });
    app.window.request_frame();
    app.update(|shell, _, _| {
        let doc = shell.state.store.get_doc(&created_id).unwrap();
        assert!(doc.meta.updated_at_ms >= dec8_ms);
        let root_page = shell
            .state
            .store
            .directory
            .db()
            .root()
            .get_page(&created_id)
            .expect("read root page")
            .expect("created page in root");
        assert!(root_page.create_date_ms >= dec8_ms);
        assert_eq!(shell.state.store.visible_docs()[0].id, created_id);
    });
    app.click("desktop.inspector.tab.journal");
    for tab in ["created", "updated"] {
        app.click(&format!("desktop.inspector.journal.tab.{tab}"));
        assert!(
            app.contains(&format!("desktop.inspector.journal.activity.{created_id}")),
            "{tab} must include newly created document on 2026-12-08"
        );
    }
}

#[test]
fn open_local_fixture_timestamps_preserve_logical_clock_and_normalized_sort_order() {
    let min_clock = crate::state::day_noon_utc_ms("2026-12-08") + 200_000;
    for now_ms in [123_i64, 1_000, 1_764_301_000] {
        let (mut state, _) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-08",
            now_ms,
        )
        .expect("open local showcase");
        assert!(
            state.logical_clock_ms >= min_clock,
            "now_ms={now_ms} regressed logical_clock_ms to {}",
            state.logical_clock_ms
        );
        let new_id = state.create_new_doc(DocMode::Page);
        assert_eq!(
            state.store.visible_docs()[0].id,
            new_id,
            "now_ms={now_ms} new doc must sort first"
        );
    }

    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
    let legacy_sec = state
        .store
        .create_doc("Legacy Seconds", DocMode::Page, None, 1_764_300_900);
    let tiny = state
        .store
        .create_doc("Tiny Fixture", DocMode::Page, None, 1_000);
    let ids: Vec<&str> = state
        .store
        .visible_docs()
        .iter()
        .map(|doc| doc.id.as_str())
        .collect();
    let pos = |id: &str| ids.iter().position(|entry| *entry == id).unwrap();
    assert!(pos("doc-arch") < pos(&legacy_sec));
    assert!(pos(&legacy_sec) < pos(&tiny));
}
