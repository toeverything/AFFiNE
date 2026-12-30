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

use super::{
    BlockContent, BlockNode, MAX_BLOCK_DEPTH, PageSnapshot,
    content_summary::{NodeContentFlags, RootContentSummary, SubtreeSummary},
};

mod patch;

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

const DEAD: u32 = u32::MAX - 1;

/// Sparse per-block bitmask of trimmed properties whose presence differs from the flavour's
/// standard schema defaults. Empty for standard documents (zero heap allocation).
#[derive(Clone, Debug, Default)]
pub(super) struct TrimmedPropsMeta {
    pub(super) non_standard_flags: BTreeMap<String, u8>,
}

/// The first lookup walks the tree. The second builds an index if the IDs are unique.
/// Each indexed hit must match the ID in the tree.
///
/// This struct also stores trimmed property metadata and an optional incremental
/// [`RootContentSummary`] for `PageSnapshot::root`. A clone starts without an index and
/// clears `content_summary` to `None` because callers may mutate a cloned tree in place,
/// while `trimmed` is preserved as writeback metadata.
#[derive(Default)]
pub struct BlockLookup {
    looked_up: AtomicBool,
    index: OnceLock<Index>,
    last_len: usize,
    pub(super) trimmed: Option<Arc<TrimmedPropsMeta>>,
    pub(super) content_summary: Option<RootContentSummary>,
}

static EMPTY_TRIMMED: OnceLock<Arc<TrimmedPropsMeta>> = OnceLock::new();

impl BlockLookup {
    pub(super) fn with_trimmed(trimmed: TrimmedPropsMeta) -> Self {
        Self::with_trimmed_and_summary(trimmed, None)
    }

    pub(super) fn with_trimmed_and_summary(
        trimmed: TrimmedPropsMeta,
        content_summary: Option<RootContentSummary>,
    ) -> Self {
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
            content_summary,
        }
    }

    pub(super) fn reset_index(&mut self) {
        *self.looked_up.get_mut() = false;
        if let Some(index) = self.index.take() {
            self.last_len = index.live_len;
        }
    }

    pub(super) fn replace_root_node(
        &mut self,
        old: Option<NodeContentFlags>,
        new: Option<NodeContentFlags>,
    ) {
        let Some(summary) = self.content_summary.as_mut() else {
            return;
        };
        if !summary.replace(old, new) {
            self.content_summary = None;
        }
    }

    pub(super) fn add_root_summary(&mut self, delta: SubtreeSummary) {
        let Some(summary) = self.content_summary.as_mut() else {
            return;
        };
        if !summary.add_subtree(delta) {
            self.content_summary = None;
        }
    }

    pub(super) fn remove_root_summary(&mut self, delta: SubtreeSummary) {
        let Some(summary) = self.content_summary.as_mut() else {
            return;
        };
        if !summary.remove_subtree(delta) {
            self.content_summary = None;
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
            content_summary: None,
        }
    }
}

struct Index {
    /// Parent position and child slot. Top slots start with the root, if present.
    /// A removed node keeps its position and has parent DEAD.
    nodes: Vec<(u32, u32)>,
    /// `(id_hash(id), position)` of each node, sorted. Empty for a short snapshot and for a
    /// snapshot with a repeated ID.
    ids: Vec<(u64, u32)>,
    live_len: usize,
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

#[cfg(test)]
thread_local! {
    static INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Index {
    fn build(snapshot: &PageSnapshot, last_len: usize) -> Self {
        #[cfg(test)]
        INDEX_BUILDS.set(INDEX_BUILDS.get() + 1);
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
            if capacity > DEAD as usize {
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
                if position >= DEAD {
                    return Self::empty();
                }
                index.nodes.push((*parent, slot));
                index.ids.push((id_hash(&node.id), position));
                *next_slot += 1;
                if !node.children.is_empty() {
                    if stack.len() > MAX_BLOCK_DEPTH {
                        return Self::empty();
                    }
                    stack.push((position, 0, node.children.iter()));
                }
            }
        }
        if index.nodes.len() < LOOKUP_MIN_BLOCKS {
            return Self::empty();
        }

        index.live_len = index.nodes.len();
        crate::wasm_sort::sort_unstable(&mut index.ids);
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
            live_len: 0,
        }
    }

    fn bucket(&self, hash: u64) -> &[(u64, u32)] {
        let start = self.ids.partition_point(|&(h, _)| h < hash);
        let end = start + self.ids[start..].partition_point(|&(h, _)| h == hash);
        &self.ids[start..end]
    }
}

fn peek_indexed_position(
    root: Option<&BlockNode>,
    detached: &[BlockNode],
    index: &Index,
    id: &str,
) -> Option<u32> {
    let hash = id_hash(id);
    let start = index.ids.partition_point(|&(h, _)| h < hash);
    index.ids[start..]
        .iter()
        .take_while(|&&(h, _)| h == hash)
        .find_map(|&(_, position)| {
            let node = node_at(root, detached, index, position, MAX_BLOCK_DEPTH)?;
            (node.id == id).then_some(position)
        })
}

fn node_at<'a>(
    root: Option<&'a BlockNode>,
    detached: &'a [BlockNode],
    index: &Index,
    position: u32,
    rem: usize,
) -> Option<&'a BlockNode> {
    let &(parent, slot) = index.nodes.get(position as usize)?;
    match parent {
        TOP => match (root, slot as usize) {
            (Some(root), 0) => Some(root),
            (Some(_), slot) => detached.get(slot - 1),
            (None, slot) => detached.get(slot),
        },
        DEAD => None,
        _ => node_at(root, detached, index, parent, rem.checked_sub(1)?)?
            .children
            .get(slot as usize),
    }
}

impl PageSnapshot {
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

    /// Incremental content summary for `self.root`, when available.
    /// Cloned and uncached snapshots return `None` so callers fall back to full scans.
    pub fn root_content_summary(&self) -> Option<RootContentSummary> {
        self.lookup.content_summary
    }

    /// Build the index now if there is none, and tell whether lookups use it. A `true` result
    /// also means that no ID repeats. A short snapshot, for example, gives `false`.
    pub fn ensure_indexed(&self) -> bool {
        self.lookup.looked_up.store(true, Ordering::Relaxed);
        self.index().is_some()
    }

    fn node_at(&self, index: &Index, position: u32) -> Option<&BlockNode> {
        node_at(
            self.root.as_ref(),
            &self.detached,
            index,
            position,
            MAX_BLOCK_DEPTH,
        )
    }

    #[cfg(test)]
    pub(crate) fn has_live_index(&self) -> bool {
        self.lookup
            .index
            .get()
            .is_some_and(|index| !index.ids.is_empty())
    }

    #[cfg(test)]
    pub(crate) fn lookup_index_builds() -> usize {
        INDEX_BUILDS.get()
    }

    #[cfg(test)]
    pub(crate) fn lookup_parent_is_after_child(&self, id: &str) -> bool {
        let index = self.lookup.index.get().unwrap();
        let pos = peek_indexed_position(self.root.as_ref(), &self.detached, index, id).unwrap();
        let (parent, _) = index.nodes[pos as usize];
        !matches!(parent, TOP | DEAD) && parent > pos
    }

    fn indexed_position(&self, id: &str) -> Option<(&Index, u32)> {
        let index = self.index()?;
        let position = peek_indexed_position(self.root.as_ref(), &self.detached, index, id)?;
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
            if matches!(parent, TOP | DEAD) {
                return None;
            }
            if let Some(parent) =
                root_node_at(self.root.as_ref()?, index, parent, MAX_BLOCK_DEPTH - 1)
            {
                return Some((parent, slot as usize));
            }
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
            (Some(position), Some(index)) => {
                root_node_at_mut(root, index, position, MAX_BLOCK_DEPTH)
            }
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

fn root_node_at<'a>(
    root: &'a BlockNode,
    index: &Index,
    position: u32,
    rem: usize,
) -> Option<&'a BlockNode> {
    node_at(Some(root), &[], index, position, rem)
}

fn root_node_at_mut<'a>(
    root: &'a mut BlockNode,
    index: &Index,
    position: u32,
    rem: usize,
) -> Option<&'a mut BlockNode> {
    let &(parent, slot) = index.nodes.get(position as usize)?;
    match parent {
        TOP => (slot == 0).then_some(root),
        DEAD => None,
        _ => root_node_at_mut(root, index, parent, rem.checked_sub(1)?)?
            .children
            .get_mut(slot as usize),
    }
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
mod tests;
#[cfg(test)]
pub(crate) use tests::assert_lookup_matches_walk;
