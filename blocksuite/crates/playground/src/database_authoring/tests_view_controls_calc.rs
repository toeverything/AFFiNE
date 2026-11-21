//! End-to-end tests of Table footer `Calculate` statistics.

use blocksuite_editor::database::{
    self, DatabaseAuthoringHitKind, DatabaseHitKind, DatabaseViewAction, compute_stat,
};
use blocksuite_playground_doc::{read::DatabaseData, schema::DatabaseCellSpec};

use super::tests_view_controls::Fixture;
use crate::PlaygroundTheme;

/// `compute_stat` without the `LRI … PDI` isolate around formatted numbers.
fn stat(calc: &str, db: &DatabaseData, col: &str) -> Option<String> {
    compute_stat(calc, db, col, &db.rows, ui_i18n::Locale::En).map(|s| {
        s.trim_matches(|c| c == '\u{2066}' || c == '\u{2069}')
            .to_string()
    })
}

#[test]
fn calculate_persists_recomputes_and_undoes_per_column() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let calc = |db: &DatabaseData, col: &str| {
        let view = db.views.iter().find(|v| v.id == "v-table").unwrap();
        view.columns
            .iter()
            .find(|c| c.id == col)
            .and_then(|c| c.stat_calc_type.clone())
    };
    // (column, statistic, shown value)
    for (col, calc_id, shown) in [
        ("col-est", "sum", "17.5"),
        ("col-est", "average", "4.375"),
        ("title", "count-values", "5"),
        ("col-start", "percent-not-empty", "100%"),
    ] {
        f.view_action(DatabaseViewAction::OpenCalcMenu {
            column_id: col.into(),
            group_key: String::new(),
        });
        f.view_action(DatabaseViewAction::SetCalc {
            column_id: col.into(),
            calc: calc_id.into(),
        });
        let db = f.db();
        assert_eq!(calc(&db, col).as_deref(), Some(calc_id), "{col}");
        assert_eq!(stat(calc_id, &db, col).as_deref(), Some(shown), "{col}");
    }
    let reopened = f.reopened_db();
    assert_eq!(calc(&reopened, "col-est").as_deref(), Some("average"));
    assert_eq!(
        calc(&reopened, "col-start").as_deref(),
        Some("percent-not-empty")
    );
    let db_id = f.db.clone();
    f.update(|v, _, cx| {
        let page = v.page_mut().unwrap();
        page.set_database_cell_value(&db_id, "r3", "col-est", DatabaseCellSpec::Number(10.0), 9)
            .unwrap();
        page.stop_capturing().unwrap();
        v.refresh_document();
        cx.notify();
    });
    let db = f.db();
    assert_eq!(stat("avg", &db, "col-est").as_deref(), Some("5.5"));
    f.undo();
    f.undo();
    assert_eq!(calc(&f.db(), "col-start"), None, "one undo per statistic");
    assert_eq!(calc(&f.db(), "title").as_deref(), Some("count-values"));
    assert!(
        database::STAT_CALC_TYPES
            .iter()
            .any(|(id, ..)| *id == "percent-not-empty")
    );
}

#[test]
fn calculate_menu_round_trips_numeric_and_checkbox_statistics_and_undo() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let saved_stat = |db: &DatabaseData, column: &str| {
        db.views
            .iter()
            .find(|view| view.id == "v-table")
            .and_then(|view| view.columns.iter().find(|col| col.id == column))
            .and_then(|col| col.stat_calc_type.clone())
    };
    for (column, key, value) in [
        ("col-est", "average", "4.375"),
        ("col-est", "median", "4"),
        ("col-est", "range", "6.5"),
        ("col-est", "count-unique-values", "4"),
        ("col-est", "count-not-empty", "4"),
        ("col-done", "count-values", "5"),
        ("col-done", "count-empty", "3"),
        ("col-done", "count-not-empty", "2"),
        ("col-done", "percent-empty", "60%"),
        ("col-done", "percent-not-empty", "40%"),
    ] {
        f.view_action(DatabaseViewAction::OpenCalcMenu {
            column_id: column.into(),
            group_key: String::new(),
        });
        f.view_action(DatabaseViewAction::SetCalc {
            column_id: column.into(),
            calc: key.into(),
        });
        let reopened = f.reopened_db();
        assert_eq!(saved_stat(&reopened, column).as_deref(), Some(key));
        assert_eq!(stat(key, &reopened, column).as_deref(), Some(value));
        f.undo();
        assert_eq!(saved_stat(&f.reopened_db(), column), None, "{key}");
    }
}

#[test]
fn calculate_footer_and_new_record_sit_on_distinct_non_overlapping_rows() {
    for (theme, tag) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let f = Fixture::open(theme);
        let db = f.db.clone();
        let (add_rects, calc_rects) = f.update(|v, _, _| {
            let add_rects: Vec<_> = v
                .flow
                .database_hits(&db)
                .iter()
                .filter(|h| matches!(h.kind, DatabaseHitKind::AddRow))
                .map(|h| h.rect)
                .collect();
            let calc_rects: Vec<_> = v
                .flow
                .database_authoring_hits(&db)
                .iter()
                .filter(|h| {
                    matches!(
                        h.kind,
                        DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalcMenu { .. })
                    )
                })
                .map(|h| h.rect)
                .collect();
            (add_rects, calc_rects)
        });
        assert!(!add_rects.is_empty(), "{tag}: missing AddRow hit rects");
        assert!(
            !calc_rects.is_empty(),
            "{tag}: missing OpenCalcMenu hit rects"
        );
        for add in &add_rects {
            for calc in &calc_rects {
                assert!(
                    calc.y >= add.bottom() - 0.5,
                    "{tag}: Calculate hit {calc:?} overlaps or sits above + New record hit {add:?}"
                );
            }
        }
        if let Some(dir) = std::env::var_os("DB_FOOTER_EVIDENCE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            f.app.update(|cx| {
                f.win
                    .update(cx, |_, win, _| {
                        win.render_to_image()
                            .unwrap()
                            .save(dir.join(format!("after-db-footer-{tag}.png")))
                            .unwrap();
                    })
                    .unwrap();
            });
        }
    }
}
