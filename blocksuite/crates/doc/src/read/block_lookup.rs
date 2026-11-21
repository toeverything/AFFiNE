//! An index from block ID to tree position over one [`PageSnapshot`].

use std::{
    collections::BTreeMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use serde_json::Value as JsonValue;
use y_octo::{Any, SessionReadValue};

use super::{BlockContent, BlockNode, MAX_BLOCK_DEPTH, PageSnapshot};

pub(super) const TRIM_TEXT_OR_TITLE: u8 = 1 << 0;
pub(super) const TRIM_TYPE: u8 = 1 << 1;
pub(super) const TRIM_COLLAPSED: u8 = 1 << 2;
pub(super) const TRIM_CHECKED: u8 = 1 << 3;
pub(super) const TRIM_ORDER: u8 = 1 << 4;
pub(super) const TRIM_LATEX: u8 = 1 << 5;
pub(super) const TRIM_SURFACE_ELEMENTS: u8 = 1 << 6;

pub(super) fn standard_trimmed_mask(flavour: &str) -> u8 {
    match flavour {
        "affine:page" | "affine:frame" | "affine:callout" => TRIM_TEXT_OR_TITLE,
        "affine:paragraph" => TRIM_TEXT_OR_TITLE | TRIM_TYPE | TRIM_COLLAPSED,
        "affine:list" => {
            TRIM_TEXT_OR_TITLE | TRIM_TYPE | TRIM_CHECKED | TRIM_COLLAPSED | TRIM_ORDER
        }
        "affine:latex" => TRIM_LATEX,
        "affine:surface" => TRIM_SURFACE_ELEMENTS,
        _ => 0,
    }
}

/// Returns `Some(bit)` when `(flavour, key, value)` is trimmed from `BlockNode::props`
/// (`Some(0)` when `BlockContent` already encodes presence via `Option`, e.g. `prop:textAlign`).
pub(super) fn trimmed_prop_bit(flavour: &str, key: &str, value: &SessionReadValue) -> Option<u8> {
    match (flavour, key) {
        ("affine:page" | "affine:frame", "prop:title")
        | ("affine:paragraph" | "affine:list" | "affine:callout", "prop:text")
            if matches!(value, SessionReadValue::Text(_)) =>
        {
            Some(TRIM_TEXT_OR_TITLE)
        }
        ("affine:paragraph", "prop:type")
            if matches!(
                value,
                SessionReadValue::Any(Any::String(s))
                    if matches!(
                        s.as_str(),
                        "text" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "quote"
                    )
            ) =>
        {
            Some(TRIM_TYPE)
        }
        ("affine:paragraph", "prop:collapsed")
            if matches!(value, SessionReadValue::Any(Any::True | Any::False)) =>
        {
            Some(TRIM_COLLAPSED)
        }
        ("affine:paragraph" | "affine:list", "prop:textAlign")
            if matches!(
                value,
                SessionReadValue::Any(Any::String(s)) if super::TextAlign::parse(s).is_some()
            ) =>
        {
            Some(0)
        }
        ("affine:list", "prop:type")
            if matches!(
                value,
                SessionReadValue::Any(Any::String(s))
                    if matches!(s.as_str(), "bulleted" | "numbered" | "todo" | "toggle")
            ) =>
        {
            Some(TRIM_TYPE)
        }
        ("affine:list", "prop:checked")
            if matches!(value, SessionReadValue::Any(Any::True | Any::False)) =>
        {
            Some(TRIM_CHECKED)
        }
        ("affine:list", "prop:collapsed")
            if matches!(value, SessionReadValue::Any(Any::True | Any::False)) =>
        {
            Some(TRIM_COLLAPSED)
        }
        ("affine:list", "prop:order")
            if matches!(
                value,
                SessionReadValue::Any(Any::Null | Any::Undefined | Any::Integer(_))
            ) || matches!(
                value,
                SessionReadValue::Any(Any::Float32(v))
                    if v.0.is_finite() && v.0.fract() == 0.0 && (v.0 as i64 as f32) == v.0
            ) || matches!(
                value,
                SessionReadValue::Any(Any::Float64(v))
                    if v.0.is_finite() && v.0.fract() == 0.0 && (v.0 as i64 as f64) == v.0
            ) =>
        {
            Some(TRIM_ORDER)
        }
        ("affine:latex", "prop:latex")
            if matches!(value, SessionReadValue::Any(Any::String(_))) =>
        {
            Some(TRIM_LATEX)
        }
        _ => None,
    }
}

/// Snapshots with fewer blocks walk the tree: an index costs more than it saves.
const LOOKUP_MIN_BLOCKS: usize = 64;
/// Snapshots with more IDs of one hash than this get no index.
const MAX_SAME_HASH: usize = 8;
/// The parent of a node in `root` or `detached`.
const TOP: u32 = u32::MAX;

/// The ID index of one snapshot. The first lookup walks the tree, and the second builds the
/// index, so a snapshot that is read once costs no index. A tree with a repeated ID gets no
/// index. Each hit is checked against the ID of the node that it reaches, and a lookup without
/// a checked hit walks the tree, so a lookup never gives a block of another ID.
///
/// A change of the tree shape after the second lookup costs walks. A change that repeats an
/// ID must reset this value to its default, or a lookup can give a later block of that ID.
/// A clone starts without an index, as private copies are the snapshots that edits reshape.
/// Equality and debug output ignore the index.
/// Sparse per-block bitmask of trimmed properties whose presence differs from the flavour's
/// standard schema defaults. Empty for standard documents (zero heap allocation).
#[derive(Clone, Debug, Default)]
pub(super) struct TrimmedPropsMeta {
    pub(super) non_standard_flags: BTreeMap<String, u8>,
}

#[derive(Default)]
pub struct BlockLookup {
    looked_up: AtomicBool,
    index: OnceLock<Index>,
    last_len: usize,
    pub(super) trimmed: Option<Arc<TrimmedPropsMeta>>,
}

static EMPTY_TRIMMED: OnceLock<Arc<TrimmedPropsMeta>> = OnceLock::new();

impl BlockLookup {
    pub(super) fn with_trimmed(trimmed: TrimmedPropsMeta) -> Self {
        let arc = if trimmed.non_standard_flags.is_empty() {
            Arc::clone(EMPTY_TRIMMED.get_or_init(|| Arc::new(TrimmedPropsMeta::default())))
        } else {
            Arc::new(trimmed)
        };
        Self {
            looked_up: AtomicBool::new(false),
            index: OnceLock::new(),
            last_len: 0,
            trimmed: Some(arc),
        }
    }

    pub(super) fn reset_index(&mut self) {
        *self.looked_up.get_mut() = false;
        if let Some(index) = self.index.take() {
            self.last_len = index.nodes.len();
        }
    }

    pub(super) fn remove_trimmed_flag(&mut self, id: &str) {
        let Some(arc) = self.trimmed.as_mut() else {
            return;
        };
        if arc.non_standard_flags.contains_key(id) {
            Arc::make_mut(arc).non_standard_flags.remove(id);
        }
    }

    pub(super) fn update_trimmed_flag(&mut self, id: &str, flavour: &str, flags: u8) {
        let Some(arc) = self.trimmed.as_mut() else {
            return;
        };
        let std_mask = standard_trimmed_mask(flavour);
        let current = arc.non_standard_flags.get(id).copied();
        if flags == std_mask {
            if current.is_some() {
                Arc::make_mut(arc).non_standard_flags.remove(id);
            }
        } else if current != Some(flags) {
            Arc::make_mut(arc)
                .non_standard_flags
                .insert(id.to_owned(), flags);
        }
    }
}

impl Clone for BlockLookup {
    fn clone(&self) -> Self {
        Self {
            looked_up: AtomicBool::new(false),
            index: OnceLock::new(),
            last_len: 0,
            trimmed: self.trimmed.clone(),
        }
    }
}

struct Index {
    /// `(parent position, child slot)` of each node in walk order. A node in `root` or
    /// `detached` has the parent `TOP` and its slot in `root` followed by `detached`.
    nodes: Vec<(u32, u32)>,
    /// `(id_hash(id), position)` of each node, sorted. Empty for a short snapshot and for a
    /// snapshot with a repeated ID.
    ids: Vec<(u64, u32)>,
}

impl PartialEq for BlockLookup {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for BlockLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BlockLookup")
    }
}

/// FNV-1a: a short ID hashes in a few instructions, and equal hashes are compared by ID.
fn id_hash(id: &str) -> u64 {
    id.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl Index {
    fn build(snapshot: &PageSnapshot, last_len: usize) -> Self {
        let tops = snapshot.root.as_slice().iter().chain(&snapshot.detached);
        let lower_bound = snapshot.root.as_slice().len()
            + snapshot.detached.len()
            + tops
                .map(|top| {
                    top.children.len()
                        + top
                            .children
                            .iter()
                            .map(|child| child.children.len())
                            .sum::<usize>()
                })
                .sum::<usize>();
        let capacity = lower_bound.max(last_len.saturating_add(8));
        let mut index = Self::empty();
        if capacity >= LOOKUP_MIN_BLOCKS {
            if u32::try_from(capacity).is_err() {
                return index;
            }
            index.nodes = Vec::with_capacity(capacity);
            index.ids = Vec::with_capacity(capacity);
        }

        let mut stack = Vec::with_capacity(16);
        for (first_slot, tops) in [
            (0, snapshot.root.as_slice()),
            (snapshot.root.as_slice().len(), snapshot.detached.as_slice()),
        ] {
            stack.push((TOP, first_slot, tops.iter()));
            // Visit each node before its children, in the order of BlockNode::walk.
            while let Some((parent, next_slot, siblings)) = stack.last_mut() {
                let Some(node) = siblings.next() else {
                    stack.pop();
                    continue;
                };
                let (Ok(position), Ok(slot)) =
                    (u32::try_from(index.nodes.len()), u32::try_from(*next_slot))
                else {
                    return Self::empty();
                };
                index.nodes.push((*parent, slot));
                index.ids.push((id_hash(&node.id), position));
                *next_slot += 1;
                if !node.children.is_empty() {
                    if stack.len() > MAX_BLOCK_DEPTH || position == TOP {
                        return Self::empty();
                    }
                    stack.push((position, 0, node.children.iter()));
                }
            }
        }
        if index.nodes.len() < LOOKUP_MIN_BLOCKS {
            return Self::empty();
        }

        index.ids.sort_unstable();
        for group in index
            .ids
            .chunk_by(|a, b| a.0 == b.0)
            .filter(|group| group.len() > 1)
        {
            // The check below is quadratic, and only crafted IDs share a hash this often.
            if group.len() > MAX_SAME_HASH {
                return Self::empty();
            }
            for (i, &(_, position)) in group.iter().enumerate() {
                let Some(node) = snapshot.node_at(&index, position) else {
                    return Self::empty();
                };
                if group[..i].iter().any(|&(_, previous)| {
                    snapshot
                        .node_at(&index, previous)
                        .is_some_and(|other| other.id == node.id)
                }) {
                    return Self::empty();
                }
            }
        }
        index
    }

    fn empty() -> Self {
        Self {
            nodes: Vec::new(),
            ids: Vec::new(),
        }
    }

    /// The positions whose ID hash equals that of `id`, in walk order.
    fn candidates(&self, id: &str) -> impl Iterator<Item = u32> + '_ {
        let hash = id_hash(id);
        let start = self.ids.partition_point(|&(h, _)| h < hash);
        self.ids[start..]
            .iter()
            .take_while(move |&&(h, _)| h == hash)
            .map(|&(_, position)| position)
    }
}

impl PageSnapshot {
    fn top(&self, slot: usize) -> Option<&BlockNode> {
        match (&self.root, slot) {
            (Some(root), 0) => Some(root),
            (Some(_), slot) => self.detached.get(slot - 1),
            (None, slot) => self.detached.get(slot),
        }
    }

    /// The index, or `None` on the first lookup and for a short snapshot.
    fn index(&self) -> Option<&Index> {
        if !self.lookup.looked_up.load(Ordering::Relaxed) {
            self.lookup.looked_up.store(true, Ordering::Relaxed);
            return None;
        }
        let index = self
            .lookup
            .index
            .get_or_init(|| Index::build(self, self.lookup.last_len));
        (!index.ids.is_empty()).then_some(index)
    }

    /// Build the index now if there is none, and tell whether lookups use it. A `true` result
    /// also means that no ID repeats. A short snapshot, for example, gives `false`.
    pub fn ensure_indexed(&self) -> bool {
        self.lookup.looked_up.store(true, Ordering::Relaxed);
        self.index().is_some()
    }

    /// The node at `position` of `index`. A parent precedes its children in walk order, so a
    /// stale index ends too.
    fn node_at(&self, index: &Index, position: u32) -> Option<&BlockNode> {
        let &(parent, slot) = index.nodes.get(position as usize)?;
        if parent == TOP {
            return self.top(slot as usize);
        }
        (parent < position)
            .then(|| self.node_at(index, parent))??
            .children
            .get(slot as usize)
    }

    /// The position of the first block with `id` that the index finds.
    fn indexed_position(&self, id: &str) -> Option<(&Index, u32)> {
        let index = self.index()?;
        let position = index.candidates(id).find(|&position| {
            self.node_at(index, position)
                .is_some_and(|node| node.id == id)
        })?;
        Some((index, position))
    }

    /// Find a block by id anywhere in the snapshot.
    pub fn block(&self, id: &str) -> Option<&BlockNode> {
        if let Some((index, position)) = self.indexed_position(id) {
            return self.node_at(index, position);
        }
        self.root
            .iter()
            .chain(self.detached.iter())
            .flat_map(BlockNode::walk)
            .find(|node| node.id == id)
    }

    /// The parent of the block with `id` in the tree under `root`, and the child slot of the
    /// block. The root and the blocks in `detached` have no parent here. With a repeated ID,
    /// this is the first parent in walk order that lists the ID.
    pub fn parent_of(&self, id: &str) -> Option<(&BlockNode, usize)> {
        if let Some((index, position)) = self.indexed_position(id) {
            let &(parent, slot) = index.nodes.get(position as usize)?;
            let (mut above, mut top_slot) = (parent, slot);
            // `TOP` is past the last position, so the loop ends at a node without a parent.
            while let Some(&(next, slot)) = index.nodes.get(above as usize) {
                (above, top_slot) = (next, slot);
            }
            return ((top_slot as usize) < self.root.as_slice().len())
                .then(|| self.node_at(index, parent))?
                .map(|parent| (parent, slot as usize));
        }
        self.root.as_ref()?.walk().find_map(|node| {
            let slot = node.children.iter().position(|child| child.id == id)?;
            Some((node, slot))
        })
    }

    /// Find a block by id in the tree under `root`, for a change that keeps the tree shape.
    pub fn root_block_mut(&mut self, id: &str) -> Option<&mut BlockNode> {
        let position = self.indexed_position(id).map(|(_, position)| position);
        let Self { root, lookup, .. } = self;
        let root = root.as_mut()?;
        match (position, lookup.index.get()) {
            (Some(position), Some(index)) => root_node_at_mut(root, index, position),
            _ => first_mut(root, id),
        }
    }

    fn trimmed_flags_for(&self, id: &str, flavour: &str) -> Option<u8> {
        let meta = self.lookup.trimmed.as_deref()?;
        Some(
            meta.non_standard_flags
                .get(id)
                .copied()
                .unwrap_or_else(|| standard_trimmed_mask(flavour)),
        )
    }

    /// Whether `block_id` had a valid `Y.Text` `prop:text`/`prop:title` trimmed from `BlockNode::props`.
    pub fn has_trimmed_text(&self, block_id: &str) -> bool {
        let Some(meta) = self.lookup.trimmed.as_deref() else {
            return false;
        };
        if let Some(&flags) = meta.non_standard_flags.get(block_id) {
            return flags & TRIM_TEXT_OR_TITLE != 0;
        }
        self.block(block_id)
            .is_some_and(|node| standard_trimmed_mask(&node.flavour) & TRIM_TEXT_OR_TITLE != 0)
    }

    /// Whether `node` has identical trimmed-key presence in `self` and `other`.
    pub fn has_same_trimmed_keys(&self, other: &Self, node: &BlockNode) -> bool {
        self.trimmed_flags_for(&node.id, &node.flavour)
            == other.trimmed_flags_for(&node.id, &node.flavour)
    }

    /// Materialize the full `prop:*` JSON map for `node`, restoring only keys that were actually
    /// present in the source document and trimmed from `node.props`.
    pub fn materialized_props(&self, node: &BlockNode) -> BTreeMap<String, JsonValue> {
        let Some(flags) = self.trimmed_flags_for(&node.id, &node.flavour) else {
            return node.props.clone();
        };
        let mut props = node.props.clone();
        match &node.content {
            BlockContent::Page { title } | BlockContent::Frame { title, .. } => {
                if flags & TRIM_TEXT_OR_TITLE != 0 {
                    props
                        .entry("prop:title".into())
                        .or_insert_with(|| title.to_delta_json());
                }
            }
            BlockContent::Paragraph {
                kind,
                text,
                collapsed,
                text_align,
            } => {
                if flags & TRIM_TYPE != 0 {
                    props
                        .entry("prop:type".into())
                        .or_insert_with(|| JsonValue::String(kind.as_str().to_owned()));
                }
                if flags & TRIM_TEXT_OR_TITLE != 0 {
                    props
                        .entry("prop:text".into())
                        .or_insert_with(|| text.to_delta_json());
                }
                if flags & TRIM_COLLAPSED != 0 {
                    props
                        .entry("prop:collapsed".into())
                        .or_insert(JsonValue::Bool(*collapsed));
                }
                if let Some(align) = text_align {
                    props
                        .entry("prop:textAlign".into())
                        .or_insert_with(|| JsonValue::String(align.as_str().to_owned()));
                }
            }
            BlockContent::List {
                kind,
                checked,
                collapsed,
                text,
                order,
                text_align,
                ..
            } => {
                if flags & TRIM_TYPE != 0 {
                    props
                        .entry("prop:type".into())
                        .or_insert_with(|| JsonValue::String(kind.as_str().to_owned()));
                }
                if flags & TRIM_TEXT_OR_TITLE != 0 {
                    props
                        .entry("prop:text".into())
                        .or_insert_with(|| text.to_delta_json());
                }
                if flags & TRIM_CHECKED != 0 {
                    props
                        .entry("prop:checked".into())
                        .or_insert(JsonValue::Bool(*checked));
                }
                if flags & TRIM_COLLAPSED != 0 {
                    props
                        .entry("prop:collapsed".into())
                        .or_insert(JsonValue::Bool(*collapsed));
                }
                if flags & TRIM_ORDER != 0 {
                    props
                        .entry("prop:order".into())
                        .or_insert_with(|| order.map_or(JsonValue::Null, JsonValue::from));
                }
                if let Some(align) = text_align {
                    props
                        .entry("prop:textAlign".into())
                        .or_insert_with(|| JsonValue::String(align.as_str().to_owned()));
                }
            }
            BlockContent::Latex { latex } => {
                if flags & TRIM_LATEX != 0 {
                    props
                        .entry("prop:latex".into())
                        .or_insert_with(|| JsonValue::String(latex.clone()));
                }
            }
            BlockContent::Callout { text, .. } => {
                if flags & TRIM_TEXT_OR_TITLE != 0 {
                    props
                        .entry("prop:text".into())
                        .or_insert_with(|| text.to_delta_json());
                }
            }
            BlockContent::Surface { elements, .. } => {
                if flags & TRIM_SURFACE_ELEMENTS != 0 {
                    let outer = match props
                        .entry("prop:elements".into())
                        .or_insert_with(|| JsonValue::Object(serde_json::Map::new()))
                    {
                        JsonValue::Object(map) => Some(map),
                        _ => None,
                    };
                    if let Some(outer) = outer {
                        let val_entry = outer
                            .entry("value")
                            .or_insert_with(|| JsonValue::Object(serde_json::Map::new()));
                        if let JsonValue::Object(val_map) = val_entry {
                            for el in elements {
                                val_map.entry(el.id.clone()).or_insert_with(|| {
                                    JsonValue::Object(
                                        el.props
                                            .iter()
                                            .map(|(k, v)| (k.clone(), v.clone()))
                                            .collect(),
                                    )
                                });
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        props
    }
}

/// The node at `position` of `index` in the tree under `root`.
fn root_node_at_mut<'a>(
    root: &'a mut BlockNode,
    index: &Index,
    position: u32,
) -> Option<&'a mut BlockNode> {
    let &(parent, slot) = index.nodes.get(position as usize)?;
    if parent == TOP {
        return (slot == 0).then_some(root);
    }
    (parent < position)
        .then(|| root_node_at_mut(root, index, parent))??
        .children
        .get_mut(slot as usize)
}

/// The first node with `id` in walk order.
fn first_mut<'a>(node: &'a mut BlockNode, id: &str) -> Option<&'a mut BlockNode> {
    if node.id == id {
        return Some(node);
    }
    node.children
        .iter_mut()
        .find_map(|child| first_mut(child, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::BlockContent;

    fn node(id: &str, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: id.into(),
            flavour: "affine:divider".into(),
            version: None,
            content: BlockContent::Divider,
            props: Default::default(),
            children,
        }
    }

    /// A root with `notes` notes of 30 blocks each, the last of each with two children, and
    /// a detached block with a child. With `repeat`, the second child of each last block and
    /// the detached child have the ID `dup`.
    fn snapshot(notes: usize, repeat: bool) -> PageSnapshot {
        let note = |n: usize| {
            let mut blocks: Vec<_> = (0..30)
                .map(|i| node(&format!("b{n}-{i}"), vec![]))
                .collect();
            let second = if repeat {
                "dup".into()
            } else {
                format!("d{n}")
            };
            blocks[29].children = vec![node(&format!("c{n}-0"), vec![]), node(&second, vec![])];
            node(&format!("note{n}"), blocks)
        };
        let lost_child = if repeat { "dup" } else { "lost-0" };
        PageSnapshot {
            doc_id: "page".into(),
            root: Some(node("page", (0..notes).map(note).collect())),
            detached: vec![node("lost", vec![node(lost_child, vec![])])],
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        }
    }

    fn walk_first<'a>(snapshot: &'a PageSnapshot, id: &str) -> Option<&'a BlockNode> {
        snapshot
            .root
            .iter()
            .chain(snapshot.detached.iter())
            .flat_map(BlockNode::walk)
            .find(|node| node.id == id)
    }

    fn walk_parent<'a>(snapshot: &'a PageSnapshot, id: &str) -> Option<(&'a BlockNode, usize)> {
        for node in snapshot.root.iter().flat_map(BlockNode::walk) {
            for (slot, child) in node.children.iter().enumerate() {
                if child.id == id {
                    return Some((node, slot));
                }
            }
        }
        None
    }

    fn assert_same_parent(name: &str, snapshot: &PageSnapshot, id: &str) {
        let key = |found: Option<(&BlockNode, usize)>| {
            found.map(|(node, slot)| (std::ptr::from_ref(node), slot))
        };
        assert_eq!(
            key(snapshot.parent_of(id)),
            key(walk_parent(snapshot, id)),
            "{name} parent of {id}"
        );
    }

    fn assert_matches_walk(name: &str, snapshot: &PageSnapshot) {
        // The first two rounds cover the first lookup and the built index.
        for round in 0..2 {
            for id in [
                "page", "note0", "b0-0", "b0-29", "b1-3", "b1-29", "c1-0", "d2", "dup", "lost",
                "lost-0", "new", "",
            ] {
                assert_eq!(
                    snapshot.block(id).map(std::ptr::from_ref),
                    walk_first(snapshot, id).map(std::ptr::from_ref),
                    "{name} round {round} {id}"
                );
                assert_same_parent(&format!("{name} round {round}"), snapshot, id);
            }
        }
    }

    #[test]
    fn block_and_parent_lookups_match_a_walk_before_and_after_tree_changes() {
        type Change = fn(&mut PageSnapshot);
        let changes: [(&str, usize, bool, Change); 7] = [
            ("short", 1, false, |_| {}),
            ("long", 3, false, |_| {}),
            ("repeated id", 3, true, |s| {
                let notes = &mut s.root.as_mut().unwrap().children;
                let moved = notes[1].children.remove(3);
                notes[0].children.insert(0, moved);
            }),
            ("moved block", 3, false, |s| {
                let notes = &mut s.root.as_mut().unwrap().children;
                let moved = notes[1].children.remove(3);
                notes[0].children.insert(0, moved);
            }),
            ("removed note", 3, false, |s| {
                s.root.as_mut().unwrap().children.remove(0);
            }),
            ("added block", 3, false, |s| {
                s.root.as_mut().unwrap().children[2].children[5]
                    .children
                    .push(node("new", vec![]));
            }),
            ("dropped root", 3, false, |s| s.root = None),
        ];
        for (name, notes, repeat, change) in changes {
            let mut snapshot = snapshot(notes, repeat);
            assert_matches_walk(name, &snapshot);
            let indexed = snapshot
                .lookup
                .index
                .get()
                .is_some_and(|index| !index.ids.is_empty());
            assert_eq!(indexed, notes > 1 && !repeat, "{name}");
            change(&mut snapshot);
            assert_matches_walk(&format!("{name} changed"), &snapshot);
            let copy = snapshot.clone();
            assert!(copy.lookup.index.get().is_none(), "{name}");
            assert_matches_walk(&format!("{name} cloned"), &copy);
        }
    }

    #[test]
    fn block_lookup_checks_all_ids_with_the_same_hash() {
        // FNV-1a-64 hashes this string to zero. A trailing NUL keeps it at zero.
        let a = "_\"kWk=-v$c";
        let b = "_\"kWk=-v$c\0";
        assert_eq!(id_hash(a), id_hash(b));
        assert_ne!(a, b);

        for repeated in [false, true] {
            let mut page = snapshot(3, false);
            let top = page.root.as_mut().unwrap();
            top.children.extend([node(a, vec![]), node(b, vec![])]);
            if repeated {
                page.detached.push(node(a, vec![]));
            }
            for _ in 0..2 {
                for id in [a, b] {
                    assert_eq!(
                        page.block(id).map(std::ptr::from_ref),
                        walk_first(&page, id).map(std::ptr::from_ref),
                    );
                }
            }
            assert_eq!(page.lookup.index.get().unwrap().ids.is_empty(), repeated);
        }

        for (count, indexed) in [(MAX_SAME_HASH, true), (MAX_SAME_HASH + 1, false)] {
            let mut page = snapshot(3, false);
            let ids: Vec<_> = (0..count).map(|n| a.to_owned() + &"\0".repeat(n)).collect();
            let top = page.root.as_mut().unwrap();
            top.children.extend(ids.iter().map(|id| node(id, vec![])));
            assert_eq!(page.ensure_indexed(), indexed, "{count}");
            for id in &ids {
                assert_eq!(page.block(id).map(|node| &node.id), Some(id));
            }
        }
    }

    #[test]
    fn index_covers_the_same_depth_as_the_snapshot_reader() {
        for (depth, indexed) in [(MAX_BLOCK_DEPTH, true), (MAX_BLOCK_DEPTH + 1, false)] {
            let leaf = node(&format!("n{depth}"), vec![]);
            let root = (0..depth)
                .rev()
                .fold(leaf, |child, n| node(&format!("n{n}"), vec![child]));
            let mut page = snapshot(0, false);
            page.root = Some(root);
            assert_eq!(page.ensure_indexed(), indexed, "{depth}");
            assert_same_parent("deep", &page, &format!("n{depth}"));
        }
    }

    #[test]
    fn block_lookup_sizes_large_indexes_and_keeps_the_size_hint_on_reset() {
        let mut small = snapshot(1, false);
        for _ in 0..2 {
            assert!(small.block("lost-0").is_some());
        }
        let index = small.lookup.index.get().unwrap();
        assert_eq!((index.nodes.capacity(), index.ids.capacity()), (0, 0));
        small.lookup.reset_index();
        assert_eq!(small.lookup.last_len, 0);

        let mut page = snapshot(0, false);
        page.detached = vec![node("lost", vec![])];
        page.root.as_mut().unwrap().children = (0..10_000)
            .map(|i| node(&format!("flat-{i}"), vec![]))
            .collect();
        for (hint, capacity) in [(0, 10_002), (10_002, 10_010)] {
            assert_eq!(page.lookup.last_len, hint);
            assert!(page.lookup.index.get().is_none());
            assert!(page.block("lost").is_some());
            assert!(page.lookup.index.get().is_none());
            assert!(page.block("lost").is_some());
            let index = page.lookup.index.get().unwrap();
            assert_eq!(index.nodes.len(), 10_002);
            assert_eq!(index.nodes.capacity(), capacity);
            assert_eq!(index.ids.capacity(), capacity);
            assert!(page.indexed_position("lost").is_some());
            assert_eq!(page.clone().lookup.last_len, 0);
            page.lookup.reset_index();
        }

        // A page that got short drops the hint.
        page.root.as_mut().unwrap().children.truncate(5);
        assert!(!page.ensure_indexed());
        page.lookup.reset_index();
        assert_eq!(page.lookup.last_len, 0);
    }

    #[test]
    fn parent_of_reads_the_root_tree_only_with_and_without_an_index() {
        let parent = |snapshot: &PageSnapshot, id: &str| {
            let (node, slot) = snapshot.parent_of(id)?;
            Some((node.id.clone(), slot))
        };
        for (name, notes, repeat, indexed) in [
            ("short", 1, false, false),
            ("long", 3, false, true),
            ("repeated id", 3, true, false),
        ] {
            let snapshot = snapshot(notes, repeat);
            // The first round is the first lookup, and `ensure_indexed` builds the index after it.
            for round in 0..2 {
                assert_eq!(
                    parent(&snapshot, "b0-3"),
                    Some(("note0".into(), 3)),
                    "{name}"
                );
                assert_eq!(
                    parent(&snapshot, "c0-0"),
                    Some(("b0-29".into(), 0)),
                    "{name}"
                );
                for id in ["page", "lost", "lost-0", "new"] {
                    assert_eq!(parent(&snapshot, id), None, "{name} round {round} {id}");
                }
                assert_eq!(snapshot.ensure_indexed(), indexed, "{name}");
            }
            let first_repeat = repeat.then(|| ("b0-29".into(), 1));
            assert_eq!(parent(&snapshot, "dup"), first_repeat, "{name}");
        }
    }

    #[test]
    fn parent_of_matches_the_walk_on_a_flat_page_of_10_000_blocks() {
        let mut page = snapshot(0, false);
        page.root.as_mut().unwrap().children = (0..10_000)
            .map(|i| node(&format!("flat-{i}"), vec![]))
            .collect();
        for indexed in [false, true] {
            assert_eq!(page.lookup.index.get().is_some(), indexed);
            for id in ["flat-0", "flat-5000", "flat-9999", "page", "lost-0", "new"] {
                assert_same_parent("flat", &page, id);
                if !indexed {
                    page.lookup.reset_index();
                }
            }
            assert!(page.ensure_indexed());
        }
    }

    #[test]
    fn root_block_mut_finds_the_first_block_under_the_root_only() {
        let mut snapshot = snapshot(3, false);
        for _ in 0..2 {
            snapshot.block("b2-3");
        }
        for (id, found) in [
            ("b2-3", true),
            ("c0-0", true),
            ("lost", false),
            ("new", false),
        ] {
            let want = snapshot
                .root
                .iter()
                .flat_map(BlockNode::walk)
                .find(|node| node.id == id)
                .map(std::ptr::from_ref);
            let got = snapshot
                .root_block_mut(id)
                .map(|node| std::ptr::from_ref(&*node));
            assert_eq!(got.is_some(), found, "{id}");
            assert_eq!(got, want, "{id}");
        }
        assert_eq!(snapshot.clone(), snapshot, "equality ignores the index");
    }
}
