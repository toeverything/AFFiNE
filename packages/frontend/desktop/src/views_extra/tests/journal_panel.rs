use std::path::PathBuf;

use affine_store::directory::DocMode;
use ui::{Modifiers, MouseButton};
use ui_tokens::ThemeMode;

use super::{DesktopAppState, DesktopRoute, Shell};
use crate::sqlite_loader::SqliteLazyBacking;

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
    state
        .store
        .create_doc("Sixth", DocMode::Page, Some("2026-12-06".into()), 1_000);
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
    let tabs_before = app.update(|shell, _, _| shell.state.split.panes[0].tabs.len());
    let new_tab = Modifiers {
        platform: true,
        ..Modifiers::default()
    };
    app.press(&item(&created), MouseButton::Left, new_tab);
    app.update(|shell, _, _| assert_eq!(shell.state.split.panes[0].tabs.len(), tabs_before + 1));
    assert_eq!(app.route(), DesktopRoute::Doc(created.clone()));
    app.update(|shell, _, cx| {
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
        let interactive =
            app.update(|_, window, _| window.frame_snapshot().elements[&trash].interactive);
        assert_eq!(interactive, !readonly);
        app.click(&format!("desktop.inspector.journal.conflict.item.{other}"));
        assert_eq!(app.route(), DesktopRoute::Doc(other.clone()));
        if readonly {
            continue;
        }

        app.click("desktop.inspector.tab.journal");
        let before = app.root_update();
        app.click(&trash);
        assert!(app.contains("desktop.trash_prompt"));
        app.key("escape");
        assert!(!app.contains("desktop.trash_prompt"));
        assert_eq!(app.root_update(), before);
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
