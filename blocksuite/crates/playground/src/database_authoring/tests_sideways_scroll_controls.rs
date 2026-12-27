//! End-to-end tests of the database controls that must stay with their targets while a wide
//! Table or Kanban scrolls sideways: the row selection bar, the `+ Add Group` popover, and the
//! row drag grip at the left edge of the block.

use blocksuite_editor::database::{DatabaseAuthoringHitKind, DatabaseViewAction};
use blocksuite_playground_doc::schema::DatabaseColumnSpec;
use serde_json::json;
use ui::CursorStyle;

use super::{
    DatabaseDragState,
    dnd_table::collect_table_row_rects,
    tests_dnd_motion::{mouse_down, mouse_move, mouse_up},
    tests_view_controls::Fixture,
};
use crate::PlaygroundTheme;

/// Add eight number columns so the Table overflows, then scroll the database to its end.
/// Returns the top of the sideways scroll area.
fn widen_and_scroll(f: &Fixture) -> f32 {
    let db = f.db.clone();
    f.update(|v, _, cx| {
        let page = v.page_mut().unwrap();
        for i in 0..8 {
            let spec = DatabaseColumnSpec {
                id: format!("wide-{i}"),
                column_type: "number".into(),
                name: format!("Wide {i}"),
                data: json!({}),
            };
            page.add_database_column(&db, None, spec, None, 20 + i)
                .unwrap();
        }
        page.stop_capturing().unwrap();
        v.refresh_document();
        cx.notify();
    });
    scroll_to_end(f)
}

fn scroll_to_end(f: &Fixture) -> f32 {
    let db = f.db.clone();
    f.update(|v, _, cx| {
        let cs = v
            .flow_layout()
            .unwrap()
            .block(&db)
            .unwrap()
            .body
            .code_scroll
            .expect("the database scrolls sideways");
        assert!(cs.max_x > 100.0);
        v.scroll_database_x(&db, cs.max_x, cx);
        cs.area.y
    })
}

/// The selection bar `Clear` (or `Delete`) button.
fn bar_button(clear: bool) -> impl Fn(&DatabaseAuthoringHitKind) -> bool {
    move |k| match k {
        DatabaseAuthoringHitKind::View(DatabaseViewAction::ClearRowSelection) => clear,
        DatabaseAuthoringHitKind::View(DatabaseViewAction::DeleteSelectedRows { .. }) => !clear,
        _ => false,
    }
}

#[test]
fn selection_bar_sits_above_the_sideways_scroll_area_and_its_buttons_hit_under_scroll() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let area_top = widen_and_scroll(&f);
    let db = f.db.clone();
    let selected =
        |f: &Fixture| f.update(|v, _, _| v.flow.database_state.state_for(&db).selected_rows.len());
    let ids = |f: &Fixture| {
        f.db()
            .rows
            .iter()
            .map(|r| r.row_id.clone())
            .collect::<Vec<_>>()
    };
    for row in ["r1", "r2"] {
        f.view_action(DatabaseViewAction::ToggleRowSelected { row_id: row.into() });
    }
    // The bar and its buttons lie above the scroll area: they never move with the cells.
    let area_top_now = scroll_to_end(&f);
    assert!(
        area_top_now > area_top,
        "the bar pushes the scroll area down"
    );
    for clear in [true, false] {
        let rect = f.hit_rect(bar_button(clear));
        assert!(
            rect.bottom() <= area_top_now,
            "{rect:?} must sit above the scroll area at y {area_top_now}"
        );
        let scrolls = f.update(|v, _, _| {
            v.flow
                .database_authoring_hits(&db)
                .iter()
                .find(|h| bar_button(clear)(&h.kind))
                .unwrap()
                .scrolls_x
        });
        assert!(!scrolls);
    }
    // `Clear` and `Delete` hit at their painted place while the Table is scrolled.
    f.click(bar_button(true));
    assert_eq!(selected(&f), 0);
    for row in ["r1", "r2"] {
        f.view_action(DatabaseViewAction::ToggleRowSelected { row_id: row.into() });
    }
    scroll_to_end(&f);
    f.click(bar_button(false));
    assert_eq!(ids(&f), ["r3", "r4", "r5"]);
}

#[test]
fn add_group_popover_follows_the_kanban_sideways_scroll() {
    let f = Fixture::open(PlaygroundTheme::Light);
    f.switch_view("v-kanban");
    scroll_to_end(&f);
    let db = f.db.clone();
    f.view_action(DatabaseViewAction::OpenAddGroup);
    let is_add = |k: &DatabaseAuthoringHitKind| {
        *k == DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenAddGroup)
    };
    let (hit, anchor, button_left, popover) = f.update(|v, w, _| {
        let hit = v
            .flow
            .database_authoring_hits(&db)
            .iter()
            .find(|h| is_add(&h.kind))
            .unwrap()
            .clone();
        let anchor = v.flow.database_popover_anchor(&db);
        let center = super::tests::screen_pt_for_auth_hit(v, w, &db, is_add);
        let (_, overlay) = v
            .database_popover_overlay(&v.flow_layout().unwrap(), w)
            .expect("the `+ Add Group` popover");
        (
            hit.clone(),
            anchor,
            f32::from(center.x) - hit.rect.w * 0.5,
            overlay.bounds,
        )
    });
    assert!(hit.scrolls_x, "the button scrolls with the lanes");
    let anchor = anchor.expect("popover anchor");
    assert_eq!((anchor.rect, anchor.scrolls_x), (hit.rect, true));
    assert!(
        popover.x <= button_left + hit.rect.w && popover.right() >= button_left,
        "popover {popover:?} must open at the button (screen x {button_left})"
    );
}

#[test]
fn row_grip_hover_and_press_share_the_left_edge_of_the_block() {
    let f = Fixture::open(PlaygroundTheme::Light);
    let db = f.db.clone();
    let (origin, row) = f.update(|v, w, _| {
        let layout = v.flow_layout().unwrap();
        let block = layout.block(&db).unwrap();
        let geom = crate::page_geometry(f32::from(w.viewport_size().width));
        let row = collect_table_row_rects(v.flow.database_authoring_hits(&db))
            .into_iter()
            .find(|(id, _)| *id == "r2")
            .unwrap()
            .1;
        (
            (
                geom.column_x + block.x,
                crate::TOPBAR_HEIGHT + block.y - v.scroll_y,
            ),
            row,
        )
    });
    let y = origin.1 + row.y + row.h * 0.5;
    // (block-local x, grip under the pointer). A press reaches the block from x = -20.
    for (local_x, grip) in [
        (-20.25, false),
        (-19.75, true),
        (-15.0, true),
        (-10.25, true),
    ] {
        let x = origin.0 + local_x;
        mouse_move(&f.hw, x, y, false);
        f.tick();
        let cursor = f.update(|v, _, _| v.database_hover_cursor());
        assert_eq!(
            cursor == Some(CursorStyle::OpenHand),
            grip,
            "hover at local x {local_x}: {cursor:?}"
        );
        mouse_down(&f.hw, x, y);
        f.tick();
        let dragging = f.update(|v, _, _| {
            let dragging = matches!(
                &v.database_drag,
                Some(DatabaseDragState::TableRowReorder { row_id, .. }) if row_id == "r2"
            );
            v.database_drag = None;
            dragging
        });
        mouse_up(&f.hw, x, y);
        f.tick();
        assert_eq!(dragging, grip, "press at local x {local_x}");
    }

    // Moving directly from a hot database header drag handle into row r2's left-gutter grip
    // must trigger TableRowReorder(r2) and never start a whole-block drag.
    let header_handle_x = origin.0 - 12.0;
    let header_handle_y = origin.1 + 12.0;
    mouse_move(&f.hw, origin.0 + 40.0, header_handle_y, false);
    f.tick();
    mouse_move(&f.hw, header_handle_x, header_handle_y, false);
    f.platform
        .advance_clock(std::time::Duration::from_millis(250));
    f.tick();
    assert!(
        f.update(|v, _, _| v.overlays().drag_handle_hot()),
        "database header handle should be hot before stepping into row grip"
    );
    let grip_x = origin.0 - 15.0;
    mouse_move(&f.hw, grip_x, y, false);
    f.tick();
    mouse_down(&f.hw, grip_x, y);
    f.tick();
    let (row_reorder, block_dragged) = f.update(|v, _, _| {
        let rr = matches!(
            &v.database_drag,
            Some(DatabaseDragState::TableRowReorder { row_id, .. }) if row_id == "r2"
        );
        v.database_drag = None;
        (rr, v.overlays().dragged_block().map(str::to_owned))
    });
    mouse_up(&f.hw, grip_x, y);
    f.tick();
    assert!(
        row_reorder,
        "stepping from hot database header handle into r2 row grip must start TableRowReorder"
    );
    assert_eq!(
        block_dragged, None,
        "hot database header handle must never steal r2 row grip into whole-block drag"
    );
}
