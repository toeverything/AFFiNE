//! Edits of the cells of the database rows of `Doc Info`, and the read of the rows in documents
//! that only the store of the connected workspace holds.

#[cfg(not(target_family = "wasm"))]
use std::sync::{Arc, Mutex};

use affine_client::doc_backlinks::{
    DatabaseBacklinkRow, DatabaseCellEdit, edit_database_backlink_cell,
};
#[cfg(not(target_family = "wasm"))]
use affine_client::doc_backlinks::{MAX_DATABASE_BACKLINK_CANDIDATES, doc_candidates};
use blocksuite_playground_doc::{session::PageDocSession, try_random_client_id};
#[cfg(not(target_family = "wasm"))]
use ui::Context;

use crate::MobileShellView;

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
            .database_progress_edit(index, column, percent)
            .is_some_and(|(row, column, edit)| {
                self.write_database_cell(&row, &column, edit, now_ms)
            })
    }

    /// The time that a document edit stores: the host clock of the connected workspace, else
    /// the start of today on the scheduler clock.
    fn doc_edit_time_ms(&self, now_ms: f64) -> i64 {
        #[cfg(not(target_family = "wasm"))]
        if let Some(connection) = &self.connection {
            return (connection.now_ms)();
        }
        crate::views::journal_day_start_ms(&self.state.today_date)
            .saturating_add(now_ms.max(0.0) as i64)
    }

    /// Write `edit` to cell `column` of `row` in the document of the row as one atomic CRDT
    /// transaction, through the cached document state that the bridge commits like an editor
    /// edit. The shell keeps no undo history for that document. A document that only the store
    /// holds loads first. Returns whether the document changed.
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
        let edit_ms = self.doc_edit_time_ms(now_ms);
        #[cfg(not(target_family = "wasm"))]
        if !self
            .state
            .active_workspace()
            .doc_crdt_updates()
            .contains_key(&row.doc_id)
        {
            self.cache_connected_doc(&row.doc_id, edit_ms);
        }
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
                    let mut found = Vec::new();
                    let mut count = 0;
                    for id in ids {
                        if count >= MAX_DATABASE_BACKLINK_CANDIDATES {
                            break;
                        }
                        let stored = runtime.block_on(store.storage().get_doc_readonly(&id));
                        let Ok(Some(record)) = stored else {
                            continue;
                        };
                        let candidates = doc_candidates(&target, &id, &record.bin);
                        if !candidates.is_empty() {
                            count += candidates.len();
                            found.push((id, candidates));
                        }
                    }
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
