//! Incremental per-block leaf read cache for [`PageDocSession::read_page_snapshot`].
//!
//! Only leaf block data decoded from `y-octo` is cached per block ID. Tree assembly,
//! reachability (`detached` / cycle cuts), numbered list runs (`assign_numbered_indices`),
//! and `affine:database` row derivation (`DatabaseData::rows`) always run across live
//! assembled children so cross-block invariants never drift.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::Value as JsonValue;
use y_octo::{Any, PathSegment, SessionCommit, SessionReadValue, TypeIdentity, TypeTarget};

use crate::{
    DocResult,
    schema::ListType,
    session::{PageDocSession, SelectionSnapshot},
};

use super::{
    BlockContent, BlockNode, DatabaseRow, MAX_BLOCK_DEPTH, PageSnapshot, RawBlock, RichText,
    SnapshotReader, SurfaceElement, any_as_f64,
};

struct CachedLeafBlock {
    flavour: String,
    version: Option<i64>,
    children: Vec<String>,
    sys_created_at: Option<i64>,
    props: BTreeMap<String, JsonValue>,
    content: BlockContent,
    surface_order: Option<Vec<String>>,
}

/// Per-session L2 leaf cache for [`PageDocSession::read_page_snapshot`].
///
/// Contains only owned `Send` data (never `Rc`) so [`PageDocSession`] remains `Send`.
#[derive(Default)]
pub(crate) struct SnapshotReadCache {
    initialized: bool,
    leaves: BTreeMap<String, CachedLeafBlock>,
    dirty_blocks: BTreeSet<String>,
    surface_ids: BTreeSet<String>,
}

impl SnapshotReadCache {
    pub(crate) fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub(crate) fn clear(&mut self) {
        self.initialized = false;
        self.leaves.clear();
        self.dirty_blocks.clear();
        self.surface_ids.clear();
    }

    pub(crate) fn mark_dirty(&mut self, block_id: &str) {
        if !self.initialized {
            return;
        }
        self.leaves.remove(block_id);
        self.surface_ids.remove(block_id);
        self.dirty_blocks.insert(block_id.to_owned());
    }

    /// Evict blocks touched by `commits`. Fails closed (full clear) on any non-`blocks`
    /// root, missing path, indexed root segment, or empty change summary.
    pub(crate) fn invalidate_commits(&mut self, commits: &[SessionCommit<SelectionSnapshot>]) {
        if !self.initialized {
            return;
        }
        for commit in commits {
            if commit.changed.is_empty() {
                self.clear();
                return;
            }
            for change in &commit.changed {
                let Some(path) = &change.path else {
                    self.clear();
                    return;
                };
                if path.root != "blocks" {
                    self.clear();
                    return;
                }
                match path.segments.first() {
                    None => {
                        if change.keys.is_empty() {
                            self.clear();
                            return;
                        }
                        for block_id in &change.keys {
                            self.mark_dirty(block_id);
                        }
                    }
                    Some(PathSegment::Key(block_id)) => {
                        self.mark_dirty(block_id);
                    }
                    Some(PathSegment::Index(_)) => {
                        self.clear();
                        return;
                    }
                }
            }
        }
    }
}

impl PageDocSession {
    /// Read the whole `blocks` tree into a typed, ordered [`PageSnapshot`].
    pub fn read_page_snapshot(&self) -> DocResult<PageSnapshot> {
        // Bypass cache while a transaction is open because uncommitted edits have not
        // yet passed through `record_revision`.
        if self.tx_depth() > 0 {
            return self.read_page_snapshot_uncached();
        }

        let mut cache = self.snapshot_cache_mut();
        if !cache.initialized {
            cache.leaves.clear();
            cache.dirty_blocks.clear();
            cache.surface_ids.clear();
            for (block_id, value) in self.inner().read_map(self.blocks_target())? {
                let SessionReadValue::Map(identity) = value else {
                    continue;
                };
                let leaf = decode_leaf_block(self, &block_id, identity)?;
                if leaf.flavour == "affine:surface" {
                    cache.surface_ids.insert(block_id.clone());
                }
                cache.leaves.insert(block_id, leaf);
            }
            cache.initialized = true;
        } else {
            // Re-decode any surface block whose canvas tie-break order changed out of band.
            let drifted_surfaces: Vec<String> = cache
                .surface_ids
                .iter()
                .filter(|sid| {
                    cache
                        .leaves
                        .get(*sid)
                        .and_then(|leaf| leaf.surface_order.as_deref())
                        .is_some_and(|expected| !self.surface_element_order_matches(sid, expected))
                })
                .cloned()
                .collect();
            for sid in drifted_surfaces {
                cache.mark_dirty(&sid);
            }

            if !cache.dirty_blocks.is_empty() {
                let dirty = std::mem::take(&mut cache.dirty_blocks);
                for block_id in dirty {
                    let entry = match self.inner().get_map_value(self.blocks_target(), &block_id) {
                        Ok(entry) => entry,
                        Err(err) => {
                            cache.clear();
                            return Err(err.into());
                        }
                    };
                    match entry {
                        Some(SessionReadValue::Map(identity)) => {
                            let leaf = match decode_leaf_block(self, &block_id, identity) {
                                Ok(leaf) => leaf,
                                Err(err) => {
                                    cache.clear();
                                    return Err(err);
                                }
                            };
                            if leaf.flavour == "affine:surface" {
                                cache.surface_ids.insert(block_id.clone());
                            } else {
                                cache.surface_ids.remove(&block_id);
                            }
                            cache.leaves.insert(block_id, leaf);
                        }
                        _ => {
                            cache.leaves.remove(&block_id);
                            cache.surface_ids.remove(&block_id);
                        }
                    }
                }
            }
        }

        Ok(assemble_snapshot(self, &cache.leaves))
    }

    /// Cold full-document read bypassing [`SnapshotReadCache`].
    pub(crate) fn read_page_snapshot_uncached(&self) -> DocResult<PageSnapshot> {
        let mut reader = SnapshotReader {
            page: self,
            raw: BTreeMap::new(),
            visited: BTreeSet::new(),
        };
        reader.load()?;

        let root_id = reader
            .raw
            .iter()
            .find(|(_, block)| block.flavour == "affine:page")
            .map(|(id, _)| id.clone());
        let root = match root_id {
            Some(id) => reader.build(&id, 0)?,
            None => None,
        };

        // Detached subtrees start at unvisited blocks nobody else references; whatever is
        // still unvisited afterwards sits on a reference cycle and is cut at its lowest id.
        let referenced: BTreeSet<String> = reader
            .raw
            .values()
            .flat_map(|block| block.children.iter().cloned())
            .collect();
        let ids: Vec<String> = reader.raw.keys().cloned().collect();
        let mut detached = Vec::new();
        for id in ids.iter().filter(|id| !referenced.contains(*id)) {
            if let Some(node) = reader.build(id, 0)? {
                detached.push(node);
            }
        }
        for id in &ids {
            if let Some(node) = reader.build(id, 0)? {
                detached.push(node);
            }
        }

        Ok(PageSnapshot {
            doc_id: self.guid().to_string(),
            root,
            detached,
            surface_ref_registration: self.surface_ref_registration(),
        })
    }
}

fn read_raw_block(page: &PageDocSession, identity: TypeIdentity) -> DocResult<RawBlock> {
    let session = page.inner();
    let mut flavour = String::new();
    let mut version = None;
    let mut children = Vec::new();
    let mut entries = BTreeMap::new();
    for (key, value) in session.read_map(&TypeTarget::Identity(identity))? {
        match (key.as_str(), value) {
            ("sys:flavour", SessionReadValue::Any(Any::String(s))) => flavour = s,
            ("sys:version", SessionReadValue::Any(any)) => {
                version = any_as_f64(&any).map(|v| v as i64);
            }
            ("sys:children", SessionReadValue::Array(array)) => {
                for item in session.read_array(&TypeTarget::Identity(array))? {
                    if let SessionReadValue::Any(Any::String(child)) = item {
                        children.push(child);
                    }
                }
            }
            (_, value) => {
                entries.insert(key, value);
            }
        }
    }
    Ok(RawBlock {
        flavour,
        version,
        children,
        entries,
    })
}

fn decode_leaf_block(
    page: &PageDocSession,
    block_id: &str,
    identity: TypeIdentity,
) -> DocResult<CachedLeafBlock> {
    let raw = read_raw_block(page, identity)?;
    let sys_created_at = raw.entries.get("sys:createdAt").and_then(|v| match v {
        SessionReadValue::Any(any) => any_as_f64(any).map(|n| n as i64),
        _ => None,
    });
    let mut props = BTreeMap::new();
    for (key, value) in &raw.entries {
        if key.starts_with("prop:") {
            props.insert(key.clone(), page.export_y_value(value)?);
        }
    }
    let reader = SnapshotReader {
        page,
        raw: BTreeMap::new(),
        visited: BTreeSet::new(),
    };
    let (content, surface_order) = if raw.flavour == "affine:surface" {
        let (elements, order) = reader.surface_elements_with_order(
            block_id,
            raw.entries.get("prop:elements"),
            props.get("prop:elements"),
        )?;
        (
            BlockContent::Surface {
                element_count: elements.len(),
                elements,
            },
            order,
        )
    } else {
        (reader.read_content(block_id, &raw, &props, &[])?, None)
    };
    Ok(CachedLeafBlock {
        flavour: raw.flavour,
        version: raw.version,
        children: raw.children,
        sys_created_at,
        props,
        content,
        surface_order,
    })
}

fn assemble_snapshot(
    page: &PageDocSession,
    leaves: &BTreeMap<String, CachedLeafBlock>,
) -> PageSnapshot {
    let mut visited: HashSet<&str> = HashSet::with_capacity(leaves.len());
    let root = leaves
        .iter()
        .find(|(_, leaf)| leaf.flavour == "affine:page")
        .and_then(|(id, _)| build_cached_node(leaves, id, 0, &mut visited));

    let mut detached = Vec::new();
    if visited.len() < leaves.len() {
        let referenced: HashSet<&str> = leaves
            .values()
            .flat_map(|leaf| leaf.children.iter().map(String::as_str))
            .collect();
        for id in leaves.keys().filter(|id| !referenced.contains(id.as_str())) {
            if let Some(node) = build_cached_node(leaves, id, 0, &mut visited) {
                detached.push(node);
            }
        }
        if visited.len() < leaves.len() {
            for id in leaves.keys() {
                if let Some(node) = build_cached_node(leaves, id, 0, &mut visited) {
                    detached.push(node);
                }
            }
        }
    }

    PageSnapshot {
        doc_id: page.guid().to_string(),
        root,
        detached,
        surface_ref_registration: page.surface_ref_registration(),
    }
}

fn build_cached_node<'a>(
    leaves: &'a BTreeMap<String, CachedLeafBlock>,
    id: &'a str,
    depth: usize,
    visited: &mut HashSet<&'a str>,
) -> Option<BlockNode> {
    if depth > MAX_BLOCK_DEPTH {
        return None;
    }
    let (stored_id, leaf) = leaves.get_key_value(id)?;
    if !visited.insert(stored_id.as_str()) {
        return None;
    }
    let mut children = Vec::with_capacity(leaf.children.len());
    for child_id in &leaf.children {
        if let Some(child) = build_cached_node(leaves, child_id, depth + 1, visited) {
            children.push(child);
        }
    }
    assign_numbered_indices(&mut children);

    let mut content = leaf.content.clone();
    if let BlockContent::Database(db) = &mut content {
        db.rows = build_database_rows(leaves, &children);
    }
    Some(BlockNode {
        id: stored_id.clone(),
        flavour: leaf.flavour.clone(),
        version: leaf.version,
        content,
        props: leaf.props.clone(),
        children,
    })
}

fn build_database_rows(
    leaves: &BTreeMap<String, CachedLeafBlock>,
    children: &[BlockNode],
) -> Vec<DatabaseRow> {
    children
        .iter()
        .map(|child| {
            let title = match &child.content {
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                    text.clone()
                }
                _ => RichText::default(),
            };
            let created_at = child
                .props
                .get("prop:meta:createdAt")
                .and_then(json_as_i64)
                .or_else(|| leaves.get(&child.id).and_then(|raw| raw.sys_created_at));
            DatabaseRow {
                row_id: child.id.clone(),
                title,
                created_at,
            }
        })
        .collect()
}

fn json_as_i64(value: &JsonValue) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().filter(|n| n.is_finite()).map(|n| n as i64))
}

impl SnapshotReader<'_> {
    pub(super) fn load(&mut self) -> DocResult {
        for (block_id, value) in self.page.inner().read_map(self.page.blocks_target())? {
            let SessionReadValue::Map(identity) = value else {
                continue;
            };
            let raw = read_raw_block(self.page, identity)?;
            self.raw.insert(block_id, raw);
        }
        Ok(())
    }

    pub(super) fn build(&mut self, id: &str, depth: usize) -> DocResult<Option<BlockNode>> {
        if depth > MAX_BLOCK_DEPTH || !self.raw.contains_key(id) || !self.visited.insert(id.into())
        {
            return Ok(None);
        }
        let Some(child_ids) = self.raw.get(id).map(|b| b.children.clone()) else {
            return Ok(None);
        };
        let mut children = Vec::with_capacity(child_ids.len());
        for child_id in &child_ids {
            if let Some(child) = self.build(child_id, depth + 1)? {
                children.push(child);
            }
        }
        assign_numbered_indices(&mut children);

        let Some(block) = self.raw.get(id) else {
            return Ok(None);
        };
        let mut props = BTreeMap::new();
        for (key, value) in &block.entries {
            if key.starts_with("prop:") {
                props.insert(key.clone(), self.page.export_y_value(value)?);
            }
        }
        let content = self.read_content(id, block, &props, &children)?;
        Ok(Some(BlockNode {
            id: id.to_string(),
            flavour: block.flavour.clone(),
            version: block.version,
            content,
            props,
            children,
        }))
    }

    pub(super) fn surface_elements(
        &self,
        surface_id: &str,
        value: Option<&SessionReadValue>,
        normalized: Option<&JsonValue>,
    ) -> DocResult<Vec<SurfaceElement>> {
        Ok(self
            .surface_elements_with_order(surface_id, value, normalized)?
            .0)
    }

    pub(super) fn surface_elements_with_order(
        &self,
        surface_id: &str,
        value: Option<&SessionReadValue>,
        normalized: Option<&JsonValue>,
    ) -> DocResult<(Vec<SurfaceElement>, Option<Vec<String>>)> {
        let Some(SessionReadValue::Map(elements)) = value else {
            return Ok((vec![], None));
        };
        let session = self.page.inner();
        let Some(SessionReadValue::Map(value)) =
            session.get_map_value(&TypeTarget::Identity(elements.clone()), "value")?
        else {
            return Ok((vec![], None));
        };
        let Some(raw) = normalized
            .and_then(|v| v.get("value"))
            .and_then(JsonValue::as_object)
        else {
            return Ok((vec![], None));
        };
        let map_entries = session.read_map(&TypeTarget::Identity(value))?;
        let ordered_ids = self
            .page
            .refresh_surface_element_order(surface_id, &map_entries);
        let mut by_id: BTreeMap<String, SessionReadValue> = map_entries.into_iter().collect();
        let mut elements = Vec::with_capacity(ordered_ids.len());
        for id in &ordered_ids {
            let Some(value) = by_id.remove(id) else {
                continue;
            };
            let properties = raw.get(id).unwrap_or(&JsonValue::Null);
            let (props, text) = if let SessionReadValue::Map(identity) = value {
                let key = if properties["type"] == "group" {
                    "title"
                } else {
                    "text"
                };
                let field = session.get_map_value(&TypeTarget::Identity(identity), key)?;
                (properties.clone(), self.rich_text(field.as_ref())?)
            } else {
                (serde_json::json!({"value":properties}), RichText::default())
            };
            elements.push(SurfaceElement::from_properties(id.clone(), props, text));
        }
        elements.sort_by(|a, b| a.index.cmp(&b.index));
        Ok((elements, Some(ordered_ids)))
    }
}

/// Number each run of consecutive `numbered` list siblings. An explicit positive
/// `prop:order` restarts the run at that value, otherwise the run counts up from 1.
pub(super) fn assign_numbered_indices(children: &mut [BlockNode]) {
    let mut previous: Option<u32> = None;
    for child in children {
        previous = match &mut child.content {
            BlockContent::List {
                kind: ListType::Numbered,
                order,
                numbered_index,
                ..
            } => {
                let index = order
                    .and_then(|value| u32::try_from(value).ok())
                    .filter(|value| *value > 0)
                    .unwrap_or_else(|| previous.map_or(1, |value| value.saturating_add(1)));
                *numbered_index = Some(index);
                Some(index)
            }
            _ => None,
        };
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use y_octo::{
        Any, SessionChangedType, SessionCommit, SessionOriginKind, SessionTxOrigin, SessionValue,
        TextAttributes, TypeIdentity, TypePath, TypeTarget,
    };

    use super::*;
    use crate::{
        DocResult,
        schema::{
            BlockSpec, ConnectorEndpointSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec,
            DatabaseViewSpec, ListType, ParagraphType, SurfaceElementSpec,
        },
        session::PageDocSession,
    };

    fn assert_matches_uncached(page: &PageDocSession, step: &str) -> DocResult<PageSnapshot> {
        let cached_first = page.read_page_snapshot()?;
        let cached_second = page.read_page_snapshot()?;
        let uncached = page.read_page_snapshot_uncached()?;
        assert_eq!(
            cached_first, uncached,
            "first cached read mismatch at {step}"
        );
        assert_eq!(
            cached_second, uncached,
            "second cached read mismatch at {step}"
        );
        Ok(cached_first)
    }

    fn seed_rich_page(client_id: u64) -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("doc:cache-parity", client_id)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Cache Parity".into(),
            },
            None,
            None,
            1,
        )?;
        page.add_block(
            "note",
            BlockSpec::Note {
                xywh: Some("[0,0,800,600]".into()),
            },
            Some("root"),
            None,
            2,
        )?;
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 3)?;
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "First paragraph".into(),
            },
            Some("note"),
            None,
            4,
        )?;
        page.add_block(
            "l1",
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: "Item one".into(),
                checked: false,
                order: None,
            },
            Some("note"),
            None,
            5,
        )?;
        page.add_block(
            "l2",
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: "Item two".into(),
                checked: false,
                order: None,
            },
            Some("note"),
            None,
            6,
        )?;
        page.add_block(
            "l3",
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: "Item three".into(),
                checked: false,
                order: None,
            },
            Some("note"),
            None,
            7,
        )?;
        let mut cells = BTreeMap::new();
        cells.insert(
            "r1".to_string(),
            BTreeMap::from([
                (
                    "col-status".to_string(),
                    DatabaseCellSpec::Text("opt-a".into()),
                ),
                (
                    "col-note".to_string(),
                    DatabaseCellSpec::RichText("cell 1".into()),
                ),
            ]),
        );
        page.add_block(
            "db",
            BlockSpec::Database(DatabaseSpec {
                title: "Tasks".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "col-status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({"options": [{"id": "opt-a", "value": "A", "color": "gray"}]}),
                    },
                    DatabaseColumnSpec {
                        id: "col-note".into(),
                        column_type: "rich-text".into(),
                        name: "Note".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v1".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({"columns": [{"id": "title", "width": 200}]}),
                }],
                cells,
            }),
            Some("note"),
            None,
            8,
        )?;
        page.add_block(
            "r1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Row one".into(),
            },
            Some("db"),
            None,
            9,
        )?;
        page.add_block(
            "r2",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Row two".into(),
            },
            Some("db"),
            None,
            10,
        )?;
        page.add_surface_element(
            "surface",
            "s1",
            "a0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[0,0,120,60]".into(),
                seed: 1,
                filled: true,
                text: Some("Box A".into()),
            },
            11,
        )?;
        page.add_surface_element(
            "surface",
            "c1",
            "a1",
            SurfaceElementSpec::Connector {
                source: ConnectorEndpointSpec::element("s1", None),
                target: ConnectorEndpointSpec::point(200.0, 50.0),
                mode: 1,
                seed: 2,
                text: Some("Link".into()),
                label_xywh: None,
            },
            12,
        )?;
        Ok(page)
    }

    #[test]
    fn page_doc_session_remains_send() {
        fn assert_send<T: Send>() {}
        assert_send::<PageDocSession>();
    }

    #[test]
    fn cached_snapshot_matches_uncached_across_full_edit_lifecycle() -> DocResult {
        let mut page = seed_rich_page(10)?;
        let mut peer = PageDocSession::new("doc:cache-parity", 20)?;
        peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
        assert_matches_uncached(&page, "initial seed")?;
        assert_matches_uncached(&peer, "initial peer seed")?;

        // 1. Paragraph typing, formatting, undo, redo (verify exact single-block eviction).
        page.stop_capturing()?;
        page.insert_text("p1", "prop:text", 5, " edited", 1000)?;
        {
            let cache = page.snapshot_cache_mut();
            assert!(cache.is_initialized());
            assert!(!cache.leaves.contains_key("p1"));
            assert!(cache.leaves.contains_key("db"));
            assert!(cache.leaves.contains_key("surface"));
            assert!(cache.dirty_blocks.contains("p1"));
            assert_eq!(cache.dirty_blocks.len(), 1);
        }
        assert_matches_uncached(&page, "paragraph insert")?;
        page.stop_capturing()?;
        let mut bold = TextAttributes::new();
        bold.insert("bold".into(), Any::True);
        page.format_text("p1", "prop:text", 0, 5, bold, 2000)?;
        assert_matches_uncached(&page, "paragraph format")?;
        assert!(page.undo()?.is_some());
        assert_matches_uncached(&page, "undo format")?;
        assert!(page.redo()?.is_some());
        assert_matches_uncached(&page, "redo format")?;

        // 2. Numbered list insertion, deletion, type toggle, explicit prop:order restart.
        page.stop_capturing()?;
        page.set_block_prop(
            "l2",
            "prop:type",
            SessionValue::Any(Any::String("bulleted".into())),
            3000,
        )?;
        assert_matches_uncached(&page, "list toggle to bulleted")?;
        page.set_block_prop(
            "l2",
            "prop:type",
            SessionValue::Any(Any::String("numbered".into())),
            3100,
        )?;
        page.set_block_prop("l2", "prop:order", SessionValue::Any(Any::Integer(7)), 3200)?;
        assert_matches_uncached(&page, "numbered list order restart")?;
        page.delete_block_subtree("note", "l1", 3300)?;
        assert_matches_uncached(&page, "delete numbered item")?;

        // 3. Database child row title edit (db leaf stays cached, rows still refresh) & cell edit.
        page.stop_capturing()?;
        page.insert_text("r1", "prop:text", 7, " updated", 4000)?;
        {
            let cache = page.snapshot_cache_mut();
            assert!(cache.leaves.contains_key("db"));
            assert!(!cache.leaves.contains_key("r1"));
        }
        let snap_after_row = assert_matches_uncached(&page, "database child row title edit")?;
        let BlockContent::Database(db) = &snap_after_row.block("db").unwrap().content else {
            panic!("expected database");
        };
        assert_eq!(db.rows[0].title.plain, "Row one updated");

        // Database child sys:createdAt fallback via inner_mut().
        page.inner_mut().map_set(
            &TypeTarget::Path(TypePath::root("blocks").key("r2")),
            "sys:createdAt".into(),
            SessionValue::Any(Any::Integer(1_700_000_000)),
        )?;
        let snap_created = assert_matches_uncached(&page, "inner_mut sys:createdAt")?;
        let BlockContent::Database(db_created) = &snap_created.block("db").unwrap().content else {
            panic!("expected database");
        };
        assert_eq!(db_created.rows[1].created_at, Some(1_700_000_000));

        // Database cell edit + row reorder + reparenting.
        page.set_database_cell_value(
            "db",
            "r1",
            "col-status",
            DatabaseCellSpec::Text("opt-b".into()),
            4500,
        )?;
        assert_matches_uncached(&page, "database cell edit")?;
        page.reorder_child("db", "r2", 0, 4600)?;
        assert_matches_uncached(&page, "database row reorder")?;
        page.reparent_block("r2", "db", "note", 0, 4700)?;
        assert_matches_uncached(&page, "reparent row out of database")?;

        // 4. Surface element mutation, z-order change, group registration, equal-index remote sync.
        page.set_surface_element_field(
            "surface",
            "s1",
            "index",
            SessionValue::Any(Any::String("z9".into())),
            5000,
        )?;
        assert_matches_uncached(&page, "surface z-order change")?;
        page.add_surface_element(
            "surface",
            "g1",
            "a2",
            SurfaceElementSpec::Group {
                seed: 3,
                title: "Group 1".into(),
                children: vec!["s1".into()],
            },
            5100,
        )?;
        assert_matches_uncached(&page, "surface group add")?;
        page.splice_surface_element_text("surface", "s1", "text", 5, 0, "!", 5200)?;
        assert_matches_uncached(&page, "surface label splice")?;

        // Remote sync to peer (equal-index elements + accumulated updates + undo/redo).
        page.add_surface_element(
            "surface",
            "z-eq",
            "b0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[10,10,40,40]".into(),
                seed: 4,
                filled: false,
                text: None,
            },
            5300,
        )?;
        page.add_surface_element(
            "surface",
            "a-eq",
            "b0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[20,20,40,40]".into(),
                seed: 5,
                filled: false,
                text: None,
            },
            5400,
        )?;
        assert_matches_uncached(&page, "surface equal-index local")?;

        let diff = page.encode_diff_v1(&peer.encode_state_vector_v1()?)?;
        peer.apply_remote_update_v1(&diff)?;
        let peer_snap = assert_matches_uncached(&peer, "peer apply_remote_update_v1")?;
        assert_eq!(peer_snap, page.read_page_snapshot()?);

        // 5. Open transaction read (tx_depth > 0) must bypass cache without polluting it.
        page.structural_edit(6000, |tx_page| {
            tx_page.insert_text("p1", "prop:text", 0, "TX ", 6000)?;
            let mid = tx_page.read_page_snapshot()?;
            let mid_uncached = tx_page.read_page_snapshot_uncached()?;
            assert_eq!(mid, mid_uncached);
            Ok(())
        })?;
        assert_matches_uncached(&page, "post structural_edit with mid-tx read")?;

        // 6. Outer inner_mut() transaction + undo/redo of surface & structural changes.
        page.inner_mut().begin_tx(SessionTxOrigin::Tracked)?;
        page.insert_text("p1", "prop:text", 0, "RAW ", 6100)?;
        assert_matches_uncached(&page, "inside inner_mut tx")?;
        page.inner_mut().commit_tx()?;
        assert_matches_uncached(&page, "after inner_mut commit_tx")?;

        assert!(page.undo()?.is_some());
        assert_matches_uncached(&page, "final undo")?;
        assert!(page.redo()?.is_some());
        assert_matches_uncached(&page, "final redo")?;

        // 7. Detached / cyclic blocks remain identical between cached and uncached paths.
        page.add_block(
            "orphan",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Detached".into(),
            },
            None,
            None,
            7000,
        )?;
        assert_matches_uncached(&page, "detached block")?;
        Ok(())
    }

    #[test]
    fn invalidate_commits_fails_closed_on_ambiguous_or_non_blocks_changes() -> DocResult {
        let make_commit = |changed: Vec<SessionChangedType>| SessionCommit {
            revision: 1,
            update: Vec::new(),
            is_local: true,
            origin_kind: SessionOriginKind::LocalTransact,
            changed,
            subdocs_added: Vec::new(),
            subdocs_removed: Vec::new(),
            can_undo: false,
            can_redo: false,
            selection_meta: None,
        };
        let cases = [
            ("empty changed", vec![]),
            (
                "missing path",
                vec![SessionChangedType {
                    identity: TypeIdentity::Root("blocks".into()),
                    path: None,
                    keys: vec!["p1".into()],
                }],
            ),
            (
                "non-blocks root",
                vec![SessionChangedType {
                    identity: TypeIdentity::Root("meta".into()),
                    path: Some(TypePath::root("meta")),
                    keys: vec!["title".into()],
                }],
            ),
            (
                "root empty keys",
                vec![SessionChangedType {
                    identity: TypeIdentity::Root("blocks".into()),
                    path: Some(TypePath::root("blocks")),
                    keys: vec![],
                }],
            ),
            (
                "indexed first segment",
                vec![SessionChangedType {
                    identity: TypeIdentity::Root("blocks".into()),
                    path: Some(TypePath::root("blocks").index(0)),
                    keys: vec![],
                }],
            ),
        ];

        for (label, changed) in cases {
            let page = seed_rich_page(33)?;
            page.read_page_snapshot()?;
            let mut cache = page.snapshot_cache_mut();
            assert!(cache.is_initialized(), "{label}: expected initialized");
            cache.invalidate_commits(&[make_commit(changed)]);
            assert!(
                !cache.is_initialized() && cache.leaves.is_empty(),
                "{label}: expected fail-closed full clear"
            );
        }

        // Exact eviction for top-level keys and deep nested block paths (including nested Index).
        let page = seed_rich_page(34)?;
        page.read_page_snapshot()?;
        {
            let mut cache = page.snapshot_cache_mut();
            cache.invalidate_commits(&[make_commit(vec![
                SessionChangedType {
                    identity: TypeIdentity::Root("blocks".into()),
                    path: Some(TypePath::root("blocks")),
                    keys: vec!["l1".into()],
                },
                SessionChangedType {
                    identity: TypeIdentity::Root("blocks".into()),
                    path: Some(
                        TypePath::root("blocks")
                            .key("db")
                            .key("prop:columns")
                            .index(0),
                    ),
                    keys: vec!["name".into()],
                },
            ])]);
            assert!(cache.is_initialized());
            assert!(!cache.leaves.contains_key("l1"));
            assert!(!cache.leaves.contains_key("db"));
            assert!(cache.leaves.contains_key("p1"));
            assert!(cache.leaves.contains_key("surface"));
            assert_eq!(
                cache.dirty_blocks,
                BTreeSet::from(["db".into(), "l1".into()])
            );
        }
        assert_matches_uncached(&page, "after exact commit eviction")?;
        Ok(())
    }
}
