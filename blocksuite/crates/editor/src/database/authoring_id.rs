use std::collections::HashSet;

use blocksuite_playground_doc::{read::DatabaseData, session::PageDocSession};

/// Generate a collision-free identifier scoped to `page.client_id()` and verified against all
/// existing column, option, view, and row identifiers in `data` (plus page blocks for `"row"`).
/// It borrows the identifiers and looks each candidate row up in the `blocks` map, so it copies
/// no identifier and decodes no page snapshot.
pub(super) fn fresh_database_id(
    page: &PageDocSession,
    data: &DatabaseData,
    prefix: &str,
) -> String {
    let mut ids = DatabaseIdAllocator::new(page, data);
    loop {
        let candidate = ids.next(prefix);
        if prefix != "row"
            || !page
                .inner()
                .get_map_value(page.blocks_target(), &candidate)
                .is_ok_and(|value| value.is_some())
        {
            return candidate;
        }
    }
}

pub(super) struct DatabaseIdAllocator<'a> {
    used: HashSet<&'a str>,
    client_id: u64,
    seq: u64,
}

impl<'a> DatabaseIdAllocator<'a> {
    pub(super) fn new(page: &PageDocSession, data: &'a DatabaseData) -> Self {
        let mut used: HashSet<&str> = HashSet::new();
        for col in &data.columns {
            used.insert(&col.id);
            if let Some(opts) = col.data.get("options").and_then(|v| v.as_array()) {
                used.extend(
                    opts.iter()
                        .filter_map(|opt| opt.get("id").and_then(|v| v.as_str())),
                );
            }
        }
        used.extend(data.views.iter().map(|view| view.id.as_str()));
        used.extend(data.rows.iter().map(|row| row.row_id.as_str()));
        Self {
            used,
            client_id: page.client_id(),
            seq: page.revision().saturating_add(1),
        }
    }

    pub(super) fn next(&mut self, prefix: &str) -> String {
        loop {
            let candidate = format!("{prefix}-{:x}-{:x}", self.client_id, self.seq);
            self.seq = self.seq.wrapping_add(1);
            if !self.used.contains(candidate.as_str()) {
                return candidate;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
    };

    use super::fresh_database_id;
    use crate::database::tests::tagged_database_page;

    #[test]
    fn fresh_row_id_skips_rows_and_page_blocks() {
        let paragraph = || BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: String::new(),
        };
        for rows in [10, 100, 1_000] {
            let mut page = tagged_database_page(rows);
            // One paragraph moves the revision by `step`; the next one moves it by the same
            // step, so it can take the first candidate of the revision it leaves behind.
            let before = page.revision();
            page.add_block("spacer", paragraph(), Some("n"), None, 8)
                .unwrap();
            let step = page.revision() - before;
            let taken = format!(
                "row-{:x}-{:x}",
                page.client_id(),
                page.revision() + step + 1
            );
            page.add_block(taken.clone(), paragraph(), Some("n"), None, 9)
                .unwrap();
            let first = format!("row-{:x}-{:x}", page.client_id(), page.revision() + 1);
            assert_eq!(first, taken, "{rows} rows");
            let snap = page.read_page_snapshot().unwrap();
            let Some(BlockContent::Database(data)) = snap.block("db").map(|b| &b.content) else {
                panic!("database block");
            };
            let id = fresh_database_id(&page, data, "row");
            assert_ne!(id, taken, "{rows} rows");
            assert!(snap.block(&id).is_none(), "{rows} rows: {id}");
        }
    }
}
