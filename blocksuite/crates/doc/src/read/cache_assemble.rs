//! Tree assembly, in-place snapshot patching, surface leaf patching, and
//! searchable snapshot projection for [`super::cache::SnapshotReadCache`].

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use serde_json::Value as JsonValue;
use y_octo::{TypeIdentity, TypeTarget};

use crate::{
    DocResult,
    schema::{ListType, ParagraphType, UnknownBlock},
    session::PageDocSession,
};

use super::{
    BlockContent, BlockNode, DatabaseCellValue, DatabaseData, DatabaseRow, MAX_BLOCK_DEPTH,
    NoteDisplayMode, PageSnapshot, RichText, SurfaceRefRegistration, TableCell, TableData,
    cache::{decode_surface_element, snapshot_reader, try_patch_surface_node_elements},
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

pub(super) struct CachedLeafBlock {
    pub(super) flavour: String,
    pub(super) version: Option<i64>,
    pub(super) children: Vec<String>,
    pub(super) sys_created_at: Option<i64>,
    pub(super) props: BTreeMap<String, JsonValue>,
    pub(super) content: BlockContent,
    pub(super) surface: Option<CachedSurfaceElements>,
}

#[derive(Clone, Debug)]
pub(super) enum PathSteps {
    Inline([usize; 4], u8),
    Heap(Vec<usize>),
}

impl PathSteps {
    fn from_slice(steps: &[usize]) -> Self {
        if steps.len() <= 4 {
            let mut buf = [0usize; 4];
            buf[..steps.len()].copy_from_slice(steps);
            Self::Inline(buf, steps.len() as u8)
        } else {
            Self::Heap(steps.to_vec())
        }
    }

    fn as_slice(&self) -> &[usize] {
        match self {
            Self::Inline(buf, len) => &buf[..usize::from(*len)],
            Self::Heap(vec) => vec.as_slice(),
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

pub(super) fn patch_surface_leaf(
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

pub(super) fn assemble_snapshot(
    page: &PageDocSession,
    leaves: &BTreeMap<String, CachedLeafBlock>,
    surface_ref_registration: Arc<SurfaceRefRegistration>,
    mut paths: Option<&mut HashMap<String, NodePath>>,
) -> PageSnapshot {
    if let Some(map) = paths.as_deref_mut() {
        map.clear();
        map.reserve(leaves.len());
    }
    let mut visited: HashSet<&str> = HashSet::with_capacity(leaves.len());
    let mut cursor: Vec<usize> = Vec::new();
    let root = leaves
        .iter()
        .find(|(_, leaf)| leaf.flavour == "affine:page")
        .and_then(|(id, _)| {
            build_cached_node(
                leaves,
                id,
                0,
                &mut visited,
                None,
                &mut cursor,
                paths.as_deref_mut(),
            )
        });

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

    PageSnapshot {
        doc_id: page.guid().to_string(),
        root,
        detached,
        surface_ref_registration,
        lookup: Default::default(),
    }
}

fn build_cached_node<'a>(
    leaves: &'a BTreeMap<String, CachedLeafBlock>,
    id: &'a str,
    depth: usize,
    visited: &mut HashSet<&'a str>,
    detached_root: Option<usize>,
    cursor: &mut Vec<usize>,
    mut paths: Option<&mut HashMap<String, NodePath>>,
) -> Option<BlockNode> {
    if depth > MAX_BLOCK_DEPTH {
        return None;
    }
    let (stored_id, leaf) = leaves.get_key_value(id)?;
    if !visited.insert(stored_id.as_str()) {
        return None;
    }
    if let Some(map) = paths.as_deref_mut() {
        let steps = PathSteps::from_slice(cursor);
        let path = match detached_root {
            None => NodePath::Root(steps),
            Some(idx) => NodePath::Detached(idx, steps),
        };
        map.insert(stored_id.clone(), path);
    }
    let mut children = Vec::with_capacity(leaf.children.len());
    for child_id in &leaf.children {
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

    let mut content = leaf.content.clone();
    super::mindmap_conflicts::project_mindmap_owners(&mut content);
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

fn patch_node_from_leaf(node: &mut BlockNode, id: &str, leaf: &CachedLeafBlock) -> bool {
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

    let mut next_content = leaf.content.clone();
    super::mindmap_conflicts::project_mindmap_owners(&mut next_content);
    match (&mut node.content, &mut next_content) {
        (
            BlockContent::List {
                kind: old_kind,
                order: old_order,
                numbered_index: old_index,
                ..
            },
            BlockContent::List {
                kind: new_kind,
                order: new_order,
                numbered_index: new_index,
                ..
            },
        ) => {
            let old_numbered = *old_kind == ListType::Numbered;
            let new_numbered = *new_kind == ListType::Numbered;
            if old_numbered != new_numbered || (new_numbered && *old_order != *new_order) {
                return false;
            }
            if new_numbered {
                *new_index = *old_index;
            }
        }
        (BlockContent::List { .. }, _) | (_, BlockContent::List { .. }) => return false,
        (BlockContent::Database(old_db), BlockContent::Database(new_db)) => {
            if old_db.rows.len() != node.children.len() {
                return false;
            }
            new_db.rows = std::mem::take(&mut old_db.rows);
        }
        (BlockContent::Database(_), _) | (_, BlockContent::Database(_)) => return false,
        _ => {}
    }

    node.version = leaf.version;
    node.content = next_content;
    node.props = leaf.props.clone();
    true
}

/// Patch `dirty_ids` in place inside an exclusively owned [`PageSnapshot`].
/// Returns `false` (fail-closed) whenever topology or cross-block invariants cannot be kept.
pub(super) fn try_patch_assembled(
    snap: &mut PageSnapshot,
    leaves: &BTreeMap<String, CachedLeafBlock>,
    paths: &HashMap<String, NodePath>,
    dirty_ids: &BTreeSet<String>,
    dirty_surface_elements: &BTreeMap<String, SurfaceElementDirtyPatch>,
) -> bool {
    let patch_node = |node: &mut BlockNode, id: &str, leaf: &CachedLeafBlock| {
        dirty_surface_elements
            .get(id)
            .is_some_and(|patch| try_patch_surface_node_elements(node, id, leaf, patch))
            || patch_node_from_leaf(node, id, leaf)
    };
    for id in dirty_ids {
        let (Some(leaf), Some(path)) = (leaves.get(id), paths.get(id)) else {
            return false;
        };
        let Some(target) = resolve_target(snap, path) else {
            return false;
        };
        match target {
            ResolvedTarget::Top(node) => {
                if !patch_node(node, id, leaf) {
                    return false;
                }
            }
            ResolvedTarget::Child { parent, slot } => {
                let Some(node) = parent.children.get_mut(slot) else {
                    return false;
                };
                if !patch_node(node, id, leaf) {
                    return false;
                }
                if let BlockContent::Database(db) = &mut parent.content {
                    let Some(row) = db.rows.get_mut(slot) else {
                        return false;
                    };
                    if row.row_id != *id {
                        return false;
                    }
                    let Some(child) = parent.children.get(slot) else {
                        return false;
                    };
                    row.title = row_title_from_content(&child.content);
                    row.created_at = row_created_at(child, leaf.sys_created_at);
                }
            }
        }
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

fn plain_rich_text(rich: &RichText) -> RichText {
    RichText {
        plain: rich.plain.clone(),
        delta: Vec::new(),
    }
}

fn project_database_searchable<'a>(
    leaves: &'a BTreeMap<String, CachedLeafBlock>,
    leaf: &'a CachedLeafBlock,
    depth: usize,
    visited: &mut HashSet<&'a str>,
) -> DatabaseData {
    let mut rows = Vec::new();
    if depth < MAX_BLOCK_DEPTH {
        for cid in &leaf.children {
            let Some((child_id, child_leaf)) = leaves.get_key_value(cid.as_str()) else {
                continue;
            };
            if !visited.insert(child_id.as_str()) {
                continue;
            }
            if depth + 1 < MAX_BLOCK_DEPTH {
                for gid in &child_leaf.children {
                    visit_searchable_cached(leaves, gid, depth + 2, false, visited);
                }
            }
            let title = match &child_leaf.content {
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                    plain_rich_text(text)
                }
                _ => RichText::default(),
            };
            rows.push(DatabaseRow {
                row_id: child_id.clone(),
                title,
                created_at: None,
            });
        }
    }
    let BlockContent::Database(db) = &leaf.content else {
        return DatabaseData {
            rows,
            ..DatabaseData::default()
        };
    };
    let cells = db
        .cells
        .iter()
        .map(|(key, value)| {
            let projected = match value {
                DatabaseCellValue::RichText(rt) => DatabaseCellValue::RichText(plain_rich_text(rt)),
                other => other.clone(),
            };
            (key.clone(), projected)
        })
        .collect();
    DatabaseData {
        title: plain_rich_text(&db.title),
        columns: db.columns.clone(),
        rows,
        cells,
        views: Vec::new(),
    }
}

fn project_content_searchable(content: &BlockContent) -> BlockContent {
    match content {
        BlockContent::Divider | BlockContent::Bookmark { .. } | BlockContent::Latex { .. } => {
            content.clone()
        }
        BlockContent::Table(table) => BlockContent::Table(TableData {
            rows: table.rows.clone(),
            columns: table.columns.clone(),
            cells: table
                .cells
                .iter()
                .map(|(key, cell)| {
                    (
                        key.clone(),
                        TableCell {
                            text: plain_rich_text(&cell.text),
                        },
                    )
                })
                .collect(),
        }),
        BlockContent::Page { title } => BlockContent::Page {
            title: plain_rich_text(title),
        },
        BlockContent::Note {
            display_mode,
            hidden,
            ..
        } => BlockContent::Note {
            display_mode: *display_mode,
            xywh: String::new(),
            background: JsonValue::Null,
            hidden: *hidden,
        },
        BlockContent::Paragraph { text, .. } => BlockContent::Paragraph {
            kind: ParagraphType::Text,
            text: plain_rich_text(text),
            collapsed: false,
            text_align: None,
        },
        BlockContent::List { text, .. } => BlockContent::List {
            kind: ListType::Bulleted,
            checked: false,
            collapsed: false,
            text: plain_rich_text(text),
            order: None,
            numbered_index: None,
            text_align: None,
        },
        BlockContent::Code { text, caption, .. } => BlockContent::Code {
            language: String::new(),
            wrap: false,
            text: text.clone(),
            caption: caption.clone(),
        },
        BlockContent::Image { caption, .. } => BlockContent::Image {
            source_id: String::new(),
            width: None,
            height: None,
            caption: caption.clone(),
            text_align: None,
        },
        BlockContent::Callout { text, .. } => BlockContent::Callout {
            icon: String::new(),
            text: plain_rich_text(text),
            background_color: None,
        },
        BlockContent::Attachment {
            name,
            mime_type,
            caption,
            embed,
            ..
        } => BlockContent::Attachment {
            name: name.clone(),
            size: 0,
            mime_type: mime_type.clone(),
            source_id: String::new(),
            caption: caption.clone(),
            embed: *embed,
        },
        BlockContent::EmbedLinkedDoc { caption, .. } => BlockContent::EmbedLinkedDoc {
            page_id: String::new(),
            style: "horizontal".into(),
            caption: caption.clone(),
        },
        BlockContent::EmbedSyncedDoc { caption, .. } => BlockContent::EmbedSyncedDoc {
            page_id: String::new(),
            caption: caption.clone(),
        },
        BlockContent::SurfaceRef { caption, .. } => BlockContent::SurfaceRef {
            reference: String::new(),
            ref_flavour: "affine:frame".into(),
            caption: caption.clone(),
        },
        BlockContent::ExternalEmbed {
            kind,
            url,
            title,
            description,
            caption,
            ..
        } => BlockContent::ExternalEmbed {
            kind: *kind,
            url: url.clone(),
            title: title.clone(),
            description: description.clone(),
            html: None,
            caption: caption.clone(),
        },
        BlockContent::Surface { .. }
        | BlockContent::Frame { .. }
        | BlockContent::EdgelessText { .. }
        | BlockContent::Database(_) => BlockContent::Divider,
        BlockContent::Transcription(_) => BlockContent::Transcription(Default::default()),
        BlockContent::Unknown(unknown) => BlockContent::Unknown(UnknownBlock {
            id: unknown.id.clone(),
            flavour: unknown.flavour.clone(),
            version: None,
            children: Vec::new(),
            prop_keys: Vec::new(),
        }),
    }
}

fn visit_searchable_cached<'a>(
    leaves: &'a BTreeMap<String, CachedLeafBlock>,
    id: &'a str,
    depth: usize,
    mut keep: bool,
    visited: &mut HashSet<&'a str>,
) -> Option<BlockNode> {
    let (stored_id, leaf) = leaves.get_key_value(id)?;
    if depth > MAX_BLOCK_DEPTH || !visited.insert(stored_id.as_str()) {
        return None;
    }
    let mut content = BlockContent::Divider;
    let mut walk = true;
    if keep {
        match leaf.flavour.as_str() {
            "affine:surface" | "affine:frame" | "affine:edgeless-text" => keep = false,
            "affine:database" => {
                content = BlockContent::Database(project_database_searchable(
                    leaves, leaf, depth, visited,
                ));
                walk = false;
            }
            _ => {
                content = project_content_searchable(&leaf.content);
                keep = !matches!(
                    content,
                    BlockContent::Unknown(_)
                        | BlockContent::Note { hidden: true, .. }
                        | BlockContent::Note {
                            display_mode: NoteDisplayMode::EdgelessOnly,
                            ..
                        }
                );
            }
        }
    }
    let keep_children = keep && !content.attachment_hides_children();
    let mut children = Vec::new();
    if walk && depth < MAX_BLOCK_DEPTH {
        for cid in &leaf.children {
            if let Some(child) =
                visit_searchable_cached(leaves, cid, depth + 1, keep_children, visited)
            {
                children.push(child);
            }
        }
    }
    if matches!(content, BlockContent::Attachment { .. }) {
        super::transcription::retain_active_transcription(&content, &mut children);
    }
    keep.then(|| BlockNode {
        id: stored_id.clone(),
        flavour: leaf.flavour.clone(),
        version: None,
        content,
        props: BTreeMap::new(),
        children,
    })
}

pub(super) fn assemble_searchable_snapshot(
    page: &PageDocSession,
    leaves: &BTreeMap<String, CachedLeafBlock>,
) -> PageSnapshot {
    let mut visited: HashSet<&str> = HashSet::with_capacity(leaves.len());
    let root = leaves
        .iter()
        .find(|(_, leaf)| leaf.flavour == "affine:page")
        .and_then(|(id, _)| visit_searchable_cached(leaves, id, 0, true, &mut visited));
    PageSnapshot {
        doc_id: page.guid().to_string(),
        root,
        detached: Vec::new(),
        surface_ref_registration: Arc::default(),
        lookup: Default::default(),
    }
}
