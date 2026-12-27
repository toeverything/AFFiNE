use std::collections::BTreeMap;

use blocksuite_editor::database::{
    DatabaseAuthoringHitKind as Hit, eval_database_filter_with_titles,
};

use super::tests_view_controls::Fixture;
use crate::PlaygroundTheme;

#[test]
fn desktop_filter_number_ge_le_and_checkbox_unchecked_parity() {
    let cases = [
        (
            "col-est",
            4usize,
            "greatThanOrEqual",
            Some("5"),
            &["r2", "r4"][..],
        ),
        (
            "col-est",
            5usize,
            "lessThanOrEqual",
            Some("3"),
            &["r1", "r5"][..],
        ),
        (
            "col-prog",
            4usize,
            "greatThanOrEqual",
            Some("60"),
            &["r3", "r4", "r5"][..],
        ),
        (
            "col-done",
            1usize,
            "isUnchecked",
            None,
            &["r2", "r3", "r5"][..],
        ),
    ];
    for (col_id, cycles, expected_fn, value, expected_rows) in cases {
        let f = Fixture::open(PlaygroundTheme::Light);
        let db_id = f.db.clone();
        f.click(|hit| *hit == Hit::ToolbarToggleFilter);
        f.click(|hit| matches!(hit, Hit::FilterPickColumn { column_id } if column_id == col_id));
        for _ in 0..cycles {
            f.click(|hit| *hit == Hit::FilterDraftCycleOp);
        }
        f.update(|v, _, _| {
            assert_eq!(
                v.flow
                    .database_state
                    .state_for(&db_id)
                    .authoring
                    .filter_draft
                    .function,
                expected_fn,
                "col={col_id} cycles={cycles}"
            );
        });
        if let Some(val) = value {
            f.type_text(val);
        }
        f.click(|hit| *hit == Hit::FilterDraftApply);
        let db = f.db();
        let filter = db.views[0].filter.as_ref().unwrap();
        assert_eq!(
            filter["conditions"][0]["function"], expected_fn,
            "persisted op for {col_id}"
        );
        let titles = BTreeMap::new();
        let row_ids: Vec<&str> = db
            .rows
            .iter()
            .filter(|r| eval_database_filter_with_titles(filter, &db, r, &titles))
            .map(|r| r.row_id.as_str())
            .collect();
        assert_eq!(
            row_ids, expected_rows,
            "eval rows for {col_id} {expected_fn}"
        );
    }
}
