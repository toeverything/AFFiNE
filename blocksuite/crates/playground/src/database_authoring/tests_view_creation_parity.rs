//! `New Record` of the desktop view tools (`0.27.5` `DataViewHeaderToolsAddRow`).

use blocksuite_editor::database::DatabaseAuthoringHitKind;

use super::{
    tests::screen_pt_for_auth_hit, tests_dnd_motion::mouse_move, tests_view_controls::Fixture,
};
use crate::PlaygroundTheme;

#[test]
fn new_record_adds_a_first_row_and_opens_it_in_the_record_peek() {
    for view_id in ["v-table", "v-kanban", "v-cal"] {
        let fx = Fixture::open(PlaygroundTheme::Light);
        fx.switch_view(view_id);
        let before = fx.db();
        let db = fx.db.clone();
        let pt = fx.update(|v, w, _| {
            screen_pt_for_auth_hit(v, w, &db, |kind| {
                *kind == DatabaseAuthoringHitKind::ToolbarNewRecord
            })
        });
        mouse_move(&fx.hw, f32::from(pt.x), f32::from(pt.y), false);
        fx.tick();
        fx.hw.simulate_click(pt);
        fx.tick();
        let after = fx.db();
        assert_eq!(after.rows.len(), before.rows.len() + 1, "{view_id}");
        let first = &after.rows[0];
        assert!(
            before.rows.iter().all(|row| row.row_id != first.row_id),
            "{view_id}: the new row comes first"
        );
        assert_eq!(
            after.rows[1..]
                .iter()
                .map(|row| &row.row_id)
                .collect::<Vec<_>>(),
            before
                .rows
                .iter()
                .map(|row| &row.row_id)
                .collect::<Vec<_>>(),
            "{view_id}"
        );
        let peek = fx.update(|v, _, _| {
            v.database_record_sheet
                .as_ref()
                .map(|sheet| sheet.row_id.clone())
        });
        assert_eq!(peek.as_deref(), Some(first.row_id.as_str()), "{view_id}");
    }
}
