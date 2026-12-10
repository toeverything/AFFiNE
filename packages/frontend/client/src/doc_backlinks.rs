//! Rows of `affine:database` blocks that link to a document, as `0.27.5`
//! `DocDatabaseBacklinksService` finds them, and edits of the cells of such a row.
//!
//! The functions read the Yjs V1 state of one document at a time and keep no cache, so a host
//! decides which documents it reads and when.

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, BlockNode, DatabaseCellValue, DatabaseColumn, DatabaseData},
    schema::DatabaseCellSpec,
    session::PageDocSession,
};

/// Column types that the rows show, as `0.27.5` `DatabaseRendererTypes` lists them.
pub const DATABASE_BACKLINK_CELL_TYPES: [&str; 8] = [
    "rich-text",
    "checkbox",
    "date",
    "number",
    "link",
    "progress",
    "select",
    "multi-select",
];

/// Search limit of `0.27.5` `DocsSearchService::watchDatabasesTo`.
pub const MAX_DATABASE_BACKLINK_CANDIDATES: usize = 100;

/// One row of an `affine:database` block that links to a document.
#[derive(Clone, Debug, PartialEq)]
pub struct DatabaseBacklinkRow {
    pub doc_id: String,
    pub database_id: String,
    pub database_name: String,
    pub row_id: String,
    /// The shown columns and the values of the row in them, sorted by column name.
    pub cells: Vec<(DatabaseColumn, DatabaseCellValue)>,
}

impl DatabaseBacklinkRow {
    /// `<doc_id>/<database_id>/<row_id>`, unique among the rows of one document.
    pub fn key(&self) -> String {
        format!("{}/{}/{}", self.doc_id, self.database_id, self.row_id)
    }

    /// The cells of this row as `snapshot` of its document holds them, or `None` when the
    /// database or its row left the document.
    pub fn read_cells(
        &self,
        snapshot: &blocksuite_playground_doc::read::PageSnapshot,
    ) -> Option<Vec<(DatabaseColumn, DatabaseCellValue)>> {
        let database = snapshot.block(&self.database_id)?;
        let BlockContent::Database(data) = &database.content else {
            return None;
        };
        database
            .children
            .iter()
            .any(|row| row.id == self.row_id)
            .then(|| shown_cells(data, &self.row_id))
    }
}

/// Sort key of a name: case-insensitive first, then the name itself.
fn name_key(name: &str) -> (String, &str) {
    (name.to_lowercase(), name)
}

/// The shown cells of `row_id` in `data`, sorted by column name.
fn shown_cells(data: &DatabaseData, row_id: &str) -> Vec<(DatabaseColumn, DatabaseCellValue)> {
    let mut cells: Vec<_> = data
        .columns
        .iter()
        .filter(|column| DATABASE_BACKLINK_CELL_TYPES.contains(&column.column_type.as_str()))
        .map(|column| {
            let value = data.cell(row_id, &column.id).cloned();
            (column.clone(), value.unwrap_or(DatabaseCellValue::Null))
        })
        .collect();
    cells.sort_by(|(a, _), (b, _)| name_key(&a.name).cmp(&name_key(&b.name)));
    cells
}

/// Whether `row` itself references `target`, with or without a `?` or `#` part after the
/// document ID: a linked or synced document, or a `LinkedPage` reference in the text of a
/// paragraph, list, or code block, the blocks whose text the `0.27.5` block index reads.
fn row_references(row: &BlockNode, target: &str) -> bool {
    let matches_target = |id: &str| id.trim().split(['?', '#']).next() == Some(target);
    match &row.content {
        BlockContent::EmbedLinkedDoc { page_id, .. }
        | BlockContent::EmbedSyncedDoc { page_id, .. } => matches_target(page_id),
        BlockContent::Paragraph { .. } | BlockContent::List { .. } | BlockContent::Code { .. } => {
            row.props
                .get("prop:text")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|ops| {
                    ops.iter().any(|op| {
                        op.pointer("/attributes/reference/pageId")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(matches_target)
                    })
                })
        }
        _ => false,
    }
}

/// The flavour that a database block stores, as UTF-8 in the Yjs state of its document.
const DATABASE_FLAVOUR: &[u8] = b"affine:database";

/// The candidates of one document in block order: a linked row, or `None` for a linked row of
/// the target itself or of a database without a shown column. Each counts toward the limit.
pub type DocCandidates = Vec<Option<DatabaseBacklinkRow>>;

/// Whether the Yjs state `update_v1` can hold a database row that references `target`. The
/// state stores the document ID and the database flavour as UTF-8, so a document without both
/// needs no decode.
pub fn may_reference(target: &str, update_v1: &[u8]) -> bool {
    let contains = |needle: &[u8]| update_v1.windows(needle.len()).any(|bytes| bytes == needle);
    !target.is_empty() && contains(target.as_bytes()) && contains(DATABASE_FLAVOUR)
}

/// The candidates of document `doc_id` for `target`, read from its Yjs state, at most
/// [`MAX_DATABASE_BACKLINK_CANDIDATES`]. A row of the target itself counts but does not show, as
/// `0.27.5` drops it, and a row shows only when its database has a column of a shown type.
pub fn doc_candidates(target: &str, doc_id: &str, update_v1: &[u8]) -> DocCandidates {
    if !may_reference(target, update_v1) {
        return Vec::new();
    }
    let Some(snapshot) = PageDocSession::new(doc_id, 1).ok().and_then(|mut page| {
        page.apply_remote_update_v1(update_v1).ok()?;
        page.read_page_snapshot().ok()
    }) else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    let blocks = snapshot.root.iter().chain(&snapshot.detached);
    for database in blocks.flat_map(BlockNode::walk) {
        let BlockContent::Database(data) = &database.content else {
            continue;
        };
        for row in &database.children {
            if candidates.len() == MAX_DATABASE_BACKLINK_CANDIDATES {
                return candidates;
            }
            if !row_references(row, target) {
                continue;
            }
            let cells = (doc_id != target)
                .then(|| shown_cells(data, &row.id))
                .filter(|cells| !cells.is_empty());
            candidates.push(cells.map(|cells| DatabaseBacklinkRow {
                doc_id: doc_id.to_owned(),
                database_id: database.id.clone(),
                database_name: data.title.plain.clone(),
                row_id: row.id.clone(),
                cells,
            }));
        }
    }
    candidates
}

/// A search for the database rows that link to one document. Feed it the documents in a
/// stable order; it stops after [`MAX_DATABASE_BACKLINK_CANDIDATES`] candidates.
#[derive(Debug)]
pub struct DatabaseBacklinkScan {
    target: String,
    candidates: usize,
    rows: Vec<DatabaseBacklinkRow>,
}

impl DatabaseBacklinkScan {
    pub fn new(target: &str) -> Self {
        Self {
            target: target.to_owned(),
            candidates: 0,
            rows: Vec::new(),
        }
    }

    /// Whether the search found as many candidates as it keeps.
    pub fn is_full(&self) -> bool {
        self.candidates >= MAX_DATABASE_BACKLINK_CANDIDATES
    }

    /// Read the candidates of document `doc_id` from its Yjs state.
    pub fn scan_update(&mut self, doc_id: &str, update_v1: &[u8]) {
        if !self.is_full() {
            let candidates = doc_candidates(&self.target, doc_id, update_v1);
            self.push(candidates);
        }
    }

    /// Take the candidates of one document, read before, up to the limit.
    pub fn push(&mut self, candidates: DocCandidates) {
        for candidate in candidates {
            if self.is_full() {
                return;
            }
            self.candidates += 1;
            self.rows.extend(candidate);
        }
    }

    /// The rows outside templates, sorted by database name, as `0.27.5` filters and sorts the
    /// candidates.
    pub fn into_rows(self, is_template: impl Fn(&str) -> bool) -> Vec<DatabaseBacklinkRow> {
        let mut rows: Vec<_> = self
            .rows
            .into_iter()
            .filter(|row| !is_template(&row.doc_id))
            .collect();
        rows.sort_by(|a, b| name_key(&a.database_name).cmp(&name_key(&b.database_name)));
        rows
    }
}

/// A value written to one cell of a database row.
#[derive(Clone, Debug, PartialEq)]
pub enum DatabaseCellEdit {
    /// Replace the plain text of a `rich-text` cell. Only the changed range is spliced, so
    /// marks and references outside it stay.
    RichText(String),
    /// Add or remove one option of a `multi-select` cell.
    ToggleOption(String),
    /// Replace the cell value.
    Value(DatabaseCellSpec),
}

/// The UTF-16 `(start, delete, insert)` splice that turns `old` into `new`.
fn utf16_splice(old: &str, new: &str) -> (u64, u64, String) {
    let old: Vec<char> = old.chars().collect();
    let new: Vec<char> = new.chars().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let utf16 = |chars: &[char]| chars.iter().map(|c| c.len_utf16() as u64).sum::<u64>();
    (
        utf16(&old[..prefix]),
        utf16(&old[prefix..old.len() - suffix]),
        new[prefix..new.len() - suffix].iter().collect(),
    )
}

/// Write `edit` to the cell of column `column_id` of `row` in `page`, the session of the
/// document of the row, as one atomic CRDT transaction. Returns whether the document changed.
pub fn edit_database_backlink_cell(
    page: &mut PageDocSession,
    row: &DatabaseBacklinkRow,
    column_id: &str,
    edit: DatabaseCellEdit,
    now_ms: u64,
) -> DocResult<bool> {
    let (database, row_id) = (row.database_id.as_str(), row.row_id.as_str());
    let written = match edit {
        DatabaseCellEdit::RichText(text) => {
            let snapshot = page.read_page_snapshot()?;
            let current = match snapshot.block(database).map(|node| &node.content) {
                Some(BlockContent::Database(data)) => data
                    .cell(row_id, column_id)
                    .and_then(DatabaseCellValue::as_str)
                    .map(str::to_owned),
                _ => None,
            };
            let (start, delete, insert) = utf16_splice(current.as_deref().unwrap_or(""), &text);
            if delete == 0 && insert.is_empty() {
                return Ok(false);
            }
            page.stop_capturing()?;
            let written = page.splice_database_cell_text(
                database, row_id, column_id, start, delete, &insert, now_ms,
            )?;
            page.stop_capturing()?;
            written
        }
        DatabaseCellEdit::ToggleOption(option) => {
            page.toggle_database_multi_select_option(database, row_id, column_id, &option, now_ms)?
        }
        DatabaseCellEdit::Value(value) => {
            page.set_database_cell_value(database, row_id, column_id, value, now_ms)?
        }
    };
    Ok(written.is_some())
}

#[cfg(test)]
mod tests {
    use super::{
        DatabaseBacklinkScan, MAX_DATABASE_BACKLINK_CANDIDATES, may_reference, utf16_splice,
    };

    #[test]
    fn only_states_with_the_target_and_a_database_decode() {
        // `(state, may hold a linked database row)`.
        for (state, expected) in [
            (&b"..doc-arch..affine:database.."[..], true),
            (b"..doc-arch..affine:paragraph..", false),
            (b"..affine:database..", false),
        ] {
            assert_eq!(may_reference("doc-arch", state), expected, "{state:?}");
        }
        assert!(!may_reference("", b"affine:database"));
    }

    #[test]
    fn a_scan_keeps_candidates_up_to_the_limit_across_documents() {
        let mut scan = DatabaseBacklinkScan::new("doc-arch");
        scan.push(vec![None; MAX_DATABASE_BACKLINK_CANDIDATES - 1]);
        assert!(!scan.is_full());
        scan.push(vec![None; 2]);
        assert!(scan.is_full());
        assert!(scan.into_rows(|_| false).is_empty());
    }

    #[test]
    fn splices_replace_only_the_changed_utf16_range() {
        // `(old, new, splice)`.
        for (old, new, expected) in [
            ("Draft", "Draft", (5, 0, "")),
            ("Draft", "Drafts", (5, 0, "s")),
            ("Draft", "Graft", (0, 1, "G")),
            ("a😀b", "ab", (1, 2, "")),
            ("", "New", (0, 0, "New")),
        ] {
            assert_eq!(
                utf16_splice(old, new),
                (expected.0, expected.1, expected.2.to_owned()),
                "{old:?} -> {new:?}"
            );
        }
    }
}
