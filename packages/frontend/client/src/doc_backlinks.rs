//! Rows of `affine:database` blocks that link to a document, as `0.27.5`
//! `DocDatabaseBacklinksService` finds them, and edits of the cells of such a row.
//!
//! The functions read the Yjs V1 state of one document at a time and keep no cache, so a host
//! decides which documents it reads and when.

use std::cell::Cell;

use blocksuite_playground_doc::{
    DocResult,
    read::{
        BlockContent, BlockNode, DatabaseCellValue, DatabaseColumn, DatabaseData, PageSnapshot,
    },
    schema::DatabaseCellSpec,
    session::PageDocSession,
};
use unicode_normalization::UnicodeNormalization;

thread_local! {
    static SHOWN_CELLS_CALLS: Cell<u64> = const { Cell::new(0) };
}

/// Number of `shown_cells` projections executed on the current thread so far.
pub fn shown_cells_calls() -> u64 {
    SHOWN_CELLS_CALLS.with(Cell::get)
}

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

/// Metadata of one row of an `affine:database` block that links to a document, without its
/// cells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseBacklinkRowMeta {
    pub doc_id: String,
    pub database_id: String,
    pub database_name: String,
    pub row_id: String,
}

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

/// `<doc_id>/<database_id>/<row_id>`, unique among the rows of one document.
pub fn row_key(doc_id: &str, database_id: &str, row_id: &str) -> String {
    format!("{doc_id}/{database_id}/{row_id}")
}

impl DatabaseBacklinkRow {
    /// `<doc_id>/<database_id>/<row_id>`, unique among the rows of one document.
    pub fn key(&self) -> String {
        row_key(&self.doc_id, &self.database_id, &self.row_id)
    }

    /// The cells of this row as `snapshot` of its document holds them, or `None` when the
    /// database or its row left the document.
    pub fn read_cells(
        &self,
        snapshot: &PageSnapshot,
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

/// A sort key for Latin names. It compares base letters, accents, and case in that order.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NameKey {
    base: String,
    accents: String,
    upper: Vec<bool>,
}

impl NameKey {
    pub fn new(name: &str) -> Self {
        let normalized;
        let name = if name.is_ascii() {
            name
        } else {
            normalized = name.nfc().collect::<String>();
            &normalized
        };
        let accents = name.to_lowercase();
        let mut base = String::with_capacity(accents.len());
        for c in accents.chars() {
            push_base_letters(&mut base, c);
        }
        Self {
            base,
            accents,
            upper: name.chars().map(char::is_uppercase).collect(),
        }
    }
}

/// Append the letters of lowercase `c` without accents.
fn push_base_letters(out: &mut String, c: char) {
    let base = match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ǻ' => "a",
        'æ' | 'ǽ' | 'ǣ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ǐ' => "i",
        'ĳ' => "ij",
        'ĵ' => "j",
        'ķ' | 'ĸ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' | 'ŋ' | 'ǹ' => "n",
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ǒ' | 'ǿ' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ſ' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ŧ' => "t",
        'þ' => "th",
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ǔ' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        // Combining accents, as after `İ` lowercases to `i̇`.
        '\u{300}'..='\u{36f}' => "",
        _ => {
            out.push(c);
            return;
        }
    };
    out.push_str(base);
}

/// Whether `data` has at least one column of a shown type.
pub fn has_shown_column(data: &DatabaseData) -> bool {
    data.columns
        .iter()
        .any(|column| DATABASE_BACKLINK_CELL_TYPES.contains(&column.column_type.as_str()))
}

/// The shown cells of `row_id` in `data`, sorted by column name.
pub fn shown_cells(data: &DatabaseData, row_id: &str) -> Vec<(DatabaseColumn, DatabaseCellValue)> {
    SHOWN_CELLS_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
    let mut cells: Vec<(NameKey, (DatabaseColumn, DatabaseCellValue))> = data
        .columns
        .iter()
        .filter(|column| DATABASE_BACKLINK_CELL_TYPES.contains(&column.column_type.as_str()))
        .map(|column| {
            let value = data.cell(row_id, &column.id).cloned();
            (
                NameKey::new(&column.name),
                (column.clone(), value.unwrap_or(DatabaseCellValue::Null)),
            )
        })
        .collect();
    crate::sort_slice_by(&mut cells, |(a, _), (b, _)| a.cmp(b));
    cells.into_iter().map(|(_, cell)| cell).collect()
}

/// Whether `row` itself references `target`, with or without a `?` or `#` part after the
/// document ID: a linked or synced document, or a `LinkedPage` reference in the text of a
/// paragraph, list, or code block, the blocks whose text the `0.27.5` block index reads.
pub fn row_references(row: &BlockNode, target: &str) -> bool {
    let matches_target = |id: &str| id.trim().split(['?', '#']).next() == Some(target);
    match &row.content {
        BlockContent::EmbedLinkedDoc { page_id, .. }
        | BlockContent::EmbedSyncedDoc { page_id, .. } => matches_target(page_id),
        BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
            text.referenced_page_ids().any(matches_target)
        }
        BlockContent::Code { .. } => row
            .props
            .get("prop:text")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|ops| {
                ops.iter().any(|op| {
                    op.pointer("/attributes/reference/pageId")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(matches_target)
                })
            }),
        _ => false,
    }
}

/// The flavour that a database block stores, as UTF-8 in the Yjs state of its document.
const DATABASE_FLAVOUR: &[u8] = b"affine:database";

/// The candidates of one document in block order: a linked row, or `None` for a linked row of
/// the target itself or of a database without a shown column. Each counts toward the limit.
pub type DocCandidates = Vec<Option<DatabaseBacklinkRow>>;

/// The row-metadata candidates of one document in block order: a linked row, or `None` for a
/// linked row of the target itself or of a database without a shown column. Each counts toward
/// the global limit.
pub type DocCandidateMetas = Vec<Option<DatabaseBacklinkRowMeta>>;

/// Whether the Yjs state `update_v1` can hold a database row that references `target`. The
/// state stores the document ID and the database flavour as UTF-8, so a document without both
/// needs no decode.
pub fn may_reference(target: &str, update_v1: &[u8]) -> bool {
    let contains = |needle: &[u8]| update_v1.windows(needle.len()).any(|bytes| bytes == needle);
    !target.is_empty() && contains(target.as_bytes()) && contains(DATABASE_FLAVOUR)
}

/// The row-metadata candidates of document `doc_id` for `target`, read from its decoded
/// `snapshot` without projecting `shown_cells`, stopping once `limit` candidates are found.
/// A row of the target itself counts but does not show, as `0.27.5` drops it, and a row shows
/// only when its database has a column of a shown type.
pub fn snapshot_candidate_metas(
    target: &str,
    doc_id: &str,
    snapshot: &PageSnapshot,
    limit: usize,
) -> DocCandidateMetas {
    if limit == 0 {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    let blocks = snapshot.root.iter().chain(&snapshot.detached);
    for database in blocks.flat_map(BlockNode::walk) {
        let BlockContent::Database(data) = &database.content else {
            continue;
        };
        let keep_rows = doc_id != target && has_shown_column(data);
        for row in &database.children {
            if candidates.len() == limit {
                return candidates;
            }
            if !row_references(row, target) {
                continue;
            }
            candidates.push(keep_rows.then(|| DatabaseBacklinkRowMeta {
                doc_id: doc_id.to_owned(),
                database_id: database.id.clone(),
                database_name: data.title.plain.clone(),
                row_id: row.id.clone(),
            }));
        }
    }
    candidates
}

/// The candidates of document `doc_id` for `target`, read from its decoded `snapshot`, stopping
/// once `limit` candidates are found and projecting `shown_cells` only for kept rows.
pub fn snapshot_candidates_limited(
    target: &str,
    doc_id: &str,
    snapshot: &PageSnapshot,
    limit: usize,
) -> DocCandidates {
    snapshot_candidate_metas(target, doc_id, snapshot, limit)
        .into_iter()
        .map(|candidate| {
            candidate.map(|meta| {
                let cells = match snapshot.block(&meta.database_id).map(|node| &node.content) {
                    Some(BlockContent::Database(data)) => shown_cells(data, &meta.row_id),
                    _ => Vec::new(),
                };
                DatabaseBacklinkRow {
                    doc_id: meta.doc_id,
                    database_id: meta.database_id,
                    database_name: meta.database_name,
                    row_id: meta.row_id,
                    cells,
                }
            })
        })
        .collect()
}

/// The candidates of document `doc_id` for `target`, read from its decoded `snapshot`, at most
/// [`MAX_DATABASE_BACKLINK_CANDIDATES`]. A row of the target itself counts but does not show, as
/// `0.27.5` drops it, and a row shows only when its database has a column of a shown type.
pub fn snapshot_candidates(target: &str, doc_id: &str, snapshot: &PageSnapshot) -> DocCandidates {
    snapshot_candidates_limited(target, doc_id, snapshot, MAX_DATABASE_BACKLINK_CANDIDATES)
}

/// The candidates of document `doc_id` for `target`, read from its Yjs state, stopping once
/// `limit` candidates are found.
pub fn doc_candidates_limited(
    target: &str,
    doc_id: &str,
    update_v1: &[u8],
    limit: usize,
) -> DocCandidates {
    if limit == 0 || !may_reference(target, update_v1) {
        return Vec::new();
    }
    let Some(snapshot) = PageDocSession::new(doc_id, 1).ok().and_then(|mut page| {
        page.apply_remote_update_v1(update_v1).ok()?;
        page.read_page_snapshot().ok()
    }) else {
        return Vec::new();
    };
    snapshot_candidates_limited(target, doc_id, &snapshot, limit)
}

/// The candidates of document `doc_id` for `target`, read from its Yjs state, at most
/// [`MAX_DATABASE_BACKLINK_CANDIDATES`]. A row of the target itself counts but does not show, as
/// `0.27.5` drops it, and a row shows only when its database has a column of a shown type.
pub fn doc_candidates(target: &str, doc_id: &str, update_v1: &[u8]) -> DocCandidates {
    doc_candidates_limited(target, doc_id, update_v1, MAX_DATABASE_BACKLINK_CANDIDATES)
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
        let remaining = MAX_DATABASE_BACKLINK_CANDIDATES.saturating_sub(self.candidates);
        if remaining > 0 {
            let candidates = doc_candidates_limited(&self.target, doc_id, update_v1, remaining);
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
        let mut rows: Vec<(NameKey, DatabaseBacklinkRow)> = self
            .rows
            .into_iter()
            .filter(|row| !is_template(&row.doc_id))
            .map(|row| (NameKey::new(&row.database_name), row))
            .collect();
        crate::sort_slice_by(&mut rows, |(a, _), (b, _)| a.cmp(b));
        rows.into_iter().map(|(_, row)| row).collect()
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
    /// Invert a `checkbox` cell.
    ToggleCheckbox,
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
    edit_database_backlink_cell_with_snapshot(page, None, row, column_id, edit, now_ms)
}

/// Write `edit` to the cell of column `column_id` of `row` in `page`, reusing `snapshot` when
/// already decoded. Returns whether the document changed.
pub fn edit_database_backlink_cell_with_snapshot(
    page: &mut PageDocSession,
    snapshot: Option<&PageSnapshot>,
    row: &DatabaseBacklinkRow,
    column_id: &str,
    edit: DatabaseCellEdit,
    now_ms: u64,
) -> DocResult<bool> {
    let (database, row_id) = (row.database_id.as_str(), row.row_id.as_str());
    let written = match edit {
        DatabaseCellEdit::RichText(text) => {
            let current = current_cell(page, snapshot, row, column_id)?;
            let current = current.as_ref().and_then(DatabaseCellValue::as_str);
            let (start, delete, insert) = utf16_splice(current.unwrap_or(""), &text);
            if delete == 0 && insert.is_empty() {
                return Ok(false);
            }
            let _ = page.stop_capturing();
            let written = page.splice_database_cell_text(
                database, row_id, column_id, start, delete, &insert, now_ms,
            );
            let _ = page.stop_capturing();
            written?
        }
        DatabaseCellEdit::ToggleOption(option) => {
            page.toggle_database_multi_select_option(database, row_id, column_id, &option, now_ms)?
        }
        DatabaseCellEdit::ToggleCheckbox => {
            let current = current_cell(page, snapshot, row, column_id)?;
            let checked = current.is_some_and(|value| value.as_bool() == Some(true));
            let value = DatabaseCellSpec::Bool(!checked);
            page.set_database_cell_value(database, row_id, column_id, value, now_ms)?
        }
        DatabaseCellEdit::Value(value) => {
            page.set_database_cell_value(database, row_id, column_id, value, now_ms)?
        }
    };
    Ok(written.is_some())
}

/// The value of the cell in `snapshot`, or else in `page`.
fn current_cell(
    page: &PageDocSession,
    snapshot: Option<&PageSnapshot>,
    row: &DatabaseBacklinkRow,
    column_id: &str,
) -> DocResult<Option<DatabaseCellValue>> {
    let decoded;
    let snapshot = match snapshot {
        Some(snapshot) => snapshot,
        None => {
            decoded = page.read_page_snapshot()?;
            &decoded
        }
    };
    let block = snapshot.block(&row.database_id);
    Ok(match block.map(|node| &node.content) {
        Some(BlockContent::Database(data)) => data.cell(&row.row_id, column_id).cloned(),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::{
        client_id_from_seed,
        schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        session::PageDocSession,
    };
    use serde_json::json;

    use super::{
        DatabaseBacklinkScan, MAX_DATABASE_BACKLINK_CANDIDATES, NameKey, doc_candidates,
        may_reference, shown_cells_calls, snapshot_candidate_metas, utf16_splice,
    };

    fn make_db_doc(
        doc_id: &str,
        db_title: &str,
        target: &str,
        row_count: usize,
        seed: u64,
    ) -> Vec<u8> {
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
        page.add_block(
            "db-1",
            BlockSpec::Database(DatabaseSpec {
                title: db_title.into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "col-z".into(),
                        column_type: "rich-text".into(),
                        name: "Zebra".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-a".into(),
                        column_type: "rich-text".into(),
                        name: "á".into(),
                        data: json!({}),
                    },
                ],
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
        for idx in 0..row_count {
            page.add_block(
                &format!("row-{idx}"),
                BlockSpec::EmbedLinkedDoc {
                    page_id: target.into(),
                    style: "horizontal".into(),
                    caption: String::new(),
                },
                Some("db-1"),
                None,
                4 + idx as u64,
            )
            .expect("row");
        }
        page.encode_update_v1().expect("encode")
    }

    #[test]
    fn name_key_normalizes_latin_accents_and_orders_base_accent_case() {
        assert_eq!(NameKey::new("Å"), NameKey::new("A\u{030a}"));
        assert_eq!(NameKey::new("é"), NameKey::new("e\u{0301}"));
        assert_eq!(NameKey::new("Ḃ"), NameKey::new("B\u{0307}"));
        assert!(NameKey::new("a") < NameKey::new("A"));
        assert!(NameKey::new("A") < NameKey::new("á"));
        assert!(NameKey::new("á") < NameKey::new("b"));
    }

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
    fn scan_filters_templates_skips_self_references_and_caps_at_hundred_candidates() {
        const TARGET: &str = "doc-target";
        // 99 self-referencing candidates + 1 live candidate + 1 over-limit candidate.
        let self_99 = make_db_doc(
            TARGET,
            "Self",
            TARGET,
            MAX_DATABASE_BACKLINK_CANDIDATES - 1,
            1,
        );
        let live_1 = make_db_doc("doc-live", "á-DB", TARGET, 1, 2);
        let extra_1 = make_db_doc("doc-extra", "a-Extra", TARGET, 1, 3);
        let mut scan = DatabaseBacklinkScan::new(TARGET);
        scan.scan_update(TARGET, &self_99);
        assert!(!scan.is_full());
        scan.scan_update("doc-live", &live_1);
        assert!(scan.is_full());
        scan.scan_update("doc-extra", &extra_1);
        let rows = scan.into_rows(|_| false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].doc_id, "doc-live");
        assert_eq!(rows[0].cells[0].0.name, "á");
        assert_eq!(rows[0].cells[1].0.name, "Zebra");

        // 100 self-referencing candidates exhaust the budget before any live row shows.
        let self_100 = make_db_doc(TARGET, "Self", TARGET, MAX_DATABASE_BACKLINK_CANDIDATES, 4);
        let mut full_scan = DatabaseBacklinkScan::new(TARGET);
        full_scan.scan_update(TARGET, &self_100);
        assert!(full_scan.is_full());
        full_scan.scan_update("doc-live", &live_1);
        assert!(full_scan.into_rows(|_| false).is_empty());

        // Templates are filtered out after candidate collection and rows sort by NameKey.
        let tpl = make_db_doc("doc-tpl", "A-Template", TARGET, 1, 5);
        let live_b = make_db_doc("doc-b", "B-Board", TARGET, 1, 6);
        let mut tpl_scan = DatabaseBacklinkScan::new(TARGET);
        tpl_scan.push(doc_candidates(TARGET, "doc-live", &live_1));
        tpl_scan.push(doc_candidates(TARGET, "doc-tpl", &tpl));
        tpl_scan.push(doc_candidates(TARGET, "doc-b", &live_b));
        let names: Vec<_> = tpl_scan
            .into_rows(|id| id == "doc-tpl")
            .into_iter()
            .map(|r| r.database_name)
            .collect();
        assert_eq!(names, ["á-DB", "B-Board"]);

        // Metadata traversal respects the remaining quota and never projects shown_cells.
        let mut live_page = PageDocSession::new("doc-live", client_id_from_seed(7)).expect("page");
        live_page.apply_remote_update_v1(&live_1).expect("apply");
        let snap = live_page.read_page_snapshot().expect("snapshot");
        let before_cells = shown_cells_calls();
        assert!(snapshot_candidate_metas(TARGET, "doc-live", &snap, 0).is_empty());
        assert_eq!(
            snapshot_candidate_metas(TARGET, "doc-live", &snap, 1).len(),
            1
        );
        assert_eq!(shown_cells_calls(), before_cells);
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
