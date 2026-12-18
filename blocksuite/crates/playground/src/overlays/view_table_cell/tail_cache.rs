use std::sync::{Arc, Weak};

use blocksuite_playground_doc::read::{PageSnapshot, TableData};

#[derive(Default)]
pub(crate) struct TableEmptyTailCache {
    entry: Option<CachedTail>,
}

struct CachedTail {
    snapshot: Weak<PageSnapshot>,
    page_generation: u64,
    doc_rev: u64,
    block_id: String,
    empty_rows: Option<usize>,
    empty_cols: Option<usize>,
}

impl TableEmptyTailCache {
    pub(crate) fn clear(&mut self) {
        self.entry = None;
    }

    pub(super) fn get_or_compute(
        &mut self,
        snapshot: &Arc<PageSnapshot>,
        page_generation: u64,
        doc_rev: u64,
        block_id: &str,
        row: bool,
        compute: impl FnOnce() -> usize,
    ) -> usize {
        let matches = self.entry.as_ref().is_some_and(|entry| {
            entry.page_generation == page_generation
                && entry.doc_rev == doc_rev
                && entry.block_id == block_id
                && entry
                    .snapshot
                    .upgrade()
                    .is_some_and(|cached| Arc::ptr_eq(&cached, snapshot))
        });
        if !matches {
            self.clear();
        }
        let entry = self.entry.get_or_insert_with(|| CachedTail {
            snapshot: Arc::downgrade(snapshot),
            page_generation,
            doc_rev,
            block_id: block_id.to_owned(),
            empty_rows: None,
            empty_cols: None,
        });
        let tail = if row {
            &mut entry.empty_rows
        } else {
            &mut entry.empty_cols
        };
        *tail.get_or_insert_with(compute)
    }
}

pub(super) fn trim_preview_count(
    table: &TableData,
    distance: f32,
    row: bool,
    limit: usize,
) -> isize {
    if row {
        return -(((-distance / 36.0).floor() as usize).min(limit) as isize);
    }
    let mut extent = 0.0;
    -(table
        .columns
        .iter()
        .rev()
        .take(limit)
        .take_while(|col| {
            extent += col.width.unwrap_or(120.0).max(60.0).round() as f32;
            extent <= -distance
        })
        .count() as isize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PlaygroundOptions,
        overlays::{TableAddDrag, TableAddDragKind as Kind, tests::Session},
    };
    use blocksuite_playground_doc::{
        read::BlockContent, schema::BlockSpec, session::PageDocSession,
    };

    fn page_with_table(rows: &[&[&str]]) -> PageDocSession {
        let mut page = PageDocSession::new("table-drag", 17).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Table".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        add_table(&mut page, rows);
        page
    }

    fn add_table(page: &mut PageDocSession, rows: &[&[&str]]) {
        page.add_block(
            "tail",
            BlockSpec::Table {
                rows: rows
                    .iter()
                    .map(|row| row.iter().map(|s| (*s).into()).collect())
                    .collect(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
    }

    fn table(snapshot: &PageSnapshot) -> &TableData {
        let BlockContent::Table(table) = &snapshot.block("tail").unwrap().content else {
            panic!("missing table");
        };
        table
    }

    #[test]
    fn steady_drag_scans_each_requested_axis_once_in_120_moves() {
        let snapshot = Arc::new(
            page_with_table(&[&["keep", ""], &["", ""], &["", ""]])
                .read_page_snapshot()
                .unwrap(),
        );
        let table = table(&snapshot);
        for (axes, expected_calls) in [
            (&[true][..], [0, 1]),
            (&[false][..], [1, 0]),
            (&[true, false][..], [1, 1]),
        ] {
            let mut cache = TableEmptyTailCache::default();
            let mut calls = [0, 0];
            for _ in 0..120 {
                for &row in axes {
                    let tail = cache.get_or_compute(&snapshot, 1, 1, "tail", row, || {
                        calls[usize::from(row)] += 1;
                        table.empty_table_tail(row)
                    });
                    assert_eq!(tail, if row { 2 } else { 1 });
                }
            }
            assert_eq!(calls, expected_calls);
        }
    }

    #[test]
    fn cache_invalidates_on_each_key_change_and_clear() {
        let page = page_with_table(&[&["", ""], &["", ""]]);
        let first = Arc::new(page.read_page_snapshot().unwrap());
        let second = Arc::new((*first).clone());
        let mut cache = TableEmptyTailCache::default();
        let mut calls = 0;
        for (snapshot, generation, rev, block_id, clear, expected) in [
            (&first, 1, 1, "tail", false, 1),
            (&first, 1, 1, "tail", false, 1),
            (&second, 1, 1, "tail", false, 2),
            (&second, 1, 2, "tail", false, 3),
            (&second, 2, 2, "tail", false, 4),
            (&second, 2, 2, "other", false, 5),
            (&second, 2, 2, "other", true, 6),
        ] {
            if clear {
                cache.clear();
            }
            assert_eq!(
                cache.get_or_compute(snapshot, generation, rev, block_id, true, || {
                    calls += 1;
                    calls
                }),
                expected,
            );
            assert_eq!(calls, expected);
        }
    }

    #[test]
    fn remote_and_make_mut_tail_writes_replace_cached_lengths() {
        let mut local = page_with_table(&[&["", ""], &["", ""], &["", ""]]);
        let mut peer = PageDocSession::new("table-drag", 18).unwrap();
        peer.apply_remote_update_v1(&local.encode_update_v1().unwrap())
            .unwrap();
        let mut snapshot = Arc::new(local.read_page_snapshot().unwrap());
        let mut cache = TableEmptyTailCache::default();
        let lookup = |cache: &mut TableEmptyTailCache, snapshot: &Arc<PageSnapshot>, rev, row| {
            cache.get_or_compute(snapshot, 1, rev, "tail", row, || {
                table(snapshot).empty_table_tail(row)
            })
        };
        assert_eq!(lookup(&mut cache, &snapshot, 1, true), 2);
        let row = table(&snapshot).rows[2].row_id.clone();
        let col = table(&snapshot).columns[1].column_id.clone();
        peer.splice_table_cell_text("tail", &row, &col, 0, 0, "peer", 4)
            .unwrap()
            .unwrap();
        local
            .apply_remote_update_v1(&peer.encode_update_v1().unwrap())
            .unwrap();
        snapshot = Arc::new(local.read_page_snapshot().unwrap());
        assert_eq!(lookup(&mut cache, &snapshot, 2, true), 0);
        assert_eq!(lookup(&mut cache, &snapshot, 2, false), 0);

        assert_eq!(Arc::strong_count(&snapshot), 1);
        let before = Arc::downgrade(&snapshot);
        local
            .splice_table_cell_text("tail", &row, &col, 0, 4, "", 5)
            .unwrap()
            .unwrap();
        *Arc::make_mut(&mut snapshot) = local.read_page_snapshot().unwrap();
        assert!(before.upgrade().is_none());
        assert_eq!(lookup(&mut cache, &snapshot, 3, true), 2);
        assert_eq!(lookup(&mut cache, &snapshot, 3, false), 1);
    }

    const START: (f32, f32) = (500.0, 420.0);

    fn start_drag(session: &Session, kind: Kind) {
        session.view(|view, cx| {
            view.overlays.table_hover.add_drag = Some(TableAddDrag {
                block_id: "tail".into(),
                kind,
                start_screen: START,
                preview_rows: isize::from(kind != Kind::Column),
                preview_cols: isize::from(kind != Kind::Row),
                moved: false,
            });
            cx.notify();
        });
        session.frame();
    }

    fn pointer(session: &Session, dx: f32, dy: f32) -> (isize, isize) {
        session.pointer(START.0 + dx, START.1 + dy, true);
        session.view(|view, _| {
            let drag = view.overlays.table_hover.add_drag.as_ref().unwrap();
            (drag.preview_rows, drag.preview_cols)
        })
    }

    fn open_tail_table(rows: &[&[&str]]) -> Session {
        let session =
            super::super::controls_tests::open_table(900, 800, PlaygroundOptions::default());
        session.view(|view, cx| {
            let page = view.page_mut().unwrap();
            add_table(page, rows);
            page.set_table_column_width("tail", "col-1", 105.0, 4)
                .unwrap();
            page.set_table_column_width("tail", "col-2", 77.0, 5)
                .unwrap();
            view.refresh_document();
            cx.notify();
        });
        session.frame();
        session
    }

    #[test]
    fn pointer_preview_matches_uncached_drag_in_ltr_and_rtl() {
        for direction in [ui::Direction::Ltr, ui::Direction::Rtl] {
            for rows in [
                &[&["", "", ""][..], &["", "", ""], &["", "", ""]][..],
                &[&["", "", ""][..], &["", "keep", ""], &["", "", ""]][..],
            ] {
                let session = open_tail_table(rows);
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |_, window, _| {
                            window.set_root_layout_direction(direction)
                        })
                        .unwrap();
                });
                let snapshot = session.view(|view, _| view.shared_page_snapshot().unwrap());
                let table = table(&snapshot);
                for kind in [Kind::Row, Kind::Column, Kind::Both] {
                    start_drag(&session, kind);
                    let mut moved = false;
                    for (dx, dy) in [
                        (-4.0_f32, -4.0_f32),
                        (-5.0, -5.0),
                        (-76.0, -35.0),
                        (-77.0, -36.0),
                        (-182.0, -72.0),
                        (-450.0, -350.0),
                        (-4.0, -4.0),
                        (80.0, -72.0),
                        (85.0, 74.0),
                        (0.0, 0.0),
                    ] {
                        moved |= match kind {
                            Kind::Row => dy.abs() > 4.0,
                            Kind::Column => dx.abs() > 4.0,
                            Kind::Both => dx.abs().max(dy.abs()) > 4.0,
                        };
                        let count = |distance: f32, row| {
                            if distance.abs() <= 4.0 {
                                return 0;
                            }
                            if distance > 0.0 {
                                let step = if row { 36.0 } else { 80.0 };
                                return (distance / step).floor().clamp(1.0, 20.0) as isize;
                            }
                            let limit = table.empty_table_tail(row);
                            if row {
                                return -(((-distance / 36.0).floor() as usize).min(limit)
                                    as isize);
                            }
                            let mut extent = 0.0;
                            -(table
                                .columns
                                .iter()
                                .rev()
                                .take(limit)
                                .take_while(|col| {
                                    extent += col.width.unwrap_or(120.0).max(60.0).round() as f32;
                                    extent <= -distance
                                })
                                .count() as isize)
                        };
                        let expected = if !moved {
                            (
                                isize::from(kind != Kind::Column),
                                isize::from(kind != Kind::Row),
                            )
                        } else {
                            match kind {
                                Kind::Row => (count(dy, true), 0),
                                Kind::Column => (0, count(dx, false)),
                                Kind::Both if dx.min(dy) < -4.0 && dx.max(dy) > 4.0 => (0, 0),
                                Kind::Both => (count(dy, true), count(dx, false)),
                            }
                        };
                        assert_eq!(
                            pointer(&session, dx, dy),
                            expected,
                            "{direction:?} {kind:?} ({dx}, {dy})"
                        );
                    }
                    session.key("escape");
                    assert!(session.view(|view, _| view.overlays.table_hover.add_drag.is_none()));
                }
            }
        }
    }

    #[test]
    fn canceled_drag_reopens_with_empty_cache_and_release_rechecks_live_tail() {
        let session = open_tail_table(&[&["", "", ""], &["", "", ""], &["", "", ""]]);
        start_drag(&session, Kind::Both);
        assert_eq!(pointer(&session, -250.0, -120.0), (-2, -2));
        assert!(session.view(|view, _| view.table_empty_tail_cache.entry.is_some()));
        session.key("escape");
        assert!(session.view(|view, _| view.overlays.table_hover.add_drag.is_none()));
        start_drag(&session, Kind::Both);
        assert_eq!(pointer(&session, -4.0, -4.0), (1, 1));
        assert!(session.view(|view, _| view.table_empty_tail_cache.entry.is_none()));
        assert_eq!(pointer(&session, -250.0, -120.0), (-2, -2));
        session.view(|view, _| {
            view.page_mut()
                .unwrap()
                .splice_table_cell_text("tail", "row-2", "col-2", 0, 0, "peer", 10)
                .unwrap()
                .unwrap();
        });
        session.release(START.0 - 250.0, START.1 - 120.0);
        session.view(|view, _| {
            let data = view
                .page()
                .unwrap()
                .read_table_block("tail")
                .unwrap()
                .unwrap();
            assert_eq!((data.rows.len(), data.columns.len()), (3, 3));
            assert_eq!(data.cell("row-2", "col-2").unwrap().text.plain, "peer");
            assert!(view.overlays.table_hover.add_drag.is_none());
            assert!(view.table_empty_tail_cache.entry.is_none());
        });
    }
}
