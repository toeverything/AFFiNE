use std::collections::BTreeMap;

use serde_json::Value as JsonValue;
use y_octo::{Any, SessionReadValue, TypeIdentity, TypeTarget};

use crate::DocResult;

use super::{BlockContent, RawBlock, RichText, SnapshotReader, number, string};

pub(super) fn skip_prop_export(flavour: &str, key: &str, value: &SessionReadValue) -> bool {
    if super::block_lookup::trimmed_prop_bit(flavour, key, value).is_some() {
        return true;
    }
    match flavour {
        "affine:surface" => key == "prop:elements",
        "affine:database" => {
            (key == "prop:title" && matches!(value, SessionReadValue::Text(_)))
                || (key == "prop:cells" && matches!(value, SessionReadValue::Map(_)))
        }
        "affine:table" => {
            (key == "prop:cells" && matches!(value, SessionReadValue::Map(_)))
                || (TableData::is_flat_cell_text_key(key)
                    && matches!(value, SessionReadValue::Text(_)))
        }
        _ => false,
    }
}

impl RichText {
    /// Export this rich text's coalesced insert delta as normalized BlockSuite JSON.
    pub fn to_delta_json(&self) -> JsonValue {
        crate::session::PageDocSession::export_delta_ops_to_json(&self.delta, false)
    }

    /// Iterate over `attributes.reference.pageId` strings carried by insert ops in this delta.
    pub fn referenced_page_ids(&self) -> impl Iterator<Item = &str> {
        self.delta.iter().filter_map(|op| {
            let y_octo::TextDeltaOp::Insert {
                format: Some(attrs),
                ..
            } = op
            else {
                return None;
            };
            let Some(Any::Object(reference)) = attrs.get("reference") else {
                return None;
            };
            match reference.get("pageId") {
                Some(Any::String(page_id)) => Some(page_id.as_str()),
                _ => None,
            }
        })
    }
}

/// Shared flat-vs-nested storage detection for `affine:table` so readers (`read_table`) and
/// writers (`table_cell.rs`) always agree even on hybrid tables with extra flat metadata keys
/// such as `prop:cells.r0:c0.backgroundColor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TableStorageMode {
    pub(crate) flat_rows: bool,
    pub(crate) flat_cols: bool,
    pub(crate) flat_cells: bool,
}

pub(crate) fn detect_table_storage_mode<'a>(
    keys: impl IntoIterator<Item = &'a str>,
) -> TableStorageMode {
    let mut mode = TableStorageMode {
        flat_rows: false,
        flat_cols: false,
        flat_cells: false,
    };
    for key in keys {
        if TableData::parse_flat_row_key(key).is_some() {
            mode.flat_rows = true;
        } else if TableData::parse_flat_column_key(key).is_some() {
            mode.flat_cols = true;
        } else if TableData::is_flat_cell_text_key(key) {
            mode.flat_cells = true;
        }
    }
    mode
}

/// One row descriptor inside an `affine:table` block.
#[derive(Debug, Clone, PartialEq)]
pub struct TableRow {
    pub row_id: String,
    pub order: String,
    pub background_color: Option<String>,
}

/// One column descriptor inside an `affine:table` block.
#[derive(Debug, Clone, PartialEq)]
pub struct TableColumn {
    pub column_id: String,
    pub order: String,
    pub width: Option<f64>,
    pub background_color: Option<String>,
}

/// One cell value inside an `affine:table` block, keyed by `"{row_id}:{column_id}"`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TableCell {
    pub text: RichText,
}

/// Typed `affine:table` content read from `prop:rows`, `prop:columns`, and `prop:cells`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TableData {
    pub rows: Vec<TableRow>,
    pub columns: Vec<TableColumn>,
    pub cells: BTreeMap<(String, String), TableCell>,
}

impl TableData {
    /// Parse a valid flat row descriptor key `prop:rows.<id>.<field>`.
    pub(crate) fn parse_flat_row_key(key: &str) -> Option<(&str, &str)> {
        let (row_key, field) = key.strip_prefix("prop:rows.")?.rsplit_once('.')?;
        (!row_key.is_empty() && matches!(field, "rowId" | "order" | "backgroundColor"))
            .then_some((row_key, field))
    }

    /// Parse a valid flat column descriptor key `prop:columns.<id>.<field>`.
    pub(crate) fn parse_flat_column_key(key: &str) -> Option<(&str, &str)> {
        let (col_key, field) = key.strip_prefix("prop:columns.")?.rsplit_once('.')?;
        (!col_key.is_empty() && matches!(field, "columnId" | "order" | "width" | "backgroundColor"))
            .then_some((col_key, field))
    }

    /// Parse a valid flat row or column descriptor key.
    pub(crate) fn parse_flat_axis_key(key: &str, row: bool) -> Option<(&str, &str)> {
        if row {
            Self::parse_flat_row_key(key)
        } else {
            Self::parse_flat_column_key(key)
        }
    }

    /// Parse a valid flat cell key `prop:cells.<row>:<col>.<field>` with non-empty axis IDs.
    pub(crate) fn parse_flat_cell_key(key: &str) -> Option<(&str, &str, &str)> {
        let (cell_key, field) = key.strip_prefix("prop:cells.")?.rsplit_once('.')?;
        let (row_id, col_id) = cell_key.split_once(':')?;
        (!row_id.is_empty() && !col_id.is_empty()).then_some((row_id, col_id, field))
    }

    /// Return true when `key` is a valid flat cell text key `prop:cells.<row>:<col>.text`.
    pub(crate) fn is_flat_cell_text_key(key: &str) -> bool {
        matches!(Self::parse_flat_cell_key(key), Some((_, _, "text")))
    }

    /// Look up one cell by `(row_id, column_id)` without allocating key strings.
    #[inline]
    pub fn cell(&self, row_id: &str, column_id: &str) -> Option<&TableCell> {
        let key = (row_id, column_id);
        self.cells.get(&key as &dyn super::database::CellKeyLookup)
    }
}

impl SnapshotReader<'_> {
    pub(super) fn read_y_text_with_json(
        &self,
        id: &TypeIdentity,
    ) -> DocResult<(RichText, JsonValue)> {
        let raw = self
            .page
            .inner()
            .read_text_delta(&TypeTarget::Identity(id.clone()))?;
        let json = crate::session::PageDocSession::export_delta_ops_to_json(&raw, false);
        Ok((super::coalesce_delta(raw), json))
    }

    pub(super) fn decode_leaf_content(
        &self,
        block_id: &str,
        raw: &RawBlock,
        props: &mut BTreeMap<String, JsonValue>,
    ) -> DocResult<BlockContent> {
        let entries = &raw.entries;
        match raw.flavour.as_str() {
            "affine:table" => {
                return Ok(BlockContent::Table(self.read_table_with_props(
                    block_id,
                    entries,
                    Some(props),
                )?));
            }
            "affine:database" => {
                return Ok(BlockContent::Database(self.read_database_with_props(
                    raw,
                    props,
                    &[],
                )?));
            }
            _ => {}
        }
        self.read_content(block_id, raw, props, &[])
    }

    pub(super) fn callout_icon(
        &self,
        entries: &BTreeMap<String, SessionReadValue>,
        props: &BTreeMap<String, JsonValue>,
    ) -> String {
        if let Some(icon) = props.get("prop:icon") {
            if icon.is_null() {
                return String::new();
            }
            if let Some(unicode) = icon.get("unicode").and_then(JsonValue::as_str)
                && !unicode.is_empty()
            {
                return unicode.to_string();
            }
            if let Some(name) = icon.get("name").and_then(JsonValue::as_str)
                && !name.is_empty()
            {
                return name.to_string();
            }
            return String::new();
        }
        if let Some(emoji) = string(entries.get("prop:emoji")).filter(|s| !s.is_empty()) {
            return emoji;
        }
        "\u{1F4A1}".to_string()
    }

    pub(super) fn callout_background(props: &BTreeMap<String, JsonValue>) -> Option<String> {
        if let Some(val) = props.get("prop:backgroundColorName")
            && let Some(s) = val.as_str()
            && !s.is_empty()
        {
            return Some(s.to_string());
        }
        let val = props.get("prop:backgroundColor")?;
        if let Some(s) = val.as_str()
            && !s.is_empty()
        {
            return Some(s.to_string());
        }
        val.get("light")
            .or_else(|| val.get("normal"))
            .and_then(JsonValue::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    pub(super) fn read_table(
        &self,
        block_id: &str,
        entries: &BTreeMap<String, SessionReadValue>,
    ) -> DocResult<TableData> {
        self.read_table_mode::<true>(block_id, entries, None)
    }

    fn read_table_with_props(
        &self,
        block_id: &str,
        entries: &BTreeMap<String, SessionReadValue>,
        props: Option<&mut BTreeMap<String, JsonValue>>,
    ) -> DocResult<TableData> {
        self.read_table_mode::<true>(block_id, entries, props)
    }

    pub(super) fn read_table_mode<const FULL: bool>(
        &self,
        block_id: &str,
        entries: &BTreeMap<String, SessionReadValue>,
        props: Option<&mut BTreeMap<String, JsonValue>>,
    ) -> DocResult<TableData> {
        let mut props = if FULL { props } else { None };
        let session = self.page.inner();
        let mut flat_rows: BTreeMap<String, TableRow> = BTreeMap::new();
        let mut flat_cols: BTreeMap<String, TableColumn> = BTreeMap::new();
        let mut cells: BTreeMap<(String, String), TableCell> = BTreeMap::new();
        let mut non_text_flat_cells: Vec<(&str, &str)> = Vec::new();
        let mut raw_extra_rows: Vec<String> = Vec::new();
        let mut raw_extra_cols: Vec<String> = Vec::new();

        for (key, value) in entries {
            if let Some((row_key, field)) = TableData::parse_flat_row_key(key) {
                let entry = flat_rows
                    .entry(row_key.to_string())
                    .or_insert_with(|| TableRow {
                        row_id: row_key.to_string(),
                        order: String::new(),
                        background_color: None,
                    });
                match field {
                    "rowId" => {
                        if let Some(s) = string(Some(value)).filter(|s| !s.is_empty()) {
                            entry.row_id = s;
                        }
                    }
                    "order" => {
                        if let Some(s) = string(Some(value)) {
                            entry.order = s;
                        }
                    }
                    "backgroundColor" => {
                        entry.background_color = string(Some(value));
                    }
                    _ => {}
                }
            } else if FULL
                && let Some((row_key, _)) = key
                    .strip_prefix("prop:rows.")
                    .and_then(|r| r.rsplit_once('.'))
                && !row_key.is_empty()
            {
                raw_extra_rows.push(row_key.to_string());
            } else if let Some((col_key, field)) = TableData::parse_flat_column_key(key) {
                let entry = flat_cols
                    .entry(col_key.to_string())
                    .or_insert_with(|| TableColumn {
                        column_id: col_key.to_string(),
                        order: String::new(),
                        width: None,
                        background_color: None,
                    });
                match field {
                    "columnId" => {
                        if let Some(s) = string(Some(value)).filter(|s| !s.is_empty()) {
                            entry.column_id = s;
                        }
                    }
                    "order" => {
                        if let Some(s) = string(Some(value)) {
                            entry.order = s;
                        }
                    }
                    "width" => {
                        entry.width = number(Some(value)).filter(|w| *w > 0.0);
                    }
                    "backgroundColor" => {
                        entry.background_color = string(Some(value));
                    }
                    _ => {}
                }
            } else if FULL
                && let Some((col_key, _)) = key
                    .strip_prefix("prop:columns.")
                    .and_then(|r| r.rsplit_once('.'))
                && !col_key.is_empty()
            {
                raw_extra_cols.push(col_key.to_string());
            } else if let Some((row_id, col_id, field)) = TableData::parse_flat_cell_key(key) {
                if field == "text" {
                    let text = if let Some(props_map) = props.as_deref_mut()
                        && let SessionReadValue::Text(text_id) = value
                    {
                        let (rich, json) = self.read_y_text_with_json(text_id)?;
                        props_map.insert(key.clone(), json);
                        rich
                    } else {
                        self.rich_text_mode::<FULL>(Some(value))?
                    };
                    cells.insert((row_id.to_string(), col_id.to_string()), TableCell { text });
                } else if FULL {
                    non_text_flat_cells.push((row_id, col_id));
                }
            } else if FULL
                && let Some((cell_key, _)) = key
                    .strip_prefix("prop:cells.")
                    .and_then(|r| r.rsplit_once('.'))
                && let Some((row_id, col_id)) = cell_key.split_once(':')
            {
                if !row_id.is_empty() {
                    raw_extra_rows.push(row_id.to_string());
                }
                if !col_id.is_empty() {
                    raw_extra_cols.push(col_id.to_string());
                }
            }
        }

        let mut rows: Vec<TableRow> = flat_rows
            .into_iter()
            .map(|(phys, row)| {
                if FULL && phys != row.row_id {
                    raw_extra_rows.push(phys);
                }
                row
            })
            .collect();
        let shadowed_rows =
            !rows.is_empty() && matches!(entries.get("prop:rows"), Some(SessionReadValue::Map(_)));
        if rows.is_empty()
            && let Some(SessionReadValue::Map(rows_id)) = entries.get("prop:rows")
        {
            for (key, value) in session.read_map(&TypeTarget::Identity(rows_id.clone()))? {
                let SessionReadValue::Map(row_map) = value else {
                    if FULL {
                        raw_extra_rows.push(key);
                    }
                    continue;
                };
                let target = TypeTarget::Identity(row_map);
                let row_id = string(session.get_map_value(&target, "rowId")?.as_ref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| key.clone());
                if FULL && row_id != key {
                    raw_extra_rows.push(key);
                }
                let order =
                    string(session.get_map_value(&target, "order")?.as_ref()).unwrap_or_default();
                let background_color =
                    string(session.get_map_value(&target, "backgroundColor")?.as_ref());
                rows.push(TableRow {
                    row_id,
                    order,
                    background_color,
                });
            }
        }
        crate::wasm_sort::sort_by(&mut rows, |a, b| {
            a.order.cmp(&b.order).then_with(|| a.row_id.cmp(&b.row_id))
        });

        let mut columns: Vec<TableColumn> = flat_cols
            .into_iter()
            .map(|(phys, col)| {
                if FULL && phys != col.column_id {
                    raw_extra_cols.push(phys);
                }
                col
            })
            .collect();
        let shadowed_cols = !columns.is_empty()
            && matches!(entries.get("prop:columns"), Some(SessionReadValue::Map(_)));
        if columns.is_empty()
            && let Some(SessionReadValue::Map(cols_id)) = entries.get("prop:columns")
        {
            for (key, value) in session.read_map(&TypeTarget::Identity(cols_id.clone()))? {
                let SessionReadValue::Map(col_map) = value else {
                    if FULL {
                        raw_extra_cols.push(key);
                    }
                    continue;
                };
                let target = TypeTarget::Identity(col_map);
                let column_id = string(session.get_map_value(&target, "columnId")?.as_ref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| key.clone());
                if FULL && column_id != key {
                    raw_extra_cols.push(key);
                }
                let order =
                    string(session.get_map_value(&target, "order")?.as_ref()).unwrap_or_default();
                let width =
                    number(session.get_map_value(&target, "width")?.as_ref()).filter(|w| *w > 0.0);
                let background_color =
                    string(session.get_map_value(&target, "backgroundColor")?.as_ref());
                columns.push(TableColumn {
                    column_id,
                    order,
                    width,
                    background_color,
                });
            }
        }
        crate::wasm_sort::sort_by(&mut columns, |a, b| {
            a.order
                .cmp(&b.order)
                .then_with(|| a.column_id.cmp(&b.column_id))
        });

        let shadowed_cells = !cells.is_empty()
            && matches!(entries.get("prop:cells"), Some(SessionReadValue::Map(_)));
        if cells.is_empty()
            && let Some(SessionReadValue::Map(cells_id)) = entries.get("prop:cells")
        {
            let mut cells_json = props.as_ref().map(|_| serde_json::Map::new());
            for (key, value) in session.read_map(&TypeTarget::Identity(cells_id.clone()))? {
                let Some((row_id, col_id)) = key.split_once(':') else {
                    if let Some(map) = cells_json.as_mut() {
                        map.insert(key, self.page.export_y_value(&value)?);
                    }
                    continue;
                };
                let (row_id, col_id) = (row_id.to_string(), col_id.to_string());
                let text = match value {
                    SessionReadValue::Map(cell_map) => {
                        if let Some(map) = cells_json.as_mut() {
                            let cell_entries = session.read_map(&TypeTarget::Identity(cell_map))?;
                            let mut cell_json = serde_json::Map::with_capacity(cell_entries.len());
                            let mut cell_text = RichText::default();
                            for (ck, cv) in cell_entries {
                                if ck == "text" {
                                    match cv {
                                        SessionReadValue::Text(text_id) => {
                                            let (rich, json) =
                                                self.read_y_text_with_json(&text_id)?;
                                            cell_json.insert(ck, json);
                                            cell_text = rich;
                                        }
                                        other => {
                                            cell_json.insert(ck, self.page.export_y_value(&other)?);
                                            cell_text =
                                                self.rich_text_mode::<FULL>(Some(&other))?;
                                        }
                                    }
                                } else {
                                    cell_json.insert(ck, self.page.export_y_value(&cv)?);
                                }
                            }
                            map.insert(key, JsonValue::Object(cell_json));
                            cell_text
                        } else {
                            let target = TypeTarget::Identity(cell_map);
                            let field = session.get_map_value(&target, "text")?;
                            self.rich_text_mode::<FULL>(field.as_ref())?
                        }
                    }
                    SessionReadValue::Any(Any::String(s)) => {
                        if let Some(map) = cells_json.as_mut() {
                            map.insert(key, JsonValue::String(s.clone()));
                        }
                        self.rich_text_mode::<FULL>(Some(&SessionReadValue::Any(Any::String(s))))?
                    }
                    other => {
                        if let Some(map) = cells_json.as_mut() {
                            map.insert(key, self.page.export_y_value(&other)?);
                        }
                        RichText::default()
                    }
                };
                cells.insert((row_id, col_id), TableCell { text });
            }
            if let (Some(props_map), Some(map)) = (props.as_deref_mut(), cells_json) {
                props_map.insert("prop:cells".to_owned(), JsonValue::Object(map));
            }
        } else if shadowed_cells
            && let Some(props_map) = props
            && let Some(raw_cells) = entries.get("prop:cells")
        {
            props_map.insert(
                "prop:cells".to_owned(),
                self.page.export_y_value(raw_cells)?,
            );
        }

        if FULL && !shadowed_rows && !shadowed_cols && !shadowed_cells {
            use std::collections::HashSet;
            let known_rows: HashSet<&str> = rows.iter().map(|r| r.row_id.as_str()).collect();
            let known_cols: HashSet<&str> = columns.iter().map(|c| c.column_id.as_str()).collect();
            let mut extra_rows = Vec::new();
            let mut extra_cols = Vec::new();
            let mut seen_rows: HashSet<String> = HashSet::new();
            let mut seen_cols: HashSet<String> = HashSet::new();
            let add_extra = |known: &HashSet<&str>,
                             seen: &mut HashSet<String>,
                             out: &mut Vec<String>,
                             id: &str| {
                if !id.is_empty() && !known.contains(id) && !seen.contains(id) {
                    let owned = id.to_owned();
                    seen.insert(owned.clone());
                    out.push(owned);
                }
            };
            for id in &raw_extra_rows {
                add_extra(&known_rows, &mut seen_rows, &mut extra_rows, id);
            }
            for id in &raw_extra_cols {
                add_extra(&known_cols, &mut seen_cols, &mut extra_cols, id);
            }
            for (r, c) in cells.keys() {
                add_extra(&known_rows, &mut seen_rows, &mut extra_rows, r);
                add_extra(&known_cols, &mut seen_cols, &mut extra_cols, c);
            }
            for (r, c) in non_text_flat_cells {
                add_extra(&known_rows, &mut seen_rows, &mut extra_rows, r);
                add_extra(&known_cols, &mut seen_cols, &mut extra_cols, c);
            }
            self.page
                .cache_table_extra_axis_ids(block_id, extra_rows, extra_cols);
        }

        Ok(TableData {
            rows,
            columns,
            cells,
        })
    }
}

impl crate::session::PageDocSession {
    /// Read a single `affine:table` block in O(1) without scanning other blocks in `blocks`.
    ///
    /// Returns `Ok(None)` when `block_id` does not exist or is not an `affine:table`.
    pub fn read_table_block(&self, block_id: &str) -> DocResult<Option<TableData>> {
        let target = TypeTarget::Path(y_octo::TypePath::root("blocks").key(block_id));
        let Ok(raw_entries) = self.inner().read_map(&target) else {
            return Ok(None);
        };
        let entries: BTreeMap<String, SessionReadValue> = raw_entries.into_iter().collect();
        let is_table = matches!(
            entries.get("sys:flavour"),
            Some(SessionReadValue::Any(Any::String(flavour))) if flavour == "affine:table"
        );
        if !is_table {
            return Ok(None);
        }
        let reader = SnapshotReader {
            page: self,
            raw: BTreeMap::new(),
            visited: std::collections::BTreeSet::new(),
        };
        Ok(Some(reader.read_table(block_id, &entries)?))
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{Any, SessionValue};

    use crate::{
        DocResult,
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    #[test]
    fn seven_rich_blocks_round_trip_with_zero_writeback_and_table_undo() -> DocResult {
        let mut page = PageDocSession::new("doc:rich-7", 42)?;
        page.add_block(
            "page-1",
            BlockSpec::Page {
                title: "Rich Blocks".into(),
            },
            None,
            None,
            1,
        )?;
        page.add_block(
            "note-1",
            BlockSpec::Note { xywh: None },
            Some("page-1"),
            None,
            2,
        )?;
        page.add_block(
            "callout-1",
            BlockSpec::Callout {
                icon: "\u{1F4A1}".into(),
                background_color: Some("var(--affine-tag-blue)".into()),
            },
            Some("note-1"),
            None,
            3,
        )?;
        page.add_block(
            "callout-child",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Inside callout".into(),
            },
            Some("callout-1"),
            None,
            4,
        )?;
        page.add_block(
            "table-1",
            BlockSpec::Table {
                rows: vec![
                    vec!["Header A".into(), "Header B".into()],
                    vec!["Cell 1".into(), "Cell 2".into()],
                ],
            },
            Some("note-1"),
            None,
            5,
        )?;
        page.add_block(
            "attach-1",
            BlockSpec::Attachment {
                name: "spec.pdf".into(),
                size: 4096,
                mime_type: "application/pdf".into(),
                source_id: "blob-pdf-1".into(),
                caption: "Architecture PDF".into(),
                embed: true,
            },
            Some("note-1"),
            None,
            6,
        )?;
        page.add_block(
            "latex-1",
            BlockSpec::Latex {
                latex: r"\frac{-b \pm \sqrt{b^2-4ac}}{2a}".into(),
            },
            Some("note-1"),
            None,
            7,
        )?;
        page.add_block(
            "embed-link-1",
            BlockSpec::EmbedLinkedDoc {
                page_id: "doc:target".into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
            Some("note-1"),
            None,
            8,
        )?;
        page.add_block(
            "embed-sync-1",
            BlockSpec::EmbedSyncedDoc {
                page_id: "doc:synced".into(),
                caption: "Synced note".into(),
            },
            Some("note-1"),
            None,
            9,
        )?;
        page.add_block(
            "surface-ref-1",
            BlockSpec::SurfaceRef {
                reference: "frame-1".into(),
                ref_flavour: "affine:frame".into(),
                caption: "Overview frame".into(),
            },
            Some("note-1"),
            None,
            10,
        )?;
        // Attach an unknown future property to verify 100% lossless preservation.
        page.set_block_prop(
            "callout-1",
            "prop:futureCustomField",
            SessionValue::Any(Any::String("keep-me".into())),
            11,
        )?;

        let mut reader = PageDocSession::new("doc:rich-7", 99)?;
        reader.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let before_read = reader.encode_update_v1()?;
        let snap = reader.read_page_snapshot()?;
        let after_read = reader.encode_update_v1()?;
        assert_eq!(
            before_read, after_read,
            "reading 7 rich blocks must cause 0 writeback"
        );

        let callout = snap.block("callout-1").expect("callout");
        assert!(matches!(callout.content, BlockContent::Callout { .. }));
        assert_eq!(
            callout
                .props
                .get("prop:futureCustomField")
                .and_then(|v| v.as_str()),
            Some("keep-me")
        );
        assert_eq!(callout.children.len(), 1);

        let table = snap.block("table-1").expect("table");
        let BlockContent::Table(data) = &table.content else {
            panic!("expected table");
        };
        assert_eq!(data.rows.len(), 2);
        assert_eq!(data.columns.len(), 2);
        assert_eq!(
            data.cells[&("row-1".into(), "col-0".into())].text.plain,
            "Cell 1"
        );

        assert!(matches!(
            snap.block("attach-1").unwrap().content,
            BlockContent::Attachment { embed: true, .. }
        ));
        assert!(matches!(
            snap.block("latex-1").unwrap().content,
            BlockContent::Latex { .. }
        ));
        assert!(matches!(
            snap.block("embed-link-1").unwrap().content,
            BlockContent::EmbedLinkedDoc { .. }
        ));
        assert!(matches!(
            snap.block("embed-sync-1").unwrap().content,
            BlockContent::EmbedSyncedDoc { .. }
        ));
        assert!(matches!(
            snap.block("surface-ref-1").unwrap().content,
            BlockContent::SurfaceRef { .. }
        ));

        // Table cell edit (outside the 500ms undo capture window) and single-step undo.
        page.splice_table_cell_text("table-1", "row-1", "col-0", 0, 6, "Updated cell", 1_000)?;
        let edited = page.read_page_snapshot()?;
        let BlockContent::Table(t_after) = &edited.block("table-1").unwrap().content else {
            panic!("expected table");
        };
        assert_eq!(
            t_after.cells[&("row-1".into(), "col-0".into())].text.plain,
            "Updated cell"
        );

        assert!(page.undo()?.is_some());
        let undone = page.read_page_snapshot()?;
        let BlockContent::Table(t_undone) = &undone.block("table-1").unwrap().content else {
            panic!("expected table");
        };
        assert_eq!(
            t_undone.cells[&("row-1".into(), "col-0".into())].text.plain,
            "Cell 1"
        );
        Ok(())
    }

    #[test]
    fn flat_wire_table_and_callout_interoperate_with_js_and_preserve_marks() -> DocResult {
        use y_octo::{TextAttributes, TextDeltaOp};

        let mut page = PageDocSession::new("doc-flat", 2)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Flat".into(),
            },
            None,
            None,
            1,
        )?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )?;
        page.add_block(
            "table-flat",
            BlockSpec::Table {
                rows: vec![
                    vec!["Hello".into(), "World".into()],
                    vec![String::new(), String::new()],
                ],
            },
            Some("note"),
            None,
            3,
        )?;

        let snap = page.read_page_snapshot()?;
        let table_block = snap.block("table-flat").expect("table");
        assert!(
            table_block
                .props
                .keys()
                .any(|k| k.starts_with("prop:rows.") && k.ends_with(".order"))
        );
        assert!(
            table_block
                .props
                .keys()
                .any(|k| k.starts_with("prop:columns.") && k.ends_with(".order"))
        );
        assert!(
            table_block
                .props
                .keys()
                .any(|k| k.starts_with("prop:cells.") && k.ends_with(".text"))
        );
        assert!(!table_block.props.contains_key("prop:rows"));
        assert!(!table_block.props.contains_key("prop:columns"));
        assert!(!table_block.props.contains_key("prop:cells"));

        let BlockContent::Table(table) = &table_block.content else {
            panic!("expected table");
        };
        let row_id = table.rows[0].row_id.clone();
        let col_id = table.columns[0].column_id.clone();
        let cell_prop = format!("prop:cells.{row_id}:{col_id}.text");

        // Attach a bold mark to "Hello" and verify unchanged edit is a no-op.
        let attrs = TextAttributes::from([("bold".to_string(), Any::True)]);
        page.apply_text_delta(
            "table-flat",
            &cell_prop,
            &[TextDeltaOp::Retain {
                retain: 5,
                format: Some(attrs),
            }],
            4,
        )?;
        assert!(
            page.splice_table_cell_text("table-flat", &row_id, &col_id, 5, 0, "", 5)?
                .is_none()
        );
        let after_noop = page.read_page_snapshot()?;
        let BlockContent::Table(t_noop) = &after_noop.block("table-flat").unwrap().content else {
            panic!("expected table");
        };
        let has_bold = |delta: &[TextDeltaOp]| {
            delta.iter().any(|op| match op {
                TextDeltaOp::Insert {
                    format: Some(f), ..
                } => matches!(f.get("bold"), Some(Any::True)),
                _ => false,
            })
        };
        assert!(has_bold(
            &t_noop.cells[&(row_id.clone(), col_id.clone())].text.delta
        ));

        // Minimal diff edit keeps bold mark on preserved prefix.
        assert!(
            page.splice_table_cell_text("table-flat", &row_id, &col_id, 5, 0, "!", 6)?
                .is_some()
        );
        let after_edit = page.read_page_snapshot()?;
        let BlockContent::Table(t_edit) = &after_edit.block("table-flat").unwrap().content else {
            panic!("expected table");
        };
        let cell = &t_edit.cells[&(row_id, col_id)].text;
        assert_eq!(cell.plain, "Hello!");
        assert!(has_bold(&cell.delta));

        // Callout writes JS callout-model.ts props (prop:icon, prop:text, prop:backgroundColorName).
        page.add_block(
            "callout-1",
            BlockSpec::Callout {
                icon: "\u{1F680}".into(),
                background_color: Some("blue".into()),
            },
            Some("note"),
            None,
            7,
        )?;
        let snap2 = page.read_page_snapshot()?;
        let callout_block = snap2.block("callout-1").expect("callout");
        assert!(callout_block.props.contains_key("prop:icon"));
        assert!(!callout_block.props.contains_key("prop:text"));
        assert!(callout_block.props.contains_key("prop:backgroundColorName"));
        assert!(!callout_block.props.contains_key("prop:emoji"));
        let BlockContent::Callout {
            icon,
            background_color,
            ..
        } = &callout_block.content
        else {
            panic!("expected callout");
        };
        assert_eq!(icon, "\u{1F680}");
        assert_eq!(background_color.as_deref(), Some("blue"));
        Ok(())
    }

    fn seed_table_doc(id: &str, client: u64, rows: Vec<Vec<String>>) -> DocResult<PageDocSession> {
        let mut p = PageDocSession::new(id, client)?;
        p.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
        p.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )?;
        p.add_block("tbl", BlockSpec::Table { rows }, Some("note"), None, 3)?;
        Ok(p)
    }

    fn read_cell_plain(p: &PageDocSession, r: &str, c: &str) -> DocResult<String> {
        let t = p.read_table_block("tbl")?.expect("table block");
        Ok(t.cell(r, c)
            .map(|cell| cell.text.plain.clone())
            .unwrap_or_default())
    }

    #[test]
    fn live_table_cell_precreates_jagged_matrix_and_merges_concurrent_splices() -> DocResult {
        use crate::session::LiveTableCell;

        let mut r1 = seed_table_doc(
            "doc:live-table",
            101,
            vec![vec!["H0".into(), "H1".into()], vec!["R1C0".into()]],
        )?;
        let seed = r1.encode_update_v1()?;
        let mut r2 = PageDocSession::new("doc:live-table", 202)?;
        r2.apply_remote_update_v1(&seed)?;

        assert_eq!(
            r1.resolve_live_table_cell("tbl", "row-1", "col-1")?,
            Some(LiveTableCell::LiveText)
        );
        let c1 = r1
            .splice_table_cell_text("tbl", "row-1", "col-1", 0, 0, "A", 10)?
            .expect("replica 1 splice");
        let c2 = r2
            .splice_table_cell_text("tbl", "row-1", "col-1", 0, 0, "B", 10)?
            .expect("replica 2 splice");
        r1.apply_remote_update_v1(&c2.update)?;
        r2.apply_remote_update_v1(&c1.update)?;
        let p1_val = read_cell_plain(&r1, "row-1", "col-1")?;
        let p2_val = read_cell_plain(&r2, "row-1", "col-1")?;
        assert_eq!(p1_val, p2_val);
        assert!(
            p1_val.contains('A') && p1_val.contains('B'),
            "got {p1_val:?}"
        );

        // Remote row deletion -> resolve_live_table_cell returns None & zero writeback.
        r1.inner_mut().map_remove(
            &y_octo::TypeTarget::Path(y_octo::TypePath::root("blocks").key("tbl")),
            "prop:rows.row-1.rowId",
        )?;
        r1.inner_mut().map_remove(
            &y_octo::TypeTarget::Path(y_octo::TypePath::root("blocks").key("tbl")),
            "prop:rows.row-1.order",
        )?;
        assert_eq!(r1.resolve_live_table_cell("tbl", "row-1", "col-1")?, None);
        let sv_before = r1.encode_state_vector_v1()?;
        assert!(
            r1.splice_table_cell_text("tbl", "row-1", "col-1", 0, 0, "orphan", 900)?
                .is_none()
        );
        assert_eq!(r1.encode_state_vector_v1()?, sv_before);
        Ok(())
    }

    #[test]
    fn live_table_cell_concurrent_prefix_suffix_and_five_boundary_marks() -> DocResult {
        use y_octo::{TextAttributes, TextDeltaOp, TextInsert};

        // Concurrent prefix/suffix edits around bold + link marks preserve interior marks 100%.
        let mut m1 = seed_table_doc("doc:live-marks", 11, vec![vec!["a mid b".into()]])?;
        m1.apply_text_delta(
            "tbl",
            "prop:cells.row-0:col-0.text",
            &[
                TextDeltaOp::Retain {
                    retain: 2,
                    format: None,
                },
                TextDeltaOp::Retain {
                    retain: 3,
                    format: Some(TextAttributes::from([
                        ("bold".to_string(), Any::True),
                        ("link".to_string(), Any::String("https://affine.pro".into())),
                    ])),
                },
            ],
            4,
        )?;
        let m_seed = m1.encode_update_v1()?;
        let mut m2 = PageDocSession::new("doc:live-marks", 22)?;
        m2.apply_remote_update_v1(&m_seed)?;
        let u1 = m1
            .splice_table_cell_text("tbl", "row-0", "col-0", 0, 0, "pre-", 10)?
            .unwrap()
            .update;
        let u2 = m2
            .splice_table_cell_text("tbl", "row-0", "col-0", 7, 0, "-post", 10)?
            .unwrap()
            .update;
        m1.apply_remote_update_v1(&u2)?;
        m2.apply_remote_update_v1(&u1)?;
        let t = m1.read_table_block("tbl")?.unwrap();
        let rich = &t.cells[&("row-0".into(), "col-0".into())].text;
        assert_eq!(rich.plain, "pre-a mid b-post");
        assert!(rich.delta.iter().any(|op| matches!(
            op,
            TextDeltaOp::Insert {
                insert: TextInsert::Text(s),
                format: Some(f),
            } if s == "mid"
                && f.get("bold") == Some(&Any::True)
                && f.get("link") == Some(&Any::String("https://affine.pro".into()))
        )));

        // Table-driven boundary rule across all 7 inline marks:
        // bold extends at right edge; code, link, reference, latex, footnote, and mention never leak.
        let reference = Any::Object(Box::new(
            [
                ("type".to_string(), Any::String("LinkedPage".into())),
                ("pageId".to_string(), Any::String("doc:other".into())),
            ]
            .into_iter()
            .collect(),
        ));
        let footnote = Any::Object(Box::new(
            [("label".to_string(), Any::String("1".into()))]
                .into_iter()
                .collect(),
        ));
        let mention = Any::Object(Box::new(
            [("member".to_string(), Any::String("user-1".into()))]
                .into_iter()
                .collect(),
        ));
        let cases: [(&str, &str, (&str, Any), bool); 7] = [
            ("bold", "see word", ("bold", Any::True), true),
            ("code", "see code", ("code", Any::True), false),
            (
                "link",
                "see site",
                ("link", Any::String("https://affine.pro".into())),
                false,
            ),
            ("reference", "see  ", ("reference", reference), false),
            (
                "latex",
                "see  ",
                ("latex", Any::String("x^2".into())),
                false,
            ),
            ("footnote", "see  ", ("footnote", footnote), false),
            ("mention", "see  ", ("mention", mention), false),
        ];
        for (name, text, (key, val), expect_inherit) in cases {
            let mut p = seed_table_doc("doc:boundary", 31, vec![vec![text.to_string()]])?;
            let run = (text.encode_utf16().count() - 4) as u64;
            p.apply_text_delta(
                "tbl",
                "prop:cells.row-0:col-0.text",
                &[
                    TextDeltaOp::Retain {
                        retain: 4,
                        format: None,
                    },
                    TextDeltaOp::Retain {
                        retain: run,
                        format: Some(TextAttributes::from([(key.to_string(), val)])),
                    },
                ],
                5,
            )?;
            let end = text.encode_utf16().count() as u64;
            p.splice_table_cell_text("tbl", "row-0", "col-0", end, 0, "XY", 10)?;
            let table = p.read_table_block("tbl")?.unwrap();
            let delta = &table.cells[&("row-0".into(), "col-0".into())].text.delta;
            let last_has_key = delta.last().is_some_and(|op| {
                matches!(
                    op,
                    TextDeltaOp::Insert { format: Some(f), .. } if f.contains_key(key)
                )
            });
            assert_eq!(
                last_has_key, expect_inherit,
                "boundary mark {name}: delta={delta:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn live_splice_coalesces_500ms_undo_window_for_table_and_surface() -> DocResult {
        use crate::schema::SurfaceElementSpec;

        let mut u = seed_table_doc("doc:undo-win", 33, vec![vec!["x".into()]])?;
        u.add_block("surf", BlockSpec::Surface, Some("root"), None, 4)?;
        u.add_surface_element(
            "surf",
            "sh-1",
            "a0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[0,0,100,60]".into(),
                seed: 1,
                filled: true,
                text: Some("hi".into()),
            },
            5,
        )?;
        u.stop_capturing()?;
        u.splice_table_cell_text("tbl", "row-0", "col-0", 0, 1, "a", 100)?;
        u.splice_table_cell_text("tbl", "row-0", "col-0", 1, 0, "b", 200)?;
        assert_eq!(read_cell_plain(&u, "row-0", "col-0")?, "ab");
        u.undo()?;
        assert_eq!(read_cell_plain(&u, "row-0", "col-0")?, "x");

        u.stop_capturing()?;
        u.splice_surface_element_text("surf", "sh-1", "text", 0, 2, "ok", 600)?;
        u.splice_surface_element_text("surf", "sh-1", "text", 2, 0, "!", 700)?;
        u.undo()?;
        let s_snap = u.read_page_snapshot()?;
        let BlockContent::Surface { elements, .. } = &s_snap.block("surf").unwrap().content else {
            panic!("expected surface");
        };
        let crate::read::SurfaceElementKind::Shape(sh) = &elements[0].kind else {
            panic!("expected shape");
        };
        assert_eq!(sh.text.plain, "hi");
        Ok(())
    }

    #[test]
    fn legacy_nested_table_cell_lazy_upgrade_preserves_siblings_and_converges() -> DocResult {
        use crate::session::LiveTableCell;

        let mut leg = PageDocSession::new("doc:legacy-cell", 50)?;
        leg.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
        leg.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )?;
        leg.add_raw_block(
            "tbl",
            "affine:table",
            1,
            vec![
                (
                    "prop:rows".into(),
                    SessionValue::Map(vec![(
                        "r0".into(),
                        SessionValue::Map(vec![
                            ("rowId".into(), SessionValue::Any(Any::String("r0".into()))),
                            ("order".into(), SessionValue::Any(Any::String("a0".into()))),
                        ]),
                    )]),
                ),
                (
                    "prop:columns".into(),
                    SessionValue::Map(vec![(
                        "c0".into(),
                        SessionValue::Map(vec![
                            (
                                "columnId".into(),
                                SessionValue::Any(Any::String("c0".into())),
                            ),
                            ("order".into(), SessionValue::Any(Any::String("a0".into()))),
                        ]),
                    )]),
                ),
                (
                    "prop:cells".into(),
                    SessionValue::Map(vec![(
                        "r0:c0".into(),
                        SessionValue::Map(vec![
                            ("text".into(), SessionValue::Any(Any::String("old".into()))),
                            (
                                "backgroundColor".into(),
                                SessionValue::Any(Any::String("yellow".into())),
                            ),
                        ]),
                    )]),
                ),
            ],
            Some("note"),
            None,
            3,
        )?;
        let leg_seed = leg.encode_update_v1()?;
        let mut leg2 = PageDocSession::new("doc:legacy-cell", 60)?;
        leg2.apply_remote_update_v1(&leg_seed)?;

        assert_eq!(
            leg.resolve_live_table_cell("tbl", "r0", "c0")?,
            Some(LiveTableCell::Unupgraded)
        );
        let leg_sv = leg.encode_state_vector_v1()?;
        assert!(
            leg.splice_table_cell_text("tbl", "r0", "c0", 0, 0, "", 10)?
                .is_none()
        );
        assert_eq!(leg.encode_state_vector_v1()?, leg_sv);

        let lu1 = leg
            .splice_table_cell_text("tbl", "r0", "c0", 3, 0, "-1", 20)?
            .unwrap()
            .update;
        let lu2 = leg2
            .splice_table_cell_text("tbl", "r0", "c0", 3, 0, "-2", 20)?
            .unwrap()
            .update;
        leg.apply_remote_update_v1(&lu2)?;
        leg2.apply_remote_update_v1(&lu1)?;
        assert_eq!(
            read_cell_plain(&leg, "r0", "c0")?,
            read_cell_plain(&leg2, "r0", "c0")?
        );
        assert_eq!(
            leg.resolve_live_table_cell("tbl", "r0", "c0")?,
            Some(LiveTableCell::LiveText)
        );
        let cell_map_target = y_octo::TypeTarget::Path(
            y_octo::TypePath::root("blocks")
                .key("tbl")
                .key("prop:cells")
                .key("r0:c0"),
        );
        assert_eq!(
            leg.inner()
                .get_map_value(&cell_map_target, "backgroundColor")?,
            Some(y_octo::SessionReadValue::Any(Any::String("yellow".into())))
        );
        Ok(())
    }

    #[test]
    fn read_table_block_reads_single_table_and_rejects_non_table() -> DocResult {
        let mut p = seed_table_doc("doc:single-tbl", 77, vec![vec!["A".into(), "B".into()]])?;
        p.add_block(
            "p0",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Not a table".into(),
            },
            Some("note"),
            None,
            4,
        )?;
        assert!(p.read_table_block("p0")?.is_none());
        assert!(p.read_table_block("missing")?.is_none());
        let direct = p.read_table_block("tbl")?.expect("table");
        let full = p.read_page_snapshot()?;
        let BlockContent::Table(from_full) = &full.block("tbl").unwrap().content else {
            panic!("expected table");
        };
        assert_eq!(direct, *from_full);
        Ok(())
    }

    #[test]
    fn unknown_flat_row_and_column_keys_do_not_shadow_nested_table_maps() -> DocResult {
        let str_val = |s: &str| SessionValue::Any(Any::String(s.into()));
        let cases = [
            ("unknown-row-field", "prop:rows.r0.customMeta"),
            ("empty-row-key", "prop:rows..rowId"),
            ("unknown-col-field", "prop:columns.c0.customMeta"),
            ("empty-col-key", "prop:columns..columnId"),
        ];
        for (name, extra_key) in cases {
            let mut page = PageDocSession::new(format!("doc:table-shadow-{name}"), 81)?;
            page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )?;
            page.add_raw_block(
                "tbl",
                "affine:table",
                1,
                vec![
                    (extra_key.into(), str_val("noise")),
                    (
                        "prop:rows".into(),
                        SessionValue::Map(vec![(
                            "r0".into(),
                            SessionValue::Map(vec![
                                ("rowId".into(), str_val("r0")),
                                ("order".into(), str_val("a0")),
                            ]),
                        )]),
                    ),
                    (
                        "prop:columns".into(),
                        SessionValue::Map(vec![(
                            "c0".into(),
                            SessionValue::Map(vec![
                                ("columnId".into(), str_val("c0")),
                                ("order".into(), str_val("a0")),
                            ]),
                        )]),
                    ),
                ],
                Some("note"),
                None,
                3,
            )?;

            let cached = page.read_page_snapshot()?;
            let uncached = page.read_page_snapshot_uncached()?;
            assert_eq!(cached, uncached, "{name}");
            let BlockContent::Table(table) = &cached.block("tbl").expect("tbl").content else {
                panic!("expected table");
            };
            assert_eq!(table.rows.len(), 1, "{name}");
            assert_eq!(table.rows[0].row_id, "r0", "{name}");
            assert_eq!(table.rows[0].order, "a0", "{name}");
            assert_eq!(table.columns.len(), 1, "{name}");
            assert_eq!(table.columns[0].column_id, "c0", "{name}");
            assert_eq!(table.columns[0].order, "a0", "{name}");
            assert_eq!(
                page.read_table_block("tbl")?.as_ref(),
                Some(table),
                "{name}"
            );
        }
        Ok(())
    }

    #[test]
    fn invalid_flat_cell_text_keys_preserve_props_and_nested_cells_across_read_modes() -> DocResult
    {
        let str_val = |s: &str| SessionValue::Any(Any::String(s.into()));
        let text_val = |s: &str| {
            SessionValue::Text(vec![y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(s.into()),
                format: None,
            }])
        };
        let bad_keys = [
            "prop:cells.:c0.text",
            "prop:cells.r0:.text",
            "prop:cells.:.text",
        ];

        let mut page = PageDocSession::new("doc:table-bad-flat-cells", 82)?;
        page.add_block("root", BlockSpec::Page { title: "T".into() }, None, None, 1)?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )?;
        page.add_raw_block(
            "tbl",
            "affine:table",
            1,
            vec![
                (bad_keys[0].into(), text_val("bad-empty-row")),
                (bad_keys[1].into(), text_val("bad-empty-col")),
                (bad_keys[2].into(), text_val("bad-both-empty")),
                (
                    "prop:rows".into(),
                    SessionValue::Map(vec![(
                        "r0".into(),
                        SessionValue::Map(vec![
                            ("rowId".into(), str_val("r0")),
                            ("order".into(), str_val("a0")),
                        ]),
                    )]),
                ),
                (
                    "prop:columns".into(),
                    SessionValue::Map(vec![(
                        "c0".into(),
                        SessionValue::Map(vec![
                            ("columnId".into(), str_val("c0")),
                            ("order".into(), str_val("a0")),
                        ]),
                    )]),
                ),
                (
                    "prop:cells".into(),
                    SessionValue::Map(vec![(
                        "r0:c0".into(),
                        SessionValue::Map(vec![("text".into(), text_val("keep"))]),
                    )]),
                ),
            ],
            Some("note"),
            None,
            3,
        )?;

        page.snapshot_cache_mut().clear();
        let cold = page.read_page_snapshot()?;
        let warm = page.read_page_snapshot()?;
        let uncached = page.read_page_snapshot_uncached()?;
        assert_eq!(cold, uncached);
        assert_eq!(warm, uncached);
        let expected_tx = uncached.clone();
        page.structural_edit(4, move |tx| {
            assert_eq!(tx.read_page_snapshot()?, expected_tx);
            Ok(())
        })?;

        let block = cold.block("tbl").expect("tbl");
        for key in bad_keys {
            assert!(block.props.contains_key(key), "missing prop {key}");
        }
        let BlockContent::Table(table) = &block.content else {
            panic!("expected table");
        };
        assert_eq!(
            table.cell("r0", "c0").map(|c| c.text.plain.as_str()),
            Some("keep")
        );
        Ok(())
    }
}
