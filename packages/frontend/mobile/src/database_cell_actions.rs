//! Edits of the cells of the database rows of `Doc Info`, and the read of the rows in documents
//! that only the store of the connected workspace holds.

#[cfg(not(target_family = "wasm"))]
use std::sync::{Arc, Mutex};

use affine_client::doc_backlinks::{
    DatabaseBacklinkRow, DatabaseCellEdit, edit_database_backlink_cell,
};
#[cfg(not(target_family = "wasm"))]
use affine_client::doc_backlinks::{
    DocCandidates, MAX_DATABASE_BACKLINK_CANDIDATES, doc_candidates_limited,
};
#[cfg(not(target_family = "wasm"))]
use affine_store::sqlite::SqliteDocStorage;
use blocksuite_playground_doc::{session::PageDocSession, try_random_client_id};
#[cfg(not(target_family = "wasm"))]
use ui::Context;

use crate::MobileShellView;

#[cfg(not(target_family = "wasm"))]
const DATABASE_BACKLINK_SQLITE_BATCH_SIZE: usize = 32;

#[cfg(not(target_family = "wasm"))]
#[derive(Debug, Default, Eq, PartialEq)]
struct StoreScanMetrics {
    batch_queries: usize,
    fallback_queries: usize,
    peak_batch_bytes: usize,
    total_read_bytes: usize,
}

#[cfg(not(target_family = "wasm"))]
fn push_store_record(
    target: &str,
    id: &str,
    bin: &[u8],
    count: &mut usize,
    found: &mut Vec<(String, DocCandidates)>,
) {
    let remaining = MAX_DATABASE_BACKLINK_CANDIDATES.saturating_sub(*count);
    let candidates = doc_candidates_limited(target, id, bin, remaining);
    if !candidates.is_empty() {
        *count += candidates.len();
        found.push((id.to_owned(), candidates));
    }
}

#[cfg(not(target_family = "wasm"))]
async fn scan_store_database_candidates(
    storage: &SqliteDocStorage,
    target: &str,
    ids: &[String],
) -> (Vec<(String, DocCandidates)>, StoreScanMetrics) {
    let mut found = Vec::new();
    let mut count = 0usize;
    let mut metrics = StoreScanMetrics::default();

    for chunk in ids.chunks(DATABASE_BACKLINK_SQLITE_BATCH_SIZE) {
        if count >= MAX_DATABASE_BACKLINK_CANDIDATES {
            break;
        }
        metrics.batch_queries += 1;
        match storage.get_docs_readonly_batch(chunk).await {
            Ok(mut batch) => {
                let batch_bytes: usize = batch.values().map(|record| record.bin.len()).sum();
                metrics.peak_batch_bytes = metrics.peak_batch_bytes.max(batch_bytes);
                metrics.total_read_bytes += batch_bytes;
                for id in chunk {
                    if count >= MAX_DATABASE_BACKLINK_CANDIDATES {
                        break;
                    }
                    if let Some(record) = batch.remove(id) {
                        push_store_record(target, id, &record.bin, &mut count, &mut found);
                    }
                }
            }
            Err(_) => {
                for id in chunk {
                    if count >= MAX_DATABASE_BACKLINK_CANDIDATES {
                        break;
                    }
                    metrics.fallback_queries += 1;
                    if let Ok(Some(record)) = storage.get_doc_readonly(id).await {
                        let bytes = record.bin.len();
                        metrics.peak_batch_bytes = metrics.peak_batch_bytes.max(bytes);
                        metrics.total_read_bytes += bytes;
                        push_store_record(target, id, &record.bin, &mut count, &mut found);
                    }
                }
            }
        }
    }

    (found, metrics)
}

impl MobileShellView {
    /// A tap on the value of cell `column` of database row `index`: a checkbox flips, and
    /// another type opens or closes its editor.
    pub(crate) fn tap_database_cell_action(
        &mut self,
        index: usize,
        column: &str,
        now_ms: f64,
    ) -> bool {
        self.commit_doc_property_field(now_ms);
        let before = self.editing_doc_info();
        match self.state.tap_database_cell(index, column) {
            Some((row, column, edit)) => self.write_database_cell(&row, &column, edit, now_ms),
            None => self.editing_doc_info() != before,
        }
    }

    fn editing_doc_info(&self) -> Option<crate::state::PropertyEdit> {
        let info = self.state.page_session.doc_info.as_ref()?;
        info.editing.clone()
    }

    /// Pick option `option` in the option list of the edited cell.
    pub(crate) fn pick_database_option_action(&mut self, option: &str, now_ms: f64) -> bool {
        self.state
            .pick_database_option(option)
            .is_some_and(|(row, column, edit)| {
                self.write_database_cell(&row, &column, edit, now_ms)
            })
    }

    /// Set the `progress` cell `column` of database row `index` to `percent`.
    pub(crate) fn set_database_progress_action(
        &mut self,
        index: usize,
        column: &str,
        percent: i64,
        now_ms: f64,
    ) -> bool {
        self.commit_doc_property_field(now_ms);
        self.state
            .database_progress_edit(index, column, percent, |doc_id| {
                self.has_pending_page(doc_id)
            })
            .is_some_and(|(row, column, edit)| {
                self.write_database_cell(&row, &column, edit, now_ms)
            })
    }

    /// Write `edit` to cell `column` of `row` in the document of the row as one atomic CRDT
    /// transaction, through the cached document state that the bridge commits like an editor
    /// edit. The shell keeps no undo history for that document. A document that the session does
    /// not hold yet loads in the background, and its writes follow the load in the order of the
    /// user. Returns whether the document changed or waits for its load.
    pub(crate) fn write_database_cell(
        &mut self,
        row: &DatabaseBacklinkRow,
        column: &str,
        edit: DatabaseCellEdit,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_edit_database_row(row) {
            return false;
        }
        #[cfg(not(target_family = "wasm"))]
        if self.connection.is_some()
            && (self.has_pending_page(&row.doc_id)
                || (self.state.active_workspace())
                    .doc_crdt_revision(&row.doc_id)
                    .is_none())
        {
            let (row, column) = (row.clone(), column.to_owned());
            let doc_id = row.doc_id.clone();
            return self.after_connected_page(&doc_id, move |shell, now_ms| {
                shell.commit_database_cell(&row, &column, edit, now_ms);
            });
        }
        self.commit_database_cell(row, column, edit, now_ms)
    }

    #[cfg(target_family = "wasm")]
    fn has_pending_page(&self, _: &str) -> bool {
        false
    }

    /// Write `edit` to a document that the shell holds. Only [`Self::write_database_cell`] calls
    /// it, at once or when the turn of a waiting write comes.
    fn commit_database_cell(
        &mut self,
        row: &DatabaseBacklinkRow,
        column: &str,
        edit: DatabaseCellEdit,
        now_ms: f64,
    ) -> bool {
        if !self.state.can_edit_database_row(row) {
            return false;
        }
        let edit_ms = self.doc_edit_time_ms(now_ms);
        let Some(update) = self
            .state
            .active_workspace()
            .doc_crdt_updates()
            .get(&row.doc_id)
            .cloned()
        else {
            return false;
        };
        let written = try_random_client_id()
            .and_then(|client| PageDocSession::new(row.doc_id.as_str(), client))
            .and_then(|mut page| {
                page.apply_remote_update_v1(&update)?;
                let changed = edit_database_backlink_cell(
                    &mut page,
                    row,
                    column,
                    edit,
                    edit_ms.max(0) as u64,
                )?;
                if !changed {
                    return Ok(None);
                }
                Ok(Some((page.encode_update_v1()?, page.read_page_snapshot()?)))
            });
        let Ok(Some((update, snapshot))) = written else {
            return false;
        };
        self.state
            .active_workspace_mut()
            .set_doc_crdt_update(&row.doc_id, update);
        if let Some(cells) = row.read_cells(&snapshot) {
            self.state.refresh_database_row(&row.key(), cells);
        }
        true
    }

    /// Read the database rows of `Doc Info` in the documents that only the store of the
    /// connected workspace holds, once for each opening, off the UI thread. The worker decodes
    /// only the documents whose state holds the ID of the document of `Doc Info` and a database,
    /// and the candidates join the rows while the same opening of `Doc Info` shows in the same
    /// workspace of the same account.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn scan_store_database_rows(&mut self, cx: &mut Context<Self>) {
        let Some(info) = self
            .state
            .page_session
            .doc_info
            .as_mut()
            .filter(|info| info.database_store_scan)
        else {
            return;
        };
        info.database_store_scan = false;
        let (target, opened) = (info.doc_id.clone(), info.opened);
        let Some(connection) = self
            .connection
            .as_ref()
            .filter(|connection| connection.is_workspace(self.state.active_workspace()))
        else {
            return;
        };
        let ws = self.state.active_workspace();
        let scope = ws.scope.clone();
        let mut ids: Vec<String> = ws
            .docs()
            .iter()
            .filter(|doc| !doc.trashed && !ws.doc_crdt_updates().contains_key(&doc.id))
            .map(|doc| doc.id.clone())
            .collect();
        ids.sort();
        let host = connection.host.clone();
        cx.spawn(async move |view, cx| {
            // The worker reads and decodes; the UI thread only merges the candidates. The
            // documents of the shell add candidates and never remove one, so the store needs
            // no more than the limit.
            let found = host
                .run_local(Arc::new(Mutex::new(())), move |_, runtime, store| {
                    let (found, _) = runtime.block_on(scan_store_database_candidates(
                        store.storage(),
                        &target,
                        &ids,
                    ));
                    Ok(found)
                })
                .await;
            let Ok(found) = found else {
                return;
            };
            let _ = view.update(cx, |shell, cx| {
                if !found.is_empty()
                    && shell
                        .state
                        .apply_store_database_rows(&scope, opened, &found)
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::collections::BTreeMap;

    use affine_client::doc_backlinks::{
        DocCandidates, MAX_DATABASE_BACKLINK_CANDIDATES, doc_candidates, doc_candidates_limited,
    };
    use affine_store::sqlite::{DocRecord, SqliteDocStorage, millis_to_naive_utc};
    use blocksuite_playground_doc::{
        client_id_from_seed,
        schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        session::PageDocSession,
    };
    use serde_json::json;

    use super::{
        DATABASE_BACKLINK_SQLITE_BATCH_SIZE, StoreScanMetrics, scan_store_database_candidates,
    };

    fn make_page_update(doc_id: &str, target: Option<&str>, rows: usize, seed: u64) -> Vec<u8> {
        let mut page = PageDocSession::new(doc_id, client_id_from_seed(seed)).expect("page");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: doc_id.into(),
            },
            None,
            None,
            1,
        )
        .expect("root");
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .expect("note");
        if let Some(target_id) = target {
            page.add_block(
                "db-1",
                BlockSpec::Database(DatabaseSpec {
                    title: format!("DB {doc_id}"),
                    columns: vec![DatabaseColumnSpec {
                        id: "col-status".into(),
                        column_type: "rich-text".into(),
                        name: "Status".into(),
                        data: json!({}),
                    }],
                    views: vec![DatabaseViewSpec {
                        id: "view-1".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({"columns": []}),
                    }],
                    cells: BTreeMap::new(),
                }),
                Some("note"),
                None,
                3,
            )
            .expect("db");
            for idx in 0..rows {
                page.add_block(
                    &format!("row-{idx}"),
                    BlockSpec::EmbedLinkedDoc {
                        page_id: target_id.into(),
                        style: "horizontal".into(),
                        caption: String::new(),
                    },
                    Some("db-1"),
                    None,
                    4 + idx as u64,
                )
                .expect("row");
            }
        }
        page.encode_update_v1().expect("encode")
    }

    async fn legacy_scan_store_database_candidates(
        storage: &SqliteDocStorage,
        target: &str,
        ids: &[String],
    ) -> (Vec<(String, DocCandidates)>, StoreScanMetrics) {
        let mut found = Vec::new();
        let mut count = 0usize;
        let mut metrics = StoreScanMetrics::default();
        for id in ids {
            if count >= MAX_DATABASE_BACKLINK_CANDIDATES {
                break;
            }
            metrics.fallback_queries += 1;
            let Ok(Some(record)) = storage.get_doc_readonly(id).await else {
                continue;
            };
            let bytes = record.bin.len();
            metrics.peak_batch_bytes = metrics.peak_batch_bytes.max(bytes);
            metrics.total_read_bytes += bytes;
            let candidates = doc_candidates(target, id, &record.bin);
            if !candidates.is_empty() {
                count += candidates.len();
                found.push((id.clone(), candidates));
            }
        }
        (found, metrics)
    }

    #[tokio::test]
    async fn batch_error_falls_back_per_doc_preserving_valid_docs_and_order() {
        let cases = [
            // (doc_count, corrupt_indices, missing_indices, hit_indices)
            (8usize, vec![2usize], vec![4usize], vec![1usize, 3, 6]),
            (
                DATABASE_BACKLINK_SQLITE_BATCH_SIZE + 6,
                vec![5usize],
                vec![10usize, 34],
                vec![0usize, 7, 31, 33, 36],
            ),
        ];
        for (doc_count, corrupt_indices, missing_indices, hit_indices) in cases {
            let storage = SqliteDocStorage::new(":memory:");
            storage.connect().await.expect("connect");
            let mut ids = Vec::with_capacity(doc_count);
            let mut snapshots = Vec::new();
            for idx in 0..doc_count {
                let id = format!("doc-{idx:04}");
                ids.push(id.clone());
                if missing_indices.contains(&idx) {
                    continue;
                }
                let bin = if hit_indices.contains(&idx) {
                    make_page_update(&id, Some("target-doc"), 1, idx as u64 + 1)
                } else {
                    make_page_update(&id, None, 0, idx as u64 + 1)
                };
                snapshots.push(DocRecord {
                    doc_id: id,
                    bin,
                    timestamp: millis_to_naive_utc(1_000),
                });
            }
            storage
                .set_doc_snapshots_batch(&snapshots)
                .await
                .expect("seed");
            for &bad_idx in &corrupt_indices {
                storage
                    .push_update(&ids[bad_idx], vec![0xff, 0xff, 0xff], 2_000)
                    .await
                    .expect("corrupt update");
            }

            let (found, metrics) =
                scan_store_database_candidates(&storage, "target-doc", &ids).await;
            let expected_ids: Vec<String> = hit_indices
                .iter()
                .filter(|idx| !corrupt_indices.contains(idx) && !missing_indices.contains(idx))
                .map(|idx| ids[*idx].clone())
                .collect();
            let got_ids: Vec<String> = found.iter().map(|(id, _)| id.clone()).collect();
            assert_eq!(got_ids, expected_ids, "doc_count={doc_count}");
            let expected_batches = doc_count.div_ceil(DATABASE_BACKLINK_SQLITE_BATCH_SIZE);
            assert_eq!(metrics.batch_queries, expected_batches);
            assert_eq!(
                metrics.fallback_queries,
                DATABASE_BACKLINK_SQLITE_BATCH_SIZE.min(doc_count)
            );
        }
    }

    #[tokio::test]
    async fn first_doc_filling_candidate_limit_issues_single_batch_read() {
        for (doc_count, first_doc_rows) in [(40usize, 100usize), (96usize, 125usize)] {
            let storage = SqliteDocStorage::new(":memory:");
            storage.connect().await.expect("connect");
            let mut ids = Vec::with_capacity(doc_count);
            let mut snapshots = Vec::with_capacity(doc_count);
            for idx in 0..doc_count {
                let id = format!("doc-{idx:04}");
                let bin = if idx == 0 {
                    make_page_update(&id, Some("target-doc"), first_doc_rows, 1)
                } else {
                    make_page_update(&id, Some("target-doc"), 2, idx as u64 + 1)
                };
                ids.push(id.clone());
                snapshots.push(DocRecord {
                    doc_id: id,
                    bin,
                    timestamp: millis_to_naive_utc(1_000),
                });
            }
            storage
                .set_doc_snapshots_batch(&snapshots)
                .await
                .expect("seed");

            let (found, metrics) =
                scan_store_database_candidates(&storage, "target-doc", &ids).await;
            assert_eq!(metrics.batch_queries, 1, "doc_count={doc_count}");
            assert_eq!(metrics.fallback_queries, 0);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].0, "doc-0000");
            assert_eq!(found[0].1.len(), MAX_DATABASE_BACKLINK_CANDIDATES);
            let expected = doc_candidates_limited(
                "target-doc",
                "doc-0000",
                &snapshots[0].bin,
                MAX_DATABASE_BACKLINK_CANDIDATES,
            );
            assert_eq!(found[0].1, expected);
        }
    }

    #[tokio::test]
    async fn sparse_large_store_ab_compares_sqlite_queries_and_read_bytes() {
        let cases = [
            ("zero_hits_2000", 2000usize, vec![]),
            ("few_hits_2000", 2000usize, vec![123usize, 1450, 1999]),
        ];
        for (label, doc_count, hit_indices) in cases {
            let storage = SqliteDocStorage::new(":memory:");
            storage.connect().await.expect("connect");
            let mut ids = Vec::with_capacity(doc_count);
            let mut snapshots = Vec::with_capacity(doc_count);
            for idx in 0..doc_count {
                let id = format!("doc-{idx:04}");
                let bin = if hit_indices.contains(&idx) {
                    make_page_update(&id, Some("target-doc"), 2, idx as u64 + 1)
                } else {
                    make_page_update(&id, None, 0, idx as u64 + 1)
                };
                ids.push(id.clone());
                snapshots.push(DocRecord {
                    doc_id: id,
                    bin,
                    timestamp: millis_to_naive_utc(1_000),
                });
            }
            storage
                .set_doc_snapshots_batch(&snapshots)
                .await
                .expect("seed");

            let (legacy_found, legacy_metrics) =
                legacy_scan_store_database_candidates(&storage, "target-doc", &ids).await;
            let (batch_found, batch_metrics) =
                scan_store_database_candidates(&storage, "target-doc", &ids).await;
            assert_eq!(batch_found, legacy_found, "{label}");
            assert_eq!(
                legacy_metrics.fallback_queries, doc_count,
                "legacy must issue one query per doc"
            );
            assert_eq!(
                batch_metrics.batch_queries,
                doc_count.div_ceil(DATABASE_BACKLINK_SQLITE_BATCH_SIZE)
            );
            assert_eq!(batch_metrics.fallback_queries, 0);
            assert_eq!(
                batch_metrics.total_read_bytes,
                legacy_metrics.total_read_bytes
            );
            eprintln!(
                "AB[{label}]: legacy_queries={} batch_queries={} legacy_peak_bytes={} batch_peak_bytes={} total_read_bytes={}",
                legacy_metrics.fallback_queries,
                batch_metrics.batch_queries,
                legacy_metrics.peak_batch_bytes,
                batch_metrics.peak_batch_bytes,
                batch_metrics.total_read_bytes,
            );
        }
    }
}
