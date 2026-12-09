//! Incremental per-block leaf read cache for [`PageDocSession::read_page_snapshot`].
//!
//! Only leaf block data decoded from `y-octo` is cached per block ID. Tree assembly,
//! reachability (`detached` / cycle cuts), numbered list runs (`assign_numbered_indices`),
//! and `affine:database` row derivation (`DatabaseData::rows`) always run across live
//! assembled children so cross-block invariants never drift.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use serde_json::Value as JsonValue;
use y_octo::{Any, PathSegment, SessionCommit, SessionReadValue, TypeIdentity, TypeTarget};

use crate::{
    DocResult,
    schema::ListType,
    session::{PageDocSession, SelectionSnapshot},
};

use super::{
    BlockContent, BlockNode, DatabaseRow, MAX_BLOCK_DEPTH, PageSnapshot, RawBlock, RichText,
    SnapshotReader, SurfaceElement, SurfaceRefRegistration, any_as_f64,
};

#[derive(Default)]
struct SurfaceElementDirtyPatch {
    dirty_ids: BTreeSet<String>,
    membership_changed: bool,
}

struct CachedSurfaceElements {
    value_map_id: TypeIdentity,
    order: Vec<String>,
}

struct CachedLeafBlock {
    flavour: String,
    version: Option<i64>,
    children: Vec<String>,
    sys_created_at: Option<i64>,
    props: BTreeMap<String, JsonValue>,
    content: BlockContent,
    surface: Option<CachedSurfaceElements>,
}

/// Per-session L2 leaf cache for [`PageDocSession::read_page_snapshot`].
///
/// Contains only owned `Send` data (never `Rc`) so [`PageDocSession`] remains `Send`.
#[derive(Default)]
pub(crate) struct SnapshotReadCache {
    initialized: bool,
    leaves: BTreeMap<String, CachedLeafBlock>,
    dirty_blocks: BTreeSet<String>,
    dirty_surface_elements: BTreeMap<String, SurfaceElementDirtyPatch>,
    surface_ids: BTreeSet<String>,
    assembled: Option<Arc<PageSnapshot>>,
}

impl SnapshotReadCache {
    pub(crate) fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub(crate) fn clear(&mut self) {
        self.initialized = false;
        self.leaves.clear();
        self.dirty_blocks.clear();
        self.dirty_surface_elements.clear();
        self.surface_ids.clear();
        self.assembled = None;
    }

    pub(crate) fn mark_dirty(&mut self, block_id: &str) {
        if !self.initialized {
            return;
        }
        self.assembled = None;
        self.leaves.remove(block_id);
        self.surface_ids.remove(block_id);
        self.dirty_surface_elements.remove(block_id);
        if !self.dirty_blocks.contains(block_id) {
            self.dirty_blocks.insert(block_id.to_owned());
        }
    }

    fn mark_surface_dirty(&mut self, sid: &str, el_ids: &[String], membership_changed: bool) {
        self.assembled = None;
        if self.dirty_blocks.contains(sid)
            || !self.leaves.get(sid).is_some_and(|l| l.surface.is_some())
        {
            return self.mark_dirty(sid);
        }
        let patch = self
            .dirty_surface_elements
            .entry(sid.to_owned())
            .or_default();
        patch.membership_changed |= membership_changed;
        patch.dirty_ids.extend(el_ids.iter().cloned());
    }

    /// Evict blocks or surface elements touched by `commits`. Fails closed (full clear) on
    /// any non-`blocks` root, missing path, indexed root segment, or empty change summary.
    pub(crate) fn invalidate_commits(&mut self, commits: &[SessionCommit<SelectionSnapshot>]) {
        if !self.initialized {
            return;
        }
        for commit in commits {
            if commit.changed.is_empty() {
                return self.clear();
            }
            for change in &commit.changed {
                let Some(path) = change.path.as_ref().filter(|p| p.root == "blocks") else {
                    return self.clear();
                };
                use PathSegment::{Index, Key};
                match path.segments.as_slice() {
                    [] if change.keys.is_empty() => return self.clear(),
                    [] => change.keys.iter().for_each(|id| self.mark_dirty(id)),
                    [Index(_), ..] => return self.clear(),
                    [Key(sid), Key(pe), Key(val), Key(el_id), ..]
                        if pe == "prop:elements" && val == "value" =>
                    {
                        // Depth >= 4: mark the element dirty even when `keys` is empty (Y.Text)
                        // or a deeper segment is `Index` (nested Y.Array).
                        self.mark_surface_dirty(sid, std::slice::from_ref(el_id), false);
                    }
                    [Key(sid), Key(pe), Key(val)]
                        if pe == "prop:elements" && val == "value" && !change.keys.is_empty() =>
                    {
                        self.mark_surface_dirty(sid, &change.keys, true);
                    }
                    [Key(block_id), ..] => self.mark_dirty(block_id),
                }
            }
        }
    }

    fn store_leaf(&mut self, block_id: String, leaf: CachedLeafBlock) {
        if leaf.flavour == "affine:surface" {
            self.surface_ids.insert(block_id.clone());
        } else {
            self.surface_ids.remove(&block_id);
        }
        self.leaves.insert(block_id, leaf);
    }
}

impl PageDocSession {
    /// Read the whole `blocks` tree into a shared [`PageSnapshot`], reusing the cached
    /// assembled snapshot when no cached leaf or reference registration changed.
    pub fn read_page_snapshot_arc(&self) -> DocResult<Arc<PageSnapshot>> {
        // Bypass cache while a transaction is open because uncommitted edits have not
        // yet passed through `record_revision`.
        if self.tx_depth() > 0 {
            return self.read_page_snapshot_uncached().map(Arc::new);
        }
        let mut cache = self.snapshot_cache_mut();
        if let Err(err) = self.refresh_snapshot_cache(&mut cache) {
            cache.clear();
            return Err(err);
        }
        let registration = self.surface_ref_registration();
        if let Some(snap) = &cache.assembled
            && Arc::ptr_eq(&snap.surface_ref_registration, &registration)
        {
            return Ok(Arc::clone(snap));
        }
        let snap = Arc::new(assemble_snapshot(self, &cache.leaves, registration));
        cache.assembled = Some(Arc::clone(&snap));
        Ok(snap)
    }

    /// Read the whole `blocks` tree into a typed, ordered [`PageSnapshot`].
    pub fn read_page_snapshot(&self) -> DocResult<PageSnapshot> {
        self.read_page_snapshot_arc().map(Arc::unwrap_or_clone)
    }

    fn refresh_snapshot_cache(&self, cache: &mut SnapshotReadCache) -> DocResult {
        if !cache.initialized {
            cache.clear();
            for (id, value) in self.inner().read_map(self.blocks_target())? {
                if let SessionReadValue::Map(ident) = value {
                    let leaf = decode_leaf_block(self, &id, ident)?;
                    cache.store_leaf(id, leaf);
                }
            }
            cache.initialized = true;
            return Ok(());
        }
        for (sid, patch) in std::mem::take(&mut cache.dirty_surface_elements) {
            let patched = cache.dirty_blocks.contains(&sid)
                || cache
                    .leaves
                    .get_mut(&sid)
                    .map(|l| patch_surface_leaf(self, &sid, l, &patch))
                    .transpose()?
                    .unwrap_or(false);
            if !patched {
                cache.mark_dirty(&sid);
            }
        }
        // Re-decode any surface block whose canvas tie-break order changed out of band.
        let drifted: Vec<String> = cache
            .surface_ids
            .iter()
            .filter(|sid| {
                cache
                    .leaves
                    .get(*sid)
                    .and_then(|l| l.surface.as_ref())
                    .is_some_and(|s| !self.surface_element_order_matches(sid, &s.order))
            })
            .cloned()
            .collect();
        drifted.iter().for_each(|sid| cache.mark_dirty(sid));
        for id in std::mem::take(&mut cache.dirty_blocks) {
            if let Some(SessionReadValue::Map(ident)) =
                self.inner().get_map_value(self.blocks_target(), &id)?
            {
                let leaf = decode_leaf_block(self, &id, ident)?;
                cache.store_leaf(id, leaf);
            } else {
                cache.leaves.remove(&id);
                cache.surface_ids.remove(&id);
            }
        }
        Ok(())
    }

    /// Cold full-document read bypassing [`SnapshotReadCache`].
    pub(crate) fn read_page_snapshot_uncached(&self) -> DocResult<PageSnapshot> {
        let mut reader = snapshot_reader(self);
        reader.load()?;
        let root_id = reader
            .raw
            .iter()
            .find(|(_, b)| b.flavour == "affine:page")
            .map(|(id, _)| id.clone());
        let root = root_id
            .map(|id| reader.build(&id, 0))
            .transpose()?
            .flatten();

        // Detached subtrees start at unvisited blocks nobody else references; whatever is
        // still unvisited afterwards sits on a reference cycle and is cut at its lowest id.
        let referenced: BTreeSet<String> = reader
            .raw
            .values()
            .flat_map(|b| b.children.iter().cloned())
            .collect();
        let ids: Vec<String> = reader.raw.keys().cloned().collect();
        let mut detached = Vec::new();
        for id in ids
            .iter()
            .filter(|id| !referenced.contains(*id))
            .chain(&ids)
        {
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

fn snapshot_reader(page: &PageDocSession) -> SnapshotReader<'_> {
    SnapshotReader {
        page,
        raw: BTreeMap::new(),
        visited: BTreeSet::new(),
    }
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
    let is_surface = raw.flavour == "affine:surface";
    let mut props = BTreeMap::new();
    for (key, value) in &raw.entries {
        if key.starts_with("prop:")
            && !super::rich_blocks::skip_prop_export(&raw.flavour, key, value)
        {
            props.insert(key.clone(), page.export_y_value(value)?);
        }
    }
    let (content, surface) = if is_surface {
        decode_surface_prop_elements(page, block_id, raw.entries.get("prop:elements"), &mut props)?
    } else {
        (
            snapshot_reader(page).decode_leaf_content(block_id, &raw, &mut props)?,
            None,
        )
    };
    Ok(CachedLeafBlock {
        flavour: raw.flavour,
        version: raw.version,
        children: raw.children,
        sys_created_at,
        props,
        content,
        surface,
    })
}

fn decode_surface_prop_elements(
    page: &PageDocSession,
    block_id: &str,
    value: Option<&SessionReadValue>,
    props: &mut BTreeMap<String, JsonValue>,
) -> DocResult<(BlockContent, Option<CachedSurfaceElements>)> {
    let (mut elements, mut surface) = (Vec::new(), None);
    if let Some(SessionReadValue::Map(outer_id)) = value {
        let session = page.inner();
        let outer = session.read_map(&TypeTarget::Identity(outer_id.clone()))?;
        let mut outer_json = serde_json::Map::with_capacity(outer.len());
        let reader = snapshot_reader(page);
        for (k, v) in outer {
            if k == "value"
                && let SessionReadValue::Map(value_map_id) = v
            {
                let entries = session.read_map(&TypeTarget::Identity(value_map_id.clone()))?;
                let order = page.refresh_surface_element_order(block_id, &entries);
                let mut by_id: HashMap<_, _> = entries.into_iter().collect();
                let mut val_json = serde_json::Map::with_capacity(order.len());
                elements = Vec::with_capacity(order.len());
                for id in &order {
                    if let Some(el_val) = by_id.remove(id) {
                        let (el_json, el) = decode_surface_element(&reader, id, &el_val)?;
                        val_json.insert(id.clone(), el_json);
                        elements.push(el);
                    }
                }
                elements.sort_by(|a, b| a.index.cmp(&b.index));
                outer_json.insert(k, JsonValue::Object(val_json));
                surface = Some(CachedSurfaceElements {
                    value_map_id,
                    order,
                });
            } else {
                outer_json.insert(k, page.export_y_value(&v)?);
            }
        }
        props.insert("prop:elements".to_owned(), JsonValue::Object(outer_json));
    } else if let Some(other) = value {
        props.insert("prop:elements".to_owned(), page.export_y_value(other)?);
    }
    let content = BlockContent::Surface {
        element_count: elements.len(),
        elements,
    };
    Ok((content, surface))
}

fn patch_surface_leaf(
    page: &PageDocSession,
    sid: &str,
    leaf: &mut CachedLeafBlock,
    patch: &SurfaceElementDirtyPatch,
) -> DocResult<bool> {
    let (
        Some(surface),
        BlockContent::Surface {
            element_count,
            elements,
        },
        Some(value_json),
    ) = (
        leaf.surface.as_mut(),
        &mut leaf.content,
        leaf.props
            .get_mut("prop:elements")
            .and_then(|v| v.as_object_mut()?.get_mut("value")?.as_object_mut()),
    )
    else {
        return Ok(false);
    };
    let target = TypeTarget::Identity(surface.value_map_id.clone());
    let mut needs_resort = patch.membership_changed;
    if patch.membership_changed {
        let map_entries = page.inner().read_map(&target)?;
        surface.order = page.refresh_surface_element_order(sid, &map_entries);
    }
    let reader = snapshot_reader(page);
    let single = patch.dirty_ids.len() == 1;
    if !single {
        elements.retain(|el| !patch.dirty_ids.contains(&el.id));
        needs_resort = true;
    }
    for el_id in &patch.dirty_ids {
        let existing = single
            .then(|| elements.iter().position(|el| el.id == *el_id))
            .flatten();
        if let Some(el_val) = page.inner().get_map_value(&target, el_id)? {
            let (el_json, new_el) = decode_surface_element(&reader, el_id, &el_val)?;
            value_json.insert(el_id.clone(), el_json);
            if let Some(slot) = existing.and_then(|i| elements.get_mut(i)) {
                needs_resort |= slot.index != new_el.index;
                *slot = new_el;
            } else {
                elements.push(new_el);
                needs_resort = true;
            }
        } else {
            value_json.remove(el_id);
            if let Some(pos) = existing {
                elements.swap_remove(pos);
                needs_resort = true;
            }
        }
    }
    if elements.len() != surface.order.len() || value_json.len() != surface.order.len() {
        return Ok(false);
    }
    if needs_resort {
        let rank: HashMap<_, _> = surface
            .order
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        if elements.iter().any(|el| !rank.contains_key(el.id.as_str())) {
            return Ok(false);
        }
        elements.sort_by(|a, b| {
            a.index
                .cmp(&b.index)
                .then_with(|| rank.get(a.id.as_str()).cmp(&rank.get(b.id.as_str())))
        });
    }
    *element_count = elements.len();
    Ok(true)
}

fn decode_surface_element(
    reader: &SnapshotReader<'_>,
    id: &str,
    value: &SessionReadValue,
) -> DocResult<(JsonValue, SurfaceElement)> {
    let page = reader.page;
    let SessionReadValue::Map(identity) = value else {
        let el_json = page.export_y_value(value)?;
        let wrapped = serde_json::json!({ "value": el_json.clone() });
        let el = SurfaceElement::from_properties(id.to_owned(), wrapped, RichText::default());
        return Ok((el_json, el));
    };
    let entries = page
        .inner()
        .read_map(&TypeTarget::Identity(identity.clone()))?;
    let mut map = serde_json::Map::with_capacity(entries.len());
    let (mut text_field, mut title_field) = (None, None);
    for (k, v) in entries {
        match k.as_str() {
            "text" => {
                text_field = Some(v);
                map.insert(k, JsonValue::Null);
            }
            "title" => {
                title_field = Some(v);
                map.insert(k, JsonValue::Null);
            }
            _ => {
                map.insert(k, page.export_y_value(&v)?);
            }
        }
    }
    let is_group = map.get("type").and_then(JsonValue::as_str) == Some("group");
    let (primary_key, primary, secondary_key, secondary) = if is_group {
        ("title", title_field, "text", text_field)
    } else {
        ("text", text_field, "title", title_field)
    };
    if let Some(v) = secondary {
        map.insert(secondary_key.to_owned(), page.export_y_value(&v)?);
    }
    let text = match primary {
        Some(SessionReadValue::Text(text_id)) => {
            let (rich, json) = reader.read_y_text_with_json(&text_id)?;
            map.insert(primary_key.to_owned(), json);
            rich
        }
        Some(v) => {
            map.insert(primary_key.to_owned(), page.export_y_value(&v)?);
            reader.rich_text(Some(&v))?
        }
        None => RichText::default(),
    };
    let el_json = JsonValue::Object(map);
    let el = SurfaceElement::from_properties(id.to_owned(), el_json.clone(), text);
    Ok((el_json, el))
}

fn assemble_snapshot(
    page: &PageDocSession,
    leaves: &BTreeMap<String, CachedLeafBlock>,
    surface_ref_registration: Arc<SurfaceRefRegistration>,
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
        for id in leaves
            .keys()
            .filter(|id| !referenced.contains(id.as_str()))
            .chain(leaves.keys())
        {
            if let Some(node) = build_cached_node(leaves, id, 0, &mut visited) {
                detached.push(node);
            }
        }
    }

    PageSnapshot {
        doc_id: page.guid().to_string(),
        root,
        detached,
        surface_ref_registration,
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
        let session = self.page.inner();
        let (Some(SessionReadValue::Map(elements)), Some(raw)) =
            (value, normalized.and_then(|v| v.get("value")?.as_object()))
        else {
            return Ok(vec![]);
        };
        let Some(SessionReadValue::Map(value)) =
            session.get_map_value(&TypeTarget::Identity(elements.clone()), "value")?
        else {
            return Ok(vec![]);
        };
        let map_entries = session.read_map(&TypeTarget::Identity(value))?;
        let ordered_ids = self
            .page
            .refresh_surface_element_order(surface_id, &map_entries);
        let mut by_id: BTreeMap<String, SessionReadValue> = map_entries.into_iter().collect();
        let mut elements = Vec::with_capacity(ordered_ids.len());
        for id in &ordered_ids {
            let Some(val) = by_id.remove(id) else {
                continue;
            };
            let properties = raw.get(id).unwrap_or(&JsonValue::Null);
            let (props, text) = if let SessionReadValue::Map(identity) = val {
                let key = if properties["type"] == "group" {
                    "title"
                } else {
                    "text"
                };
                let field = session.get_map_value(&TypeTarget::Identity(identity), key)?;
                (properties.clone(), self.rich_text(field.as_ref())?)
            } else {
                (
                    serde_json::json!({ "value": properties }),
                    RichText::default(),
                )
            };
            elements.push(SurfaceElement::from_properties(id.clone(), props, text));
        }
        elements.sort_by(|a, b| a.index.cmp(&b.index));
        Ok(elements)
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

    #[test]
    fn surface_element_incremental_patch_matches_cold_and_uncached_reads() -> DocResult {
        let assert_cold_cache_parity =
            |page: &PageDocSession, step: &str| -> DocResult<PageSnapshot> {
                let snap = assert_matches_uncached(page, step)?;
                *page.snapshot_cache_mut() = SnapshotReadCache::default();
                let cold_snap = page.read_page_snapshot()?;
                assert_eq!(snap, cold_snap, "cold SnapshotReadCache mismatch at {step}");
                Ok(snap)
            };
        let assert_cold_parity = |page: &PageDocSession, step: &str| -> DocResult<PageSnapshot> {
            let snap = assert_matches_uncached(page, step)?;
            let mut cold = PageDocSession::new(page.guid(), page.client_id() + 100)?;
            cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
            let cold_snap = cold.read_page_snapshot()?;
            assert_eq!(snap, cold_snap, "cold session mismatch at {step}");
            Ok(snap)
        };

        let mut page = seed_rich_page(50)?;
        let mut peer = PageDocSession::new("doc:cache-parity", 60)?;
        peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let initial = assert_cold_parity(&page, "initial cold load")?;
        assert_eq!(
            initial.block("surface").unwrap().props["prop:elements"]["type"],
            json!("$blocksuite:internal:native$")
        );
        peer.read_page_snapshot()?;

        // 1. Single-element field edit patches only that element without evicting surface.
        page.set_surface_element_field(
            "surface",
            "s1",
            "xywh",
            SessionValue::Any(Any::String("[50,60,140,80]".into())),
            1000,
        )?;
        {
            let cache = page.snapshot_cache_mut();
            assert!(cache.dirty_blocks.is_empty());
            assert!(cache.leaves.contains_key("surface"));
            let patch = cache.dirty_surface_elements.get("surface").unwrap();
            assert_eq!(patch.dirty_ids, BTreeSet::from(["s1".to_string()]));
            assert!(!patch.membership_changed);
        }
        assert_cold_parity(&page, "single element xywh edit")?;

        // 2. Nested Y.Text edit (`change.keys == []`) stays element-granular (depth >= 4).
        page.splice_surface_element_text("surface", "s1", "text", 5, 0, " typed", 1100)?;
        {
            let cache = page.snapshot_cache_mut();
            assert!(cache.dirty_blocks.is_empty());
            let patch = cache.dirty_surface_elements.get("surface").unwrap();
            assert_eq!(patch.dirty_ids, BTreeSet::from(["s1".to_string()]));
            assert!(!patch.membership_changed);
        }
        let after_text = assert_cold_parity(&page, "surface element Y.Text splice")?;
        assert_eq!(
            after_text.block("surface").unwrap().props["prop:elements"]["type"],
            json!("$blocksuite:internal:native$")
        );

        // 3. Depth >= 4 nested Index stays element-granular. Depth == 3 empty keys fails closed.
        let make_commit = |path: TypePath, keys: Vec<String>| SessionCommit {
            revision: 1,
            update: Vec::new(),
            is_local: true,
            origin_kind: SessionOriginKind::LocalTransact,
            changed: vec![SessionChangedType {
                identity: TypeIdentity::Root("blocks".into()),
                path: Some(path),
                keys,
            }],
            subdocs_added: Vec::new(),
            subdocs_removed: Vec::new(),
            can_undo: false,
            can_redo: false,
            selection_meta: None,
        };
        {
            let mut cache = page.snapshot_cache_mut();
            cache.invalidate_commits(&[make_commit(
                TypePath::root("blocks")
                    .key("surface")
                    .key("prop:elements")
                    .key("value")
                    .key("s1")
                    .key("points")
                    .index(0),
                vec![],
            )]);
            assert!(cache.dirty_blocks.is_empty());
            assert_eq!(
                cache.dirty_surface_elements["surface"].dirty_ids,
                BTreeSet::from(["s1".to_string()])
            );
            cache.invalidate_commits(&[make_commit(
                TypePath::root("blocks")
                    .key("surface")
                    .key("prop:elements")
                    .key("value"),
                vec![],
            )]);
            assert!(cache.dirty_blocks.contains("surface"));
            assert!(!cache.dirty_surface_elements.contains_key("surface"));
        }
        assert_cold_parity(&page, "after depth-3 empty-keys fallback")?;

        // 4. Add/remove elements and equal-index CRDT tie-break order (z-tie before a-tie).
        for (id, idx, ts) in [("z-tie", "m0", 1200), ("a-tie", "m0", 1300)] {
            page.add_surface_element(
                "surface",
                id,
                idx,
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[0,0,40,40]".into(),
                    seed: 7,
                    filled: false,
                    text: Some(id.into()),
                },
                ts,
            )?;
            {
                let cache = page.snapshot_cache_mut();
                assert!(cache.dirty_blocks.is_empty());
                let patch = cache.dirty_surface_elements.get("surface").unwrap();
                assert!(patch.membership_changed);
                assert_eq!(patch.dirty_ids, BTreeSet::from([id.to_string()]));
            }
            assert_cold_parity(&page, &format!("add {id}"))?;
        }
        // Moving s1 onto the same index "m0" triggers resort using surface.order tie-break.
        page.set_surface_element_field(
            "surface",
            "s1",
            "index",
            SessionValue::Any(Any::String("m0".into())),
            1400,
        )?;
        let tie_snap = assert_cold_parity(&page, "equal-index resort")?;
        let BlockContent::Surface { elements, .. } = &tie_snap.block("surface").unwrap().content
        else {
            panic!("expected surface");
        };
        let tie_ids: Vec<&str> = elements
            .iter()
            .filter(|el| el.index == "m0")
            .map(|el| el.id.as_str())
            .collect();
        assert_eq!(tie_ids, ["s1", "z-tie", "a-tie"]);

        page.remove_surface_element("surface", "z-tie", 1500)?;
        {
            let cache = page.snapshot_cache_mut();
            assert!(cache.dirty_blocks.is_empty());
            assert!(cache.dirty_surface_elements["surface"].membership_changed);
        }
        assert_cold_parity(&page, "remove z-tie")?;

        // 5. Preserve outer prop:elements keys (marker + custom metadata) across cold & patch.
        page.inner_mut().map_set(
            &TypeTarget::Path(TypePath::root("blocks").key("surface").key("prop:elements")),
            "$blocksuite:internal:native$".into(),
            SessionValue::Any(Any::True),
        )?;
        page.inner_mut().map_set(
            &TypeTarget::Path(TypePath::root("blocks").key("surface").key("prop:elements")),
            "customMeta".into(),
            SessionValue::Any(Any::String("keep-me".into())),
        )?;
        let with_meta = assert_cold_parity(&page, "cold load with custom outer key")?;
        assert_eq!(
            with_meta.block("surface").unwrap().props["prop:elements"]["type"],
            json!("$blocksuite:internal:native$")
        );
        assert_eq!(
            with_meta.block("surface").unwrap().props["prop:elements"]["$blocksuite:internal:native$"],
            json!(true)
        );
        assert_eq!(
            with_meta.block("surface").unwrap().props["prop:elements"]["customMeta"],
            json!("keep-me")
        );
        page.set_surface_element_field(
            "surface",
            "a-tie",
            "xywh",
            SessionValue::Any(Any::String("[12,34,56,78]".into())),
            1600,
        )?;
        let after_meta_patch = assert_cold_parity(&page, "incremental patch keeps outer keys")?;
        assert_eq!(
            after_meta_patch.block("surface").unwrap().props["prop:elements"]["type"],
            json!("$blocksuite:internal:native$")
        );
        assert_eq!(
            after_meta_patch.block("surface").unwrap().props["prop:elements"]["customMeta"],
            json!("keep-me")
        );
        assert_eq!(
            after_meta_patch.block("surface").unwrap().props["prop:elements"]["$blocksuite:internal:native$"],
            json!(true)
        );

        // 6. Same-transaction mixed edit (`prop:elements.value` + `sys:children`) clears patch.
        page.structural_edit(1700, |tx| {
            tx.set_surface_element_field(
                "surface",
                "a-tie",
                "xywh",
                SessionValue::Any(Any::String("[1,2,3,4]".into())),
                1700,
            )?;
            tx.add_block(
                "frame-mixed",
                BlockSpec::Frame {
                    title: "Mixed".into(),
                    xywh: Some("[0,0,200,200]".into()),
                    presentation_index: Some("a0".into()),
                },
                Some("surface"),
                None,
                1700,
            )?;
            Ok(())
        })?;
        {
            let cache = page.snapshot_cache_mut();
            assert!(cache.dirty_blocks.contains("surface"));
            assert!(!cache.dirty_surface_elements.contains_key("surface"));
        }
        assert_cold_parity(&page, "mixed transaction surface+children")?;

        // 7. Remote field/text edits stay incremental. Membership changes clear the patch.
        peer.apply_remote_update_v1(&page.encode_diff_v1(&peer.encode_state_vector_v1()?)?)?;
        assert_cold_cache_parity(&peer, "peer synced before remote edits")?;
        let base_sv = page.encode_state_vector_v1()?;
        peer.set_surface_element_field(
            "surface",
            "s1",
            "xywh",
            SessionValue::Any(Any::String("[99,88,77,66]".into())),
            1800,
        )?;
        peer.splice_surface_element_text("surface", "s1", "text", 0, 0, "Remote ", 1850)?;
        page.apply_remote_update_v1(&peer.encode_diff_v1(&base_sv)?)?;
        {
            let cache = page.snapshot_cache_mut();
            assert!(cache.dirty_blocks.is_empty());
            assert_eq!(
                cache.dirty_surface_elements["surface"].dirty_ids,
                BTreeSet::from(["s1".to_string()])
            );
        }
        assert_cold_parity(&page, "remote element field+text edit")?;

        let before_add_sv = page.encode_state_vector_v1()?;
        peer.add_surface_element(
            "surface",
            "remote-el",
            "m0",
            SurfaceElementSpec::Group {
                seed: 9,
                title: "Remote Group".into(),
                children: vec!["s1".into()],
            },
            1900,
        )?;
        page.apply_remote_update_v1(&peer.encode_diff_v1(&before_add_sv)?)?;
        {
            let cache = page.snapshot_cache_mut();
            assert!(cache.dirty_blocks.contains("surface"));
            assert!(!cache.dirty_surface_elements.contains_key("surface"));
        }
        assert_cold_cache_parity(&page, "remote element add")?;

        // Group title Y.Text incremental edit.
        page.splice_surface_element_text("surface", "remote-el", "title", 6, 0, " Edited", 2000)?;
        {
            let cache = page.snapshot_cache_mut();
            assert!(cache.dirty_blocks.is_empty());
            assert_eq!(
                cache.dirty_surface_elements["surface"].dirty_ids,
                BTreeSet::from(["remote-el".to_string()])
            );
        }
        assert_cold_cache_parity(&page, "group title Y.Text splice")?;
        Ok(())
    }

    #[test]
    fn single_pass_cold_load_and_editable_text_match_reference() -> DocResult {
        use crate::read::DatabaseCellValue;
        use std::collections::BTreeMap;
        use y_octo::{TextDeltaOp, TextInsert};

        let plain_text_val = |s: &str| {
            SessionValue::Text(vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(s.into()),
                format: None,
            }])
        };

        let mut page = seed_rich_page(99)?;

        // 1. Paragraph with empty Content::String("") + Embed + formatted text (uncoalesced splits).
        let p_id = "p-embed";
        let p_text_target = TypeTarget::Path(TypePath::root("blocks").key(p_id).key("prop:text"));
        page.add_block(
            p_id,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("note"),
            None,
            1000,
        )?;
        // Build uncoalesced splits: "" + embed + "a" + "b" (same attrs) -> read_editable_text keeps raw splits.
        let mut bold = BTreeMap::new();
        bold.insert("bold".into(), Any::True);
        page.apply_text_delta(
            p_id,
            "prop:text",
            &[
                TextDeltaOp::Insert {
                    insert: TextInsert::Text(String::new()),
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(vec![Any::String("chip".into()), Any::Integer(7)]),
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("a".into()),
                    format: Some(bold.clone()),
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("b".into()),
                    format: Some(bold),
                },
            ],
            1005,
        )?;
        let (editable_rich, editable_json) = page.read_editable_text(p_id)?;
        let ref_editable_json = page.export_y_value(
            &page
                .inner()
                .get_map_value(
                    &TypeTarget::Path(TypePath::root("blocks").key(p_id)),
                    "prop:text",
                )?
                .unwrap(),
        )?;
        assert_eq!(editable_json, ref_editable_json);
        assert_eq!(
            editable_rich.plain,
            page.inner().read_text_string(&p_text_target)?
        );
        assert_eq!(
            editable_rich.delta,
            page.inner().read_text_delta(&p_text_target)?
        );

        // 2. Pseudo-text Any::String on paragraph prop:text and frame prop:title.
        page.add_block(
            "p-pseudo",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("note"),
            None,
            1010,
        )?;
        page.inner_mut().map_set(
            &TypeTarget::Path(TypePath::root("blocks").key("p-pseudo")),
            "prop:text".into(),
            SessionValue::Any(Any::String("pseudo-text".into())),
        )?;
        page.add_block(
            "frame-pseudo",
            BlockSpec::Frame {
                title: String::new(),
                xywh: Some("[0,0,100,100]".into()),
                presentation_index: None,
            },
            Some("surface"),
            None,
            1020,
        )?;
        page.inner_mut().map_set(
            &TypeTarget::Path(TypePath::root("blocks").key("frame-pseudo")),
            "prop:title".into(),
            SessionValue::Any(Any::String("pseudo-title".into())),
        )?;

        // 3. Surface shape + connector with inlineCode: true, plus redundant "title" on shape and "text" on group.
        let mut inline_code = BTreeMap::new();
        inline_code.insert("inlineCode".into(), Any::True);
        page.set_surface_element_field(
            "surface",
            "s1",
            "text",
            SessionValue::Text(vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("code".into()),
                format: Some(inline_code),
            }]),
            1025,
        )?;
        page.set_surface_element_field(
            "surface",
            "s1",
            "title",
            SessionValue::Any(Any::String("extra-title".into())),
            1030,
        )?;
        page.add_surface_element(
            "surface",
            "g-extra",
            "z9",
            SurfaceElementSpec::Group {
                seed: 3,
                title: "Group Title".into(),
                children: vec!["s1".into()],
            },
            1040,
        )?;
        page.set_surface_element_field(
            "surface",
            "g-extra",
            "text",
            SessionValue::Any(Any::String("extra-group-text".into())),
            1050,
        )?;

        // 4. Nested affine:table with non-colon key & extra cell metadata + flat affine:table with bad_no_colon key.
        page.add_block(
            "tbl-nested",
            BlockSpec::Table { rows: vec![] },
            Some("note"),
            None,
            1060,
        )?;
        let tbl_nested_target = TypeTarget::Path(TypePath::root("blocks").key("tbl-nested"));
        let cell_map = vec![
            ("bg".into(), SessionValue::Any(Any::String("#fff".into()))),
            ("text".into(), plain_text_val("cell-val")),
        ];
        page.inner_mut().map_set(
            &tbl_nested_target,
            "prop:cells".into(),
            SessionValue::Map(vec![
                ("bad_no_colon".into(), SessionValue::Any(Any::Integer(42))),
                ("r1:c1".into(), SessionValue::Map(cell_map)),
            ]),
        )?;

        page.add_block(
            "tbl-flat",
            BlockSpec::Table { rows: vec![] },
            Some("note"),
            None,
            1070,
        )?;
        let tbl_flat_target = TypeTarget::Path(TypePath::root("blocks").key("tbl-flat"));
        page.inner_mut().map_set(
            &tbl_flat_target,
            "prop:cells.r1:c1.text".into(),
            plain_text_val("flat-cell"),
        )?;
        page.inner_mut().map_set(
            &tbl_flat_target,
            "prop:cells.bad_no_colon.text".into(),
            plain_text_val("bad-flat"),
        )?;

        // 5. Database with corrupted outer row, extra cell keys, missing "value", and duplicate MultiSelect.
        let db_cells = TypeTarget::Path(TypePath::root("blocks").key("db").key("prop:cells"));
        page.inner_mut().map_set(
            &db_cells,
            "corrupt-row".into(),
            SessionValue::Any(Any::String("broken".into())),
        )?;
        let extra_cell = vec![
            (
                "columnId".into(),
                SessionValue::Any(Any::String("c-extra".into())),
            ),
            ("customKey".into(), SessionValue::Any(Any::Integer(99))),
        ];
        let no_val_row = vec![("c-extra".into(), SessionValue::Map(extra_cell))];
        page.inner_mut().map_set(
            &db_cells,
            "row-missing-val".into(),
            SessionValue::Map(no_val_row),
        )?;

        let dup_cell = vec![
            (
                "columnId".into(),
                SessionValue::Any(Any::String("c-multi".into())),
            ),
            (
                "value".into(),
                SessionValue::Array(vec![
                    SessionValue::Any(Any::String("a".into())),
                    SessionValue::Any(Any::String("a".into())),
                    SessionValue::Any(Any::String("b".into())),
                ]),
            ),
        ];
        let dup_row = vec![("c-multi".into(), SessionValue::Map(dup_cell))];
        page.inner_mut().map_set(
            &db_cells,
            "row-dup-multi".into(),
            SessionValue::Map(dup_row),
        )?;

        // Cold-load parity against uncached SnapshotReader::build across the entire snapshot!
        let mut cold = PageDocSession::new(page.guid(), page.client_id() + 200)?;
        cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let snap = assert_matches_uncached(&cold, "single-pass cold load")?;

        // Verify P0-2: props["prop:elements"] was NOT mutated with "code": true on shape s1.
        let surface_node = snap
            .root
            .as_ref()
            .and_then(|r| r.children.iter().find(|c| c.id == "surface"))
            .expect("surface node");
        let s1_json_text = &surface_node.props["prop:elements"]["value"]["s1"]["text"];
        let has_injected_code = s1_json_text
            .as_array()
            .into_iter()
            .flatten()
            .any(|op| op.get("attributes").and_then(|a| a.get("code")).is_some());
        assert!(
            !has_injected_code,
            "props must not receive injected code:true"
        );
        assert_eq!(
            surface_node.props["prop:elements"]["value"]["s1"]["title"],
            json!("extra-title")
        );
        assert_eq!(
            surface_node.props["prop:elements"]["value"]["g-extra"]["text"],
            json!("extra-group-text")
        );

        // Verify P0-3: nested table did not synthesize flat keys; flat table kept bad_no_colon.
        let note = snap
            .root
            .as_ref()
            .and_then(|r| r.children.iter().find(|c| c.id == "note"))
            .expect("note");
        let tbl_nested = note.children.iter().find(|c| c.id == "tbl-nested").unwrap();
        assert!(!tbl_nested.props.contains_key("prop:cells.r1:c1.text"));
        assert_eq!(tbl_nested.props["prop:cells"]["bad_no_colon"], json!(42));
        let tbl_flat = note.children.iter().find(|c| c.id == "tbl-flat").unwrap();
        assert!(tbl_flat.props.contains_key("prop:cells.bad_no_colon.text"));

        // Verify P0-4: database keeps corrupt row, extra keys, missing value -> Null, and un-deduped JSON MultiSelect.
        let db_node = note.children.iter().find(|c| c.id == "db").unwrap();
        assert_eq!(db_node.props["prop:cells"]["corrupt-row"], json!("broken"));
        assert_eq!(
            db_node.props["prop:cells"]["row-missing-val"]["c-extra"]["customKey"],
            json!(99)
        );
        assert_eq!(
            db_node.props["prop:cells"]["row-dup-multi"]["c-multi"]["value"],
            json!(["a", "a", "b"])
        );
        if let BlockContent::Database(db) = &db_node.content {
            assert_eq!(
                db.cell("row-missing-val", "c-extra"),
                Some(&DatabaseCellValue::Null)
            );
            assert_eq!(
                db.cell("row-dup-multi", "c-multi"),
                Some(&DatabaseCellValue::MultiSelect(vec![
                    "a".into(),
                    "b".into()
                ]))
            );
        } else {
            panic!("expected Database content");
        }
        Ok(())
    }

    #[test]
    fn read_page_snapshot_arc_reuses_steady_arc_and_invalidates_on_edits_registration_and_tx()
    -> DocResult {
        let mut page = seed_rich_page(55)?;
        let first = page.read_page_snapshot_arc()?;
        let second = page.read_page_snapshot_arc()?;
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(*first, page.read_page_snapshot_uncached()?);

        // Leaf text mutation invalidates assembled snapshot.
        page.insert_text("p1", "prop:text", 0, "Edit ", 10)?;
        let after_text = page.read_page_snapshot_arc()?;
        assert!(!Arc::ptr_eq(&first, &after_text));
        assert_eq!(*after_text, page.read_page_snapshot_uncached()?);

        // Surface registration change invalidates assembled snapshot via Arc::ptr_eq.
        page.add_block(
            "frame-1",
            BlockSpec::Frame {
                title: "Frame 1".into(),
                xywh: None,
                presentation_index: None,
            },
            Some("surface"),
            None,
            11,
        )?;
        let after_frame = page.read_page_snapshot_arc()?;
        assert!(!Arc::ptr_eq(&after_text, &after_frame));
        assert_eq!(
            after_frame.surface_ref_registration.frame_ids.as_ref(),
            ["frame-1"]
        );

        // Out-of-band registration swap without leaf dirtiness still triggers reassembly.
        {
            let mut cache = page.snapshot_cache_mut();
            let mut stale = (*after_frame).clone();
            stale.surface_ref_registration = Arc::default();
            cache.assembled = Some(Arc::new(stale));
        }
        let refreshed = page.read_page_snapshot_arc()?;
        assert_eq!(
            refreshed.surface_ref_registration.frame_ids.as_ref(),
            ["frame-1"]
        );
        assert!(Arc::ptr_eq(
            &refreshed.surface_ref_registration,
            &page.surface_ref_registration()
        ));

        // Open transaction bypasses cache without overwriting cached assembled Arc.
        page.inner_mut().begin_tx(SessionTxOrigin::Tracked)?;
        let in_tx = page.read_page_snapshot_arc()?;
        assert_eq!(*in_tx, page.read_page_snapshot_uncached()?);
        assert!(page.snapshot_cache_mut().assembled.is_none());
        let _ = page.inner_mut().commit_tx()?;
        let after_tx = page.read_page_snapshot_arc()?;
        assert_eq!(*after_tx, page.read_page_snapshot_uncached()?);
        Ok(())
    }
}
