//! Tree assembly, in-place snapshot patching, reclaim, and surface leaf patching
//! for [`super::cache::SnapshotReadCache`].

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use serde_json::Value as JsonValue;
use y_octo::{SessionReadValue, TypeIdentity, TypeTarget};

use crate::{DocResult, schema::ListType, session::PageDocSession};

use super::{
    BlockContent, BlockLookup, BlockNode, DatabaseRow, MAX_BLOCK_DEPTH, PageSnapshot, RichText,
    SnapshotReader, SurfaceElement, SurfaceElementKind, SurfaceRefRegistration,
    block_lookup::{TrimmedPropsMeta, standard_trimmed_mask},
    cache::{SnapshotReadCache, snapshot_reader},
};

#[derive(Default)]
pub(super) struct SurfaceElementDirtyPatch {
    pub(super) dirty_ids: BTreeSet<String>,
    pub(super) membership_changed: bool,
}

pub(super) struct CachedSurfaceElements {
    pub(super) value_map_id: TypeIdentity,
    pub(super) order: Vec<String>,
}

pub(super) struct OwnedLeafPayload {
    pub(super) props: BTreeMap<String, JsonValue>,
    pub(super) content: BlockContent,
}

pub(super) enum LeafPayload {
    Owned(Box<OwnedLeafPayload>),
    InAssembled,
}

pub(crate) struct CachedLeafBlock {
    pub(super) flavour: String,
    pub(super) version: Option<i64>,
    pub(crate) children: Vec<String>,
    pub(super) sys_created_at: Option<i64>,
    pub(super) payload: LeafPayload,
    pub(super) surface: Option<Box<CachedSurfaceElements>>,
    pub(super) trimmed_flags: u8,
    pub(crate) irregular_children: bool,
}

impl SnapshotReadCache {
    /// The cached blocks and the ids of at most `max_dirty` blocks to read from the document,
    /// or `None` when the two sets do not cover the block tree.
    pub(crate) fn partial_topology_leaves(
        &self,
        max_dirty: usize,
    ) -> Option<(&BTreeMap<String, CachedLeafBlock>, &BTreeSet<String>)> {
        let evicted_are_dirty =
            || (self.evicted_topology.keys()).all(|id| self.dirty_blocks.contains(id));
        (self.is_initialized()
            && self.pending_topology_patch.is_none()
            && self.incoming_topology_hint.is_none()
            && self.non_map_blocks.is_empty()
            && self.dirty_surface_elements.is_empty()
            && self.dirty_blocks.len() <= max_dirty
            && evicted_are_dirty())
        .then_some((&self.leaves, &self.dirty_blocks))
    }
}

#[derive(Clone, Debug)]
pub(super) enum PathSteps {
    Inline([usize; 4], u8),
    Heap(Vec<usize>),
}

impl PathSteps {
    pub(super) fn from_slice(steps: &[usize]) -> Self {
        if steps.len() <= 4 {
            let mut buf = [0usize; 4];
            buf[..steps.len()].copy_from_slice(steps);
            Self::Inline(buf, steps.len() as u8)
        } else {
            Self::Heap(steps.to_vec())
        }
    }

    pub(super) fn as_slice(&self) -> &[usize] {
        match self {
            Self::Inline(buf, len) => &buf[..usize::from(*len)],
            Self::Heap(vec) => vec.as_slice(),
        }
    }

    pub(super) fn as_mut_slice(&mut self) -> &mut [usize] {
        match self {
            Self::Inline(buf, len) => &mut buf[..usize::from(*len)],
            Self::Heap(vec) => vec.as_mut_slice(),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum NodePath {
    Root(PathSteps),
    Detached(usize, PathSteps),
}

enum ResolvedTarget<'a> {
    Top(&'a mut BlockNode),
    Child {
        parent: &'a mut BlockNode,
        slot: usize,
    },
}

pub(super) fn surface_has_mindmap(content: &BlockContent) -> bool {
    matches!(
        content,
        BlockContent::Surface { elements, .. }
            if elements
                .iter()
                .any(|el| matches!(el.kind, SurfaceElementKind::Mindmap(_)))
    )
}

pub(super) fn resolve_node_ref<'a>(
    snap: &'a PageSnapshot,
    path: &NodePath,
) -> Option<&'a BlockNode> {
    let (mut current, steps) = match path {
        NodePath::Root(steps) => (snap.root.as_ref()?, steps.as_slice()),
        NodePath::Detached(idx, steps) => (snap.detached.get(*idx)?, steps.as_slice()),
    };
    for &step in steps {
        current = current.children.get(step)?;
    }
    Some(current)
}

pub(super) fn resolve_node_mut<'a>(
    snap: &'a mut PageSnapshot,
    path: &NodePath,
) -> Option<&'a mut BlockNode> {
    let (mut current, steps) = match path {
        NodePath::Root(steps) => (snap.root.as_mut()?, steps.as_slice()),
        NodePath::Detached(idx, steps) => (snap.detached.get_mut(*idx)?, steps.as_slice()),
    };
    for &step in steps {
        current = current.children.get_mut(step)?;
    }
    Some(current)
}

pub(super) fn leaf_content<'a>(
    leaves: &'a BTreeMap<String, CachedLeafBlock>,
    assembled: Option<&'a PageSnapshot>,
    assembled_paths: &HashMap<String, NodePath>,
    id: &str,
) -> Option<&'a BlockContent> {
    let leaf = leaves.get(id)?;
    match &leaf.payload {
        LeafPayload::Owned(owned) => Some(&owned.content),
        LeafPayload::InAssembled => {
            let snap = assembled?;
            let path = assembled_paths.get(id)?;
            let node = resolve_node_ref(snap, path)?;
            (node.id == id).then_some(&node.content)
        }
    }
}

pub(super) fn decode_surface_element(
    reader: &SnapshotReader<'_>,
    id: &str,
    value: &SessionReadValue,
) -> DocResult<(SurfaceElement, Option<JsonValue>)> {
    let page = reader.page;
    let SessionReadValue::Map(identity) = value else {
        let el_json = page.export_y_value(value)?;
        let wrapped = serde_json::json!({ "value": el_json.clone() });
        return Ok((
            SurfaceElement::from_properties(id.to_owned(), wrapped, RichText::default()),
            Some(el_json),
        ));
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
    Ok((
        SurfaceElement::from_properties(id.to_owned(), JsonValue::Object(map), text),
        None,
    ))
}

fn update_sparse_surface_non_map(
    props: &mut BTreeMap<String, JsonValue>,
    el_id: &str,
    raw_non_map: Option<JsonValue>,
) {
    if let Some(raw_json) = raw_non_map {
        let outer = props
            .entry("prop:elements".to_owned())
            .or_insert_with(|| JsonValue::Object(serde_json::Map::new()));
        if let JsonValue::Object(outer_map) = outer {
            let val = outer_map
                .entry("value")
                .or_insert_with(|| JsonValue::Object(serde_json::Map::new()));
            if let JsonValue::Object(val_map) = val {
                val_map.insert(el_id.to_owned(), raw_json);
            }
        }
    } else if let Some(JsonValue::Object(outer_map)) = props.get_mut("prop:elements") {
        let remove_val = if let Some(JsonValue::Object(val_map)) = outer_map.get_mut("value") {
            val_map.remove(el_id);
            val_map.is_empty()
        } else {
            false
        };
        if remove_val {
            outer_map.remove("value");
        }
        if outer_map.is_empty() {
            props.remove("prop:elements");
        }
    }
}

pub(super) fn patch_surface_leaf_parts(
    page: &PageDocSession,
    sid: &str,
    surface: Option<&mut CachedSurfaceElements>,
    content: &mut BlockContent,
    props: &mut BTreeMap<String, JsonValue>,
    patch: &SurfaceElementDirtyPatch,
) -> DocResult<bool> {
    let (
        Some(surface),
        BlockContent::Surface {
            element_count,
            elements,
        },
    ) = (surface, content)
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
            let (new_el, raw_non_map) = decode_surface_element(&reader, el_id, &el_val)?;
            update_sparse_surface_non_map(props, el_id, raw_non_map);
            if let Some(slot) = existing.and_then(|i| elements.get_mut(i)) {
                needs_resort |= slot.index != new_el.index;
                *slot = new_el;
            } else {
                elements.push(new_el);
                needs_resort = true;
            }
        } else {
            update_sparse_surface_non_map(props, el_id, None);
            if let Some(pos) = existing {
                elements.swap_remove(pos);
                needs_resort = true;
            }
        }
    }
    if elements.len() != surface.order.len() {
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

fn reset_derived_content_fields(content: &mut BlockContent) {
    match content {
        BlockContent::List { numbered_index, .. } => *numbered_index = None,
        BlockContent::Database(db) => db.rows.clear(),
        _ => {}
    }
}

fn reclaim_owned_tree(root: BlockNode, leaves: &mut BTreeMap<String, CachedLeafBlock>) {
    let mut stack = vec![root];
    while let Some(mut node) = stack.pop() {
        stack.append(&mut node.children);
        if let Some(leaf) = leaves.get_mut(&node.id)
            && matches!(leaf.payload, LeafPayload::InAssembled)
        {
            reset_derived_content_fields(&mut node.content);
            leaf.payload = LeafPayload::Owned(Box::new(OwnedLeafPayload {
                props: node.props,
                content: node.content,
            }));
        }
    }
}

fn reclaim_shared_tree(root: &BlockNode, leaves: &mut BTreeMap<String, CachedLeafBlock>) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        stack.extend(node.children.iter());
        if let Some(leaf) = leaves.get_mut(&node.id)
            && matches!(leaf.payload, LeafPayload::InAssembled)
        {
            let mut content = node.content.clone();
            reset_derived_content_fields(&mut content);
            leaf.payload = LeafPayload::Owned(Box::new(OwnedLeafPayload {
                props: node.props.clone(),
                content,
            }));
        }
    }
}

/// Reclaim unmodified `InAssembled` payloads from `prev_arc` back into `leaves`
/// before full reassembly. Moves payloads with zero clones when exclusively owned,
/// and clones read-only when external holders share `prev_arc`.
pub(super) fn reclaim_from_prev(
    prev_arc: Arc<PageSnapshot>,
    leaves: &mut BTreeMap<String, CachedLeafBlock>,
) {
    match Arc::try_unwrap(prev_arc) {
        Ok(owned) => {
            if let Some(root) = owned.root {
                reclaim_owned_tree(root, leaves);
            }
            for node in owned.detached {
                reclaim_owned_tree(node, leaves);
            }
        }
        Err(shared) => {
            if let Some(root) = &shared.root {
                reclaim_shared_tree(root, leaves);
            }
            for node in &shared.detached {
                reclaim_shared_tree(node, leaves);
            }
        }
    }
}

pub(super) fn assemble_snapshot(
    page: &PageDocSession,
    leaves: &mut BTreeMap<String, CachedLeafBlock>,
    surface_ref_registration: Arc<SurfaceRefRegistration>,
    mut paths: Option<&mut HashMap<String, NodePath>>,
) -> PageSnapshot {
    if let Some(map) = paths.as_deref_mut() {
        map.clear();
        map.reserve(leaves.len());
    }
    let mut visited: HashSet<String> = HashSet::with_capacity(leaves.len());
    let mut cursor: Vec<usize> = Vec::new();
    let root_id = leaves
        .iter()
        .find(|(_, leaf)| leaf.flavour == "affine:page")
        .map(|(id, _)| id.clone());
    let root = root_id.and_then(|id| {
        build_cached_node(
            leaves,
            &id,
            0,
            &mut visited,
            None,
            &mut cursor,
            paths.as_deref_mut(),
        )
    });

    let mut detached = Vec::new();
    if visited.len() < leaves.len() {
        let referenced: HashSet<String> = leaves
            .values()
            .flat_map(|leaf| leaf.children.iter().cloned())
            .collect();
        let all_ids: Vec<String> = leaves.keys().cloned().collect();
        for id in all_ids
            .iter()
            .filter(|id| !referenced.contains(id.as_str()))
            .chain(&all_ids)
        {
            if visited.contains(id.as_str()) {
                continue;
            }
            let detached_idx = detached.len();
            cursor.clear();
            if let Some(node) = build_cached_node(
                leaves,
                id,
                0,
                &mut visited,
                Some(detached_idx),
                &mut cursor,
                paths.as_deref_mut(),
            ) {
                detached.push(node);
            }
        }
    }

    let mut non_standard_flags = BTreeMap::new();
    for (id, leaf) in leaves.iter() {
        if leaf.trimmed_flags != standard_trimmed_mask(&leaf.flavour) {
            non_standard_flags.insert(id.clone(), leaf.trimmed_flags);
        }
    }
    PageSnapshot {
        doc_id: page.guid().to_string(),
        root,
        detached,
        surface_ref_registration,
        lookup: BlockLookup::with_trimmed(TrimmedPropsMeta { non_standard_flags }),
    }
}

fn build_cached_node(
    leaves: &mut BTreeMap<String, CachedLeafBlock>,
    id: &str,
    depth: usize,
    visited: &mut HashSet<String>,
    detached_root: Option<usize>,
    cursor: &mut Vec<usize>,
    mut paths: Option<&mut HashMap<String, NodePath>>,
) -> Option<BlockNode> {
    if depth > MAX_BLOCK_DEPTH || !leaves.contains_key(id) || !visited.insert(id.to_owned()) {
        return None;
    }
    if let Some(map) = paths.as_deref_mut() {
        let steps = PathSteps::from_slice(cursor);
        let path = match detached_root {
            None => NodePath::Root(steps),
            Some(idx) => NodePath::Detached(idx, steps),
        };
        map.insert(id.to_owned(), path);
    }
    let child_ids = {
        let leaf = leaves.get_mut(id)?;
        std::mem::take(&mut leaf.children)
    };
    let mut children = Vec::with_capacity(child_ids.len());
    for child_id in &child_ids {
        cursor.push(children.len());
        if let Some(child) = build_cached_node(
            leaves,
            child_id,
            depth + 1,
            visited,
            detached_root,
            cursor,
            paths.as_deref_mut(),
        ) {
            children.push(child);
        }
        cursor.pop();
    }
    assign_numbered_indices(&mut children);

    let db_rows = leaves
        .get(id)
        .is_some_and(|leaf| {
            matches!(
                &leaf.payload,
                LeafPayload::Owned(owned) if matches!(owned.content, BlockContent::Database(_))
            )
        })
        .then(|| build_database_rows(leaves, &children));

    let leaf = leaves.get_mut(id)?;
    leaf.children = child_ids;
    let flavour = leaf.flavour.clone();
    let version = leaf.version;
    let (props, mut content) = match &mut leaf.payload {
        LeafPayload::Owned(owned) if surface_has_mindmap(&owned.content) => {
            let mut projected = owned.content.clone();
            super::mindmap_conflicts::project_mindmap_owners(&mut projected);
            (owned.props.clone(), projected)
        }
        payload => match std::mem::replace(payload, LeafPayload::InAssembled) {
            LeafPayload::Owned(owned) => (owned.props, owned.content),
            LeafPayload::InAssembled => return None,
        },
    };
    if let (BlockContent::Database(db), Some(rows)) = (&mut content, db_rows) {
        db.rows = rows;
    }
    Some(BlockNode {
        id: id.to_owned(),
        flavour,
        version,
        content,
        props,
        children,
    })
}

fn resolve_target<'a>(snap: &'a mut PageSnapshot, path: &NodePath) -> Option<ResolvedTarget<'a>> {
    let (mut current, steps) = match path {
        NodePath::Root(steps) => (snap.root.as_mut()?, steps.as_slice()),
        NodePath::Detached(idx, steps) => (snap.detached.get_mut(*idx)?, steps.as_slice()),
    };
    let Some((&slot, parent_steps)) = steps.split_last() else {
        return Some(ResolvedTarget::Top(current));
    };
    for &step in parent_steps {
        current = current.children.get_mut(step)?;
    }
    Some(ResolvedTarget::Child {
        parent: current,
        slot,
    })
}

pub(super) fn can_patch_node_from_leaf(node: &BlockNode, id: &str, leaf: &CachedLeafBlock) -> bool {
    let LeafPayload::Owned(owned) = &leaf.payload else {
        return false;
    };
    let new_content = &owned.content;
    if node.id != id
        || node.flavour != leaf.flavour
        || node.children.len() != leaf.children.len()
        || !node
            .children
            .iter()
            .zip(&leaf.children)
            .all(|(child, child_id)| child.id == *child_id)
    {
        return false;
    }
    match (&node.content, new_content) {
        (
            BlockContent::List {
                kind: old_kind,
                order: old_order,
                ..
            },
            BlockContent::List {
                kind: new_kind,
                order: new_order,
                ..
            },
        ) => {
            let old_numbered = *old_kind == ListType::Numbered;
            let new_numbered = *new_kind == ListType::Numbered;
            old_numbered == new_numbered && (!new_numbered || *old_order == *new_order)
        }
        (BlockContent::List { .. }, _) | (_, BlockContent::List { .. }) => false,
        (BlockContent::Database(old_db), BlockContent::Database(_)) => {
            old_db.rows.len() == node.children.len()
        }
        (BlockContent::Database(_), _) | (_, BlockContent::Database(_)) => false,
        _ => true,
    }
}

pub(super) fn apply_patch_node_from_leaf(node: &mut BlockNode, leaf: &mut CachedLeafBlock) {
    let (next_props, mut next_content) = match &mut leaf.payload {
        LeafPayload::Owned(owned) if surface_has_mindmap(&owned.content) => {
            let mut projected = owned.content.clone();
            super::mindmap_conflicts::project_mindmap_owners(&mut projected);
            (owned.props.clone(), projected)
        }
        payload => match std::mem::replace(payload, LeafPayload::InAssembled) {
            LeafPayload::Owned(owned) => (owned.props, owned.content),
            LeafPayload::InAssembled => return,
        },
    };
    match (&mut node.content, &mut next_content) {
        (
            BlockContent::List {
                numbered_index: old_index,
                ..
            },
            BlockContent::List {
                kind: ListType::Numbered,
                numbered_index: new_index,
                ..
            },
        ) => {
            *new_index = *old_index;
        }
        (BlockContent::Database(old_db), BlockContent::Database(new_db)) => {
            new_db.rows = std::mem::take(&mut old_db.rows);
        }
        _ => {}
    }
    node.version = leaf.version;
    node.content = next_content;
    node.props = next_props;
}

/// Patch `dirty_ids` in place inside an exclusively owned [`PageSnapshot`].
/// Returns `false` (fail-closed) whenever topology or cross-block invariants cannot be kept.
pub(super) fn try_patch_assembled(
    snap: &mut PageSnapshot,
    leaves: &mut BTreeMap<String, CachedLeafBlock>,
    paths: &HashMap<String, NodePath>,
    dirty_ids: &BTreeSet<String>,
) -> bool {
    for id in dirty_ids {
        let (Some(leaf), Some(path)) = (leaves.get_mut(id), paths.get(id)) else {
            return false;
        };
        let Some(target) = resolve_target(snap, path) else {
            return false;
        };
        let (flavour, flags) = match target {
            ResolvedTarget::Top(node) => {
                if !can_patch_node_from_leaf(node, id, leaf) {
                    return false;
                }
                let update = (leaf.flavour.clone(), leaf.trimmed_flags);
                apply_patch_node_from_leaf(node, leaf);
                update
            }
            ResolvedTarget::Child { parent, slot } => {
                let Some(node) = parent.children.get(slot) else {
                    return false;
                };
                if !can_patch_node_from_leaf(node, id, leaf) {
                    return false;
                }
                if let BlockContent::Database(db) = &parent.content
                    && !db.rows.get(slot).is_some_and(|row| row.row_id == *id)
                {
                    return false;
                }
                let sys_created_at = leaf.sys_created_at;
                let update = (leaf.flavour.clone(), leaf.trimmed_flags);
                if let Some(node) = parent.children.get_mut(slot) {
                    apply_patch_node_from_leaf(node, leaf);
                }
                if let BlockContent::Database(db) = &mut parent.content
                    && let Some(row) = db.rows.get_mut(slot)
                    && let Some(child) = parent.children.get(slot)
                {
                    row.title = row_title_from_content(&child.content);
                    row.created_at = row_created_at(child, sys_created_at);
                }
                update
            }
        };
        snap.lookup.update_trimmed_flag(id, &flavour, flags);
    }
    true
}

fn row_title_from_content(content: &BlockContent) -> RichText {
    match content {
        BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => text.clone(),
        _ => RichText::default(),
    }
}

fn row_created_at(child: &BlockNode, sys_created_at: Option<i64>) -> Option<i64> {
    child
        .props
        .get("prop:meta:createdAt")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_f64().filter(|n| n.is_finite()).map(|n| n as i64))
        })
        .or(sys_created_at)
}

fn build_database_rows(
    leaves: &BTreeMap<String, CachedLeafBlock>,
    children: &[BlockNode],
) -> Vec<DatabaseRow> {
    children
        .iter()
        .map(|child| {
            let sys_created_at = leaves.get(&child.id).and_then(|raw| raw.sys_created_at);
            DatabaseRow {
                row_id: child.id.clone(),
                title: row_title_from_content(&child.content),
                created_at: row_created_at(child, sys_created_at),
            }
        })
        .collect()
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
