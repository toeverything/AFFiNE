//! Splicing the edits of the database inline input into the live `Y.Text` it edits.

use blocksuite_editor::rich_text::TextBiIndex;
use blocksuite_playground_doc::session::PageDocSession;
use y_octo::{Any, SessionReadValue, SessionValue, TextDeltaOp, TextInsert, TypePath, TypeTarget};

use crate::PlaygroundView;

use super::inline::DatabaseInlineTarget;

impl PlaygroundView {
    /// Splice `(start, delete_len, insert)` UTF-16 units into the live `Y.Text` of
    /// [`DatabaseInlineTarget::live_text`]. Returns whether the document changed.
    pub(super) fn splice_database_input(
        &mut self,
        target: &DatabaseInlineTarget,
        (start, del, insert): (usize, usize, &str),
        now_ms: u64,
    ) -> bool {
        if let DatabaseInlineTarget::RecordBody {
            row_id, child_id, ..
        } = target
        {
            return self.splice_record_note(row_id, child_id, start, del, insert, now_ms);
        }
        if let DatabaseInlineTarget::DatabaseTitle { block_id } = target {
            return self.page_mut().is_ok_and(|page| {
                splice_title(page, block_id, start as u64, del as u64, insert, now_ms)
            });
        }
        let Some((block_id, row_id, column_id, is_title)) = target.live_text() else {
            return false;
        };
        self.page_mut().is_ok_and(|page| {
            let res = if is_title {
                page.splice_database_row_title(
                    block_id,
                    row_id,
                    start as u64,
                    del as u64,
                    insert,
                    now_ms,
                )
            } else {
                page.splice_database_cell_text(
                    block_id,
                    row_id,
                    column_id,
                    start as u64,
                    del as u64,
                    insert,
                    now_ms,
                )
            };
            res.ok().flatten().is_some()
        })
    }
}

fn splice_title(
    page: &mut PageDocSession,
    block_id: &str,
    start: u64,
    len: u64,
    insert: &str,
    now_ms: u64,
) -> bool {
    let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
    let field = page.inner().get_map_value(&block, "prop:title");
    let mut title = match field {
        Ok(Some(SessionReadValue::Text(_))) => {
            return page
                .splice_block_title_text(block_id, start, len, insert, now_ms)
                .ok()
                .flatten()
                .is_some();
        }
        Ok(Some(SessionReadValue::Any(Any::String(title)))) => title,
        Ok(None | Some(SessionReadValue::Any(Any::Null))) => String::new(),
        _ => return false,
    };
    let index = TextBiIndex::new(&title);
    let first = index.utf16_to_utf8_clamped(start);
    let end = index.utf16_to_utf8_clamped(start.saturating_add(len));
    title.replace_range(first..end, insert);
    let delta = if title.is_empty() {
        Vec::new()
    } else {
        vec![TextDeltaOp::Insert {
            insert: TextInsert::Text(title),
            format: None,
        }]
    };
    page.set_block_prop(block_id, "prop:title", SessionValue::Text(delta), now_ms)
        .ok()
        .flatten()
        .is_some()
}
