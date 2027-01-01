//! Incremental per-block leaf read cache for [`PageDocSession::read_page_snapshot`].
//!
//! Leaf block data decoded from `y-octo` is cached per block ID. When the assembled
//! [`PageSnapshot`] is exclusively owned (`Arc::strong_count == 1`) and topology is
//! unchanged, dirty leaves are patched in place in `O(depth)` while preserving
//! cross-block invariants (numbered list indices and database rows). Otherwise,
//! full tree assembly runs across the live cached leaves.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use y_octo::{Any, PathSegment, SessionCommit, SessionReadValue, TypeTarget};

use crate::{
    DocError, DocResult,
    session::{PageDocSession, SelectionSnapshot},
};

use super::{
    BlockContent, BlockLookup, BlockNode, MAX_BLOCK_DEPTH, PageSnapshot, SnapshotReadMode,
    SnapshotReader,
    assembled_paths::AssembledPaths,
    block_lookup::{
        TRIM_SURFACE_ELEMENTS, TrimmedPropsMeta, standard_trimmed_mask, trimmed_prop_bit,
    },
    cache_assemble::{
        CachedLeafBlock, LeafPayload, OwnedLeafPayload, SurfaceElementDirtyPatch,
        assemble_snapshot, assign_numbered_indices, leaf_content, patch_surface_leaf_parts,
        reclaim_from_prev, resolve_node_mut, resolve_node_ref, surface_has_mindmap,
    },
    cache_searchable::assemble_searchable_snapshot,
    cache_splice::{AssembledUpdate, DirectTopologyHint},
    decode_leaf::{cold_load_and_assemble_snapshot, read_raw_block},
};

pub(super) use super::decode_leaf::{decode_leaf_block, decode_surface_prop_elements};

type SearchableProjector =
    fn(&PageDocSession, &mut SnapshotReadCache) -> DocResult<Option<PageSnapshot>>;

pub(super) type LeafMap = HashMap<String, CachedLeafBlock>;

/// Per-session L2 leaf cache for [`PageDocSession::read_page_snapshot`].
///
/// Contains only owned `Send` data (never `Rc`) so [`PageDocSession`] remains `Send`.
#[derive(Default)]
pub(crate) struct SnapshotReadCache {
    pub(super) initialized: bool,
    pub(super) assembly_generation: u16,
    pub(super) leaves: LeafMap,
    pub(crate) non_map_blocks: BTreeSet<String>,
    pub(super) dirty_blocks: BTreeSet<String>,
    pub(super) dirty_surface_elements: BTreeMap<String, SurfaceElementDirtyPatch>,
    pub(super) surface_ids: BTreeSet<String>,
    pub(super) page_block_ids: BTreeSet<String>,
    pub(super) evicted_topology: HashMap<String, (String, Vec<String>)>,
    pub(super) assembled: Option<Arc<PageSnapshot>>,
    pub(super) assembled_paths: AssembledPaths,
    pub(super) assembled_dirty_blocks: BTreeSet<String>,
    pub(super) assembled_full_rebuild: bool,
    pub(super) searchable_projector: Option<SearchableProjector>,
    pub(super) incoming_topology_hint: Option<DirectTopologyHint>,
    pub(super) pending_topology_patch: Option<DirectTopologyHint>,
    #[cfg(test)]
    pub(super) delete_range_splice_hits: usize,
    #[cfg(test)]
    pub(super) reparent_splice_hits: usize,
    #[cfg(test)]
    pub(super) insert_batch_splice_hits: usize,
    #[cfg(test)]
    pub(super) cold_stream_hits: usize,
    #[cfg(test)]
    pub(super) cold_stream_fallbacks: usize,
    #[cfg(test)]
    pub(super) cold_stream_direct_move_blocks: usize,
    #[cfg(test)]
    pub(super) cold_stream_decoded_blocks: usize,
}

impl SnapshotReadCache {
    pub(crate) fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub(super) fn searchable_projector(&self) -> Option<SearchableProjector> {
        self.searchable_projector
    }

    pub(crate) fn clear(&mut self) {
        self.initialized = false;
        self.leaves.clear();
        self.non_map_blocks.clear();
        self.dirty_blocks.clear();
        self.dirty_surface_elements.clear();
        self.surface_ids.clear();
        self.page_block_ids.clear();
        self.evicted_topology.clear();
        self.assembled = None;
        self.assembled_paths.clear();
        self.assembled_dirty_blocks.clear();
        self.assembled_full_rebuild = false;
        self.searchable_projector = None;
        self.incoming_topology_hint = None;
        self.pending_topology_patch = None;
    }

    pub(crate) fn mark_dirty(&mut self, block_id: &str) {
        if !self.initialized {
            return;
        }
        self.discard_pending_topology_patch();
        if let Some(mut old_leaf) = self.leaves.remove(block_id) {
            self.evicted_topology
                .entry(block_id.to_owned())
                .or_insert((old_leaf.flavour().to_owned(), old_leaf.take_children()));
        } else if !self.dirty_blocks.contains(block_id) {
            self.assembled_full_rebuild = true;
        }
        self.surface_ids.remove(block_id);
        self.page_block_ids.remove(block_id);
        self.dirty_surface_elements.remove(block_id);
        if !self.dirty_blocks.contains(block_id) {
            self.dirty_blocks.insert(block_id.to_owned());
        }
        if !self.assembled_dirty_blocks.contains(block_id) {
            self.assembled_dirty_blocks.insert(block_id.to_owned());
        }
    }

    fn mark_surface_dirty(&mut self, sid: &str, el_ids: &[String], membership_changed: bool) {
        self.discard_pending_topology_patch();
        if self.dirty_blocks.contains(sid)
            || !self.leaves.get(sid).is_some_and(|l| l.surface().is_some())
        {
            return self.mark_dirty(sid);
        }
        let patch = self
            .dirty_surface_elements
            .entry(sid.to_owned())
            .or_default();
        patch.membership_changed |= membership_changed;
        patch.dirty_ids.extend(el_ids.iter().cloned());
        if !self.assembled_dirty_blocks.contains(sid) {
            self.assembled_dirty_blocks.insert(sid.to_owned());
        }
    }

    /// Evict blocks or surface elements touched by `commits`. Fails closed (full clear) on
    /// any non-`blocks` root, missing path, indexed root segment, or empty change summary.
    pub(crate) fn invalidate_commits(&mut self, commits: &[SessionCommit<SelectionSnapshot>]) {
        let hint = self.incoming_topology_hint.take();
        if !self.initialized {
            return;
        }
        if self.pending_topology_patch.is_some() {
            self.discard_pending_topology_patch();
        } else if let Some(patch) = hint
            && self.try_apply_direct_topology_invalidation(commits, patch)
        {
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

    pub(super) fn store_leaf(&mut self, block_id: String, leaf: CachedLeafBlock) {
        if leaf.flavour() == "affine:surface" {
            self.surface_ids.insert(block_id.clone());
        } else {
            self.surface_ids.remove(&block_id);
        }
        if leaf.flavour() == "affine:page" {
            self.page_block_ids.insert(block_id.clone());
        } else {
            self.page_block_ids.remove(&block_id);
        }
        self.leaves.insert(block_id, leaf);
    }
}

impl PageDocSession {
    /// Read the whole `blocks` tree into a shared [`PageSnapshot`], reusing or patching the
    /// cached assembled snapshot when possible.
    pub fn read_page_snapshot_arc(&self) -> DocResult<Arc<PageSnapshot>> {
        // Bypass cache while a transaction is open because uncommitted edits have not
        // yet passed through `record_revision`.
        if self.tx_depth() > 0 {
            return self.read_page_snapshot_uncached().map(Arc::new);
        }
        let mut cache = self.snapshot_cache_mut();
        self.ensure_assembled_snapshot(&mut cache).map(Arc::clone)
    }

    /// Read the whole `blocks` tree into a typed, ordered [`PageSnapshot`].
    pub fn read_page_snapshot(&self) -> DocResult<PageSnapshot> {
        if self.tx_depth() > 0 {
            return self.read_page_snapshot_uncached();
        }
        let mut cache = self.snapshot_cache_mut();
        self.ensure_assembled_snapshot(&mut cache)
            .map(|snap| (**snap).clone())
    }

    /// Read the plain title of the lexicographically first `affine:page` block.
    /// Uses `SnapshotReadCache` in `O(1)` when already warm outside a transaction,
    /// and reads directly from `y-octo` without populating the cache when cold.
    pub fn read_page_title(&self) -> DocResult<Option<String>> {
        if self.tx_depth() == 0 {
            let mut cache = self.snapshot_cache_mut();
            if cache.is_initialized() {
                // A pending reparent changes only child lists, so it can wait for the next
                // snapshot read.
                if let Err(err) = self.refresh_block_leaves(&mut cache) {
                    cache.clear();
                    return Err(err);
                }
                let page_id = cache.page_block_ids.first().map(String::as_str);
                match page_id {
                    None => return Ok(None),
                    Some(id) => {
                        if let Some(BlockContent::Page { title }) = leaf_content(
                            &cache.leaves,
                            cache.assembled.as_deref(),
                            &cache.assembled_paths,
                            id,
                        ) {
                            return Ok(Some(title.plain.clone()));
                        }
                    }
                }
            }
        }
        let mut blocks: Vec<_> = self
            .inner()
            .read_map(self.blocks_target())?
            .into_iter()
            .filter_map(|(id, v)| match v {
                SessionReadValue::Map(ident) => Some((id, ident)),
                _ => None,
            })
            .collect();
        crate::wasm_sort::sort_by(&mut blocks, |(a, _), (b, _)| a.cmp(b));
        let reader = snapshot_reader(self);
        for (_, ident) in &blocks {
            let target = TypeTarget::Identity(ident.clone());
            let flavour = self.inner().get_map_value(&target, "sys:flavour")?;
            if matches!(flavour, Some(SessionReadValue::Any(Any::String(s))) if s == "affine:page")
            {
                let title_val = self.inner().get_map_value(&target, "prop:title")?;
                let title =
                    reader.rich_text_with_mode(title_val.as_ref(), SnapshotReadMode::Searchable)?;
                return Ok(Some(title.plain));
            }
        }
        Ok(None)
    }

    fn ensure_assembled_snapshot<'a>(
        &self,
        cache: &'a mut SnapshotReadCache,
    ) -> DocResult<&'a Arc<PageSnapshot>> {
        if !cache.initialized {
            match cold_load_and_assemble_snapshot(self, cache) {
                Ok(true) => {
                    cache.searchable_projector = Some(refresh_and_assemble_searchable);
                    return cache.assembled.as_ref().ok_or_else(|| {
                        DocError::InvalidState("assembled snapshot missing".into())
                    });
                }
                Ok(false) => {}
                Err(err) => {
                    cache.clear();
                    return Err(err);
                }
            }
        }
        if let Err(err) = self
            .refresh_block_leaves(cache)
            .and_then(|()| self.refresh_surface_elements(cache))
            .and_then(|()| cache.finish_pending_delete_range(self))
            .and_then(|()| cache.finish_pending_reparent(self))
            .and_then(|()| cache.finish_pending_insert_batch(self))
        {
            cache.clear();
            return Err(err);
        }
        cache.searchable_projector = Some(refresh_and_assemble_searchable);
        let registration = self.surface_ref_registration();
        let needs_rebuild = match cache.try_update_assembled_in_place(&registration) {
            AssembledUpdate::Kept => false,
            AssembledUpdate::Rebuild => true,
            AssembledUpdate::RebuildRefreshingParent(parent_id) => {
                cache.mark_dirty(&parent_id);
                if let Err(err) = self.refresh_block_leaves(cache) {
                    cache.clear();
                    return Err(err);
                }
                true
            }
        };
        let paths_missing = cache.assembled_paths.is_empty()
            && cache
                .assembled
                .as_ref()
                .is_some_and(|snap| snap.root.is_some() || !snap.detached.is_empty());
        if needs_rebuild || paths_missing {
            let had_assembled = cache.assembled.is_some();
            let prev_arc = cache.assembled.take();
            if let Some(prev_arc) = prev_arc {
                reclaim_from_prev(prev_arc, &mut cache.leaves);
            }
            if let Err(err) = self.redecode_residual_in_assembled(cache) {
                cache.clear();
                return Err(err);
            }
            let rebuild_paths =
                cache.assembled_full_rebuild || !had_assembled || cache.assembled_paths.is_empty();
            let snap = if rebuild_paths {
                let mut new_paths = AssembledPaths::with_capacity(cache.leaves.len());
                let snap = assemble_snapshot(self, cache, registration, Some(&mut new_paths));
                cache.assembled_paths = new_paths;
                snap
            } else {
                assemble_snapshot(self, cache, registration, None)
            };
            cache.assembled = Some(Arc::new(snap));
            cache.assembled_dirty_blocks.clear();
            cache.assembled_full_rebuild = false;
        }
        cache
            .assembled
            .as_ref()
            .ok_or_else(|| DocError::InvalidState("assembled snapshot missing".into()))
    }

    pub(super) fn refresh_block_leaves(&self, cache: &mut SnapshotReadCache) -> DocResult {
        if !cache.initialized {
            cache.clear();
            let blocks = self.inner().read_map(self.blocks_target())?;
            cache.leaves.reserve(blocks.len());
            for (id, value) in blocks {
                if let SessionReadValue::Map(ident) = value {
                    let leaf = decode_leaf_block(self, &id, ident)?;
                    cache.store_leaf(id, leaf);
                } else {
                    cache.non_map_blocks.insert(id);
                }
            }
            cache.initialized = true;
            cache.assembled_full_rebuild = true;
            return Ok(());
        }
        let mut evicted = std::mem::take(&mut cache.evicted_topology);
        for id in std::mem::take(&mut cache.dirty_blocks) {
            let old_topology = evicted.remove(&id);
            let value = self.inner().get_map_value(self.blocks_target(), &id)?;
            cache.non_map_blocks.remove(&id);
            if let Some(SessionReadValue::Map(ident)) = value {
                let leaf = decode_leaf_block(self, &id, ident)?;
                let expected_new_split = cache
                    .pending_topology_patch
                    .as_ref()
                    .is_some_and(|hint| hint.expects_new_split(&id));
                let topology_unchanged = if expected_new_split {
                    leaf.children().is_empty()
                } else {
                    old_topology.as_ref().is_some_and(|(old_f, old_c)| {
                        old_f == leaf.flavour() && old_c.as_slice() == leaf.children()
                    })
                };
                if !topology_unchanged {
                    cache.assembled_full_rebuild = true;
                }
                cache.store_leaf(id, leaf);
            } else {
                cache.assembled_full_rebuild = true;
                cache.leaves.remove(&id);
                cache.surface_ids.remove(&id);
                cache.page_block_ids.remove(&id);
                if value.is_some() {
                    cache.non_map_blocks.insert(id);
                }
            }
        }
        Ok(())
    }

    fn refresh_surface_elements(&self, cache: &mut SnapshotReadCache) -> DocResult {
        for (sid, patch) in std::mem::take(&mut cache.dirty_surface_elements) {
            if cache.dirty_blocks.contains(&sid) {
                continue;
            }
            let Some(leaf) = cache.leaves.get_mut(&sid) else {
                cache.mark_dirty(&sid);
                continue;
            };
            let is_surface = leaf.flavour() == "affine:surface";
            let (payload, surface) = leaf.payload_and_surface_mut();
            match payload {
                LeafPayload::Owned(owned) => {
                    if !patch_surface_leaf_parts(
                        self,
                        &sid,
                        surface,
                        &mut owned.content,
                        &mut owned.props,
                        &patch,
                    )? {
                        cache.mark_dirty(&sid);
                    }
                }
                LeafPayload::InAssembled => {
                    let mut applied_in_place = false;
                    let mut promoted_to_owned = false;
                    if !cache.assembled_full_rebuild
                        && let Some(snap) = cache.assembled.as_mut().and_then(Arc::get_mut)
                        && let Some(path) = cache.assembled_paths.get(&sid)
                        && let Some(node) = resolve_node_mut(snap, &path)
                        && node.id == sid
                        && node.flavour == "affine:surface"
                        && is_surface
                    {
                        let ok = patch_surface_leaf_parts(
                            self,
                            &sid,
                            surface,
                            &mut node.content,
                            &mut node.props,
                            &patch,
                        )?;
                        if ok && !surface_has_mindmap(&node.content) {
                            applied_in_place = true;
                        }
                    } else if let Some(snap) = cache.assembled.as_deref()
                        && let Some(path) = cache.assembled_paths.get(&sid)
                        && let Some(node) = resolve_node_ref(snap, &path)
                        && node.id == sid
                        && node.flavour == "affine:surface"
                        && is_surface
                        && !surface_has_mindmap(&node.content)
                    {
                        let mut props = node.props.clone();
                        let mut content = node.content.clone();
                        if patch_surface_leaf_parts(
                            self,
                            &sid,
                            surface,
                            &mut content,
                            &mut props,
                            &patch,
                        )? {
                            *payload =
                                LeafPayload::Owned(Box::new(OwnedLeafPayload { props, content }));
                            promoted_to_owned = true;
                        }
                    }
                    if applied_in_place {
                        cache.assembled_dirty_blocks.remove(&sid);
                    } else if !promoted_to_owned {
                        cache.mark_dirty(&sid);
                    }
                }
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
                    .and_then(|l| l.surface())
                    .is_some_and(|s| !self.surface_element_order_matches(sid, &s.order))
            })
            .cloned()
            .collect();
        drifted.iter().for_each(|sid| cache.mark_dirty(sid));
        if !cache.dirty_blocks.is_empty() {
            self.refresh_block_leaves(cache)?;
        }
        Ok(())
    }

    fn redecode_residual_in_assembled(&self, cache: &mut SnapshotReadCache) -> DocResult {
        let residual: Vec<String> = cache
            .leaves
            .iter()
            .filter(|(_, leaf)| matches!(leaf.payload, LeafPayload::InAssembled))
            .map(|(id, _)| id.clone())
            .collect();
        for id in residual {
            if let Some(SessionReadValue::Map(ident)) =
                self.inner().get_map_value(self.blocks_target(), &id)?
            {
                let leaf = decode_leaf_block(self, &id, ident)?;
                cache.store_leaf(id, leaf);
            } else {
                cache.leaves.remove(&id);
                cache.surface_ids.remove(&id);
                cache.page_block_ids.remove(&id);
            }
        }
        Ok(())
    }

    /// Cold full-document read bypassing [`SnapshotReadCache`].
    pub(crate) fn read_page_snapshot_uncached(&self) -> DocResult<PageSnapshot> {
        let mut reader = snapshot_reader(self);
        reader.load()?;
        let mut non_standard_flags = BTreeMap::new();
        let root_id = reader
            .raw
            .iter()
            .find(|(_, b)| b.flavour == "affine:page")
            .map(|(id, _)| id.clone());
        let root = root_id
            .map(|id| reader.build(&id, 0, &mut non_standard_flags))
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
            if let Some(node) = reader.build(id, 0, &mut non_standard_flags)? {
                detached.push(node);
            }
        }
        Ok(PageSnapshot {
            doc_id: self.guid().to_string(),
            root,
            detached,
            surface_ref_registration: self.surface_ref_registration(),
            lookup: BlockLookup::with_trimmed(TrimmedPropsMeta { non_standard_flags }),
        })
    }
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

    pub(super) fn build(
        &mut self,
        id: &str,
        depth: usize,
        non_standard_flags: &mut BTreeMap<String, u8>,
    ) -> DocResult<Option<BlockNode>> {
        if depth > MAX_BLOCK_DEPTH || !self.raw.contains_key(id) || !self.visited.insert(id.into())
        {
            return Ok(None);
        }
        let Some(child_ids) = self.raw.get(id).map(|b| b.children.clone()) else {
            return Ok(None);
        };
        let mut children = Vec::with_capacity(child_ids.len());
        for child_id in &child_ids {
            if let Some(child) = self.build(child_id, depth + 1, non_standard_flags)? {
                children.push(child);
            }
        }
        assign_numbered_indices(&mut children);

        let Some(block) = self.raw.get(id) else {
            return Ok(None);
        };
        let is_surface = block.flavour == "affine:surface";
        let mut props = BTreeMap::new();
        let mut trimmed_flags = 0u8;
        for (key, value) in &block.entries {
            if !key.starts_with("prop:") || (is_surface && key == "prop:elements") {
                continue;
            }
            if let Some(bit) = trimmed_prop_bit(&block.flavour, key, value) {
                trimmed_flags |= bit;
            } else {
                props.insert(key.clone(), self.page.export_y_value(value)?);
            }
        }
        let mut content = if is_surface {
            let (content, _, trimmed_elements) = decode_surface_prop_elements(
                self.page,
                id,
                block.entries.get("prop:elements"),
                &mut props,
            )?;
            if trimmed_elements {
                trimmed_flags |= TRIM_SURFACE_ELEMENTS;
            }
            content
        } else {
            self.read_content(id, block, &props, &children)?
        };
        if trimmed_flags != standard_trimmed_mask(&block.flavour) {
            non_standard_flags.insert(id.to_owned(), trimmed_flags);
        }
        super::mindmap_conflicts::project_mindmap_owners(&mut content);
        Ok(Some(BlockNode {
            id: id.to_string(),
            flavour: block.flavour.clone(),
            version: block.has_version.then_some(block.version),
            content,
            props,
            children,
        }))
    }
}

fn refresh_and_assemble_searchable(
    page: &PageDocSession,
    cache: &mut SnapshotReadCache,
) -> DocResult<Option<PageSnapshot>> {
    cache.discard_pending_delete_range();
    cache.discard_pending_reparent();
    cache.discard_pending_insert_batch();
    if let Err(err) = page.refresh_block_leaves(cache) {
        cache.clear();
        return Err(err);
    }
    Ok(assemble_searchable_snapshot(
        page,
        &cache.leaves,
        &cache.page_block_ids,
        cache.assembled.as_deref(),
        &cache.assembled_paths,
    ))
}

pub(super) fn snapshot_reader(page: &PageDocSession) -> SnapshotReader<'_> {
    SnapshotReader {
        page,
        raw: BTreeMap::new(),
        visited: BTreeSet::new(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value as JsonValue, json};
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

    #[test]
    fn assembly_claims_each_block_once_across_generation_wrap() -> DocResult {
        let mut page = PageDocSession::new("assembly-graph", 64)?;
        let blocks = TypeTarget::Path(TypePath::root("blocks"));
        for (id, flavour, children) in [
            ("z-page", "affine:page", &[][..]),
            (
                "a-page",
                "affine:page",
                &["a-page", "a", "a", "b", "missing"],
            ),
            ("a", "affine:divider", &["b", "shared"]),
            ("b", "affine:divider", &["a", "shared"]),
            ("shared", "affine:divider", &[]),
            ("island", "affine:divider", &["island-child"]),
            ("island-child", "affine:divider", &[]),
            ("x-cycle", "affine:divider", &["y-cycle"]),
            ("y-cycle", "affine:divider", &["x-cycle"]),
        ] {
            page.inner_mut().map_set(
                &blocks,
                id.into(),
                SessionValue::Map(vec![
                    (
                        "sys:flavour".into(),
                        SessionValue::Any(Any::String(flavour.into())),
                    ),
                    (
                        "sys:children".into(),
                        SessionValue::Array(
                            children
                                .iter()
                                .map(|id| SessionValue::Any(Any::String((*id).into())))
                                .collect(),
                        ),
                    ),
                ]),
            )?;
        }
        let expected = page.read_page_snapshot_uncached()?;
        assert_eq!(expected.root.as_ref().unwrap().id, "a-page");
        assert_eq!(expected.root.as_ref().unwrap().children.len(), 1);
        assert_eq!(
            expected
                .detached
                .iter()
                .map(|node| node.id.as_str())
                .collect::<Vec<_>>(),
            ["island", "z-page", "x-cycle"]
        );
        let mut cache = SnapshotReadCache::default();
        page.refresh_block_leaves(&mut cache)?;
        for (previous, next) in [(0, 1), (u16::MAX, 1), (u16::MAX - 1, u16::MAX)] {
            cache.assembly_generation = previous;
            let mut paths = AssembledPaths::with_capacity(cache.leaves.len());
            let snap = assemble_snapshot(
                &page,
                &mut cache,
                page.surface_ref_registration(),
                Some(&mut paths),
            );
            assert_eq!(snap, expected);
            assert_eq!(paths.len(), 9);
            assert_eq!(cache.assembly_generation, next);
            reclaim_from_prev(Arc::new(snap), &mut cache.leaves);
        }
        Ok(())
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

        // Verify P0-2: SurfaceElement props kept extra fields without injected code:true,
        // while surface_node.props["prop:elements"] omits the redundant "value" map.
        let surface_node = snap
            .root
            .as_ref()
            .and_then(|r| r.children.iter().find(|c| c.id == "surface"))
            .expect("surface node");
        assert!(
            !surface_node.props["prop:elements"]
                .as_object()
                .unwrap()
                .contains_key("value"),
            "surface_node.props[prop:elements] must omit redundant value map"
        );
        let BlockContent::Surface { elements, .. } = &surface_node.content else {
            panic!("expected surface content");
        };
        let s1 = elements.iter().find(|e| e.id == "s1").expect("s1");
        let s1_json_text = &s1.props["text"];
        let has_injected_code = s1_json_text
            .as_array()
            .into_iter()
            .flatten()
            .any(|op| op.get("attributes").and_then(|a| a.get("code")).is_some());
        assert!(
            !has_injected_code,
            "props must not receive injected code:true"
        );
        assert_eq!(s1.props["title"], json!("extra-title"));
        let g_extra = elements
            .iter()
            .find(|e| e.id == "g-extra")
            .expect("g-extra");
        assert_eq!(g_extra.props["text"], json!("extra-group-text"));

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

    #[test]
    fn rotate_client_id_if_required_preserves_cache_and_revision() -> DocResult {
        let mut page = seed_rich_page(77)?;
        let initial_arc = page.read_page_snapshot_arc()?;
        let initial_rev = page.revision();
        let initial_client = page.client_id();

        // When no client collision occurred, rotation is a no-op and preserves everything.
        assert!(!page.rotate_client_id_if_required()?);
        assert_eq!(page.client_id(), initial_client);
        assert_eq!(page.revision(), initial_rev);
        assert!(page.snapshot_cache_mut().is_initialized());
        let after_noop = page.read_page_snapshot_arc()?;
        assert!(Arc::ptr_eq(&initial_arc, &after_noop));

        // Simulate a peer update authored with the same client_id (triggers client_required).
        let mut colliding_peer = PageDocSession::new("doc:cache-parity", initial_client)?;
        colliding_peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let sv_before = page.encode_state_vector_v1()?;
        colliding_peer.inner_mut().set_client(initial_client);
        colliding_peer.insert_text("p1", "prop:text", 0, "Peer ", 9000)?;
        let diff = colliding_peer.encode_diff_v1(&sv_before)?;
        page.apply_remote_update_v1(&diff)?;
        let rev_after_apply = page.revision();
        assert!(page.inner().client_required());
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("db"));
        assert!(!page.snapshot_cache_mut().leaves.contains_key("p1"));

        // Rotation changes client_id without bumping revision or clearing SnapshotReadCache.
        assert!(page.rotate_client_id_if_required()?);
        assert!(!page.inner().client_required());
        assert_eq!(page.revision(), rev_after_apply);
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("db"));
        assert!(page.snapshot_cache_mut().leaves.contains_key("surface"));
        assert_matches_uncached(&page, "after cache-preserving client rotation")?;
        Ok(())
    }

    #[test]
    fn try_patch_assembled_preserves_invariants_and_fails_closed() -> DocResult {
        let mut page = seed_rich_page(88)?;

        // Warm cache, keep only cache.assembled holding the Arc (strong_count == 1).
        let ptr_before = {
            let arc = page.read_page_snapshot_arc()?;
            Arc::as_ptr(&arc) as usize
        };

        // 1. Paragraph text edit patches in place (same Arc allocation reused!).
        page.insert_text("p1", "prop:text", 0, "InPlace ", 100)?;
        {
            let arc = page.read_page_snapshot_arc()?;
            assert_eq!(Arc::as_ptr(&arc) as usize, ptr_before);
            assert_eq!(*arc, page.read_page_snapshot_uncached()?);
        }

        // 2. Page title edit patches in place.
        page.insert_text("root", "prop:title", 0, "New ", 110)?;
        {
            let arc = page.read_page_snapshot_arc()?;
            assert_eq!(Arc::as_ptr(&arc) as usize, ptr_before);
            assert_eq!(arc.title(), "New Cache Parity");
            assert_eq!(*arc, page.read_page_snapshot_uncached()?);
        }

        // 3. Numbered list text edit preserves numbered_index == Some(2) in place!
        page.insert_text("l2", "prop:text", 0, "Edited ", 120)?;
        {
            let arc = page.read_page_snapshot_arc()?;
            assert_eq!(Arc::as_ptr(&arc) as usize, ptr_before);
            let BlockContent::List { numbered_index, .. } = &arc.block("l2").unwrap().content
            else {
                panic!("expected list");
            };
            assert_eq!(*numbered_index, Some(2));
            assert_eq!(*arc, page.read_page_snapshot_uncached()?);
        }

        // 4. Database cell edit patches db block in place and preserves db.rows!
        page.set_database_cell_value(
            "db",
            "r1",
            "col-status",
            DatabaseCellSpec::Text("opt-patched".into()),
            130,
        )?;
        {
            let arc = page.read_page_snapshot_arc()?;
            assert_eq!(Arc::as_ptr(&arc) as usize, ptr_before);
            let BlockContent::Database(db) = &arc.block("db").unwrap().content else {
                panic!("expected database");
            };
            assert_eq!(db.rows.len(), 2);
            assert_eq!(db.rows[0].row_id, "r1");
            assert_eq!(
                db.cell("r1", "col-status").and_then(|v| v.as_str()),
                Some("opt-patched")
            );
            assert_eq!(*arc, page.read_page_snapshot_uncached()?);
        }

        // 5. Database child row title + prop:meta:createdAt sync parent db.rows[0] in place!
        page.insert_text("r1", "prop:text", 0, "Hot ", 140)?;
        page.set_block_prop(
            "r1",
            "prop:meta:createdAt",
            SessionValue::Any(Any::Integer(1_710_000_000)),
            150,
        )?;
        {
            let arc = page.read_page_snapshot_arc()?;
            assert_eq!(Arc::as_ptr(&arc) as usize, ptr_before);
            let BlockContent::Database(db) = &arc.block("db").unwrap().content else {
                panic!("expected database");
            };
            assert_eq!(db.rows[0].title.plain, "Hot Row one");
            assert_eq!(db.rows[0].created_at, Some(1_710_000_000));
            assert_eq!(*arc, page.read_page_snapshot_uncached()?);
        }

        // 6. Surface element field edit patches in place.
        page.set_surface_element_field(
            "surface",
            "s1",
            "xywh",
            SessionValue::Any(Any::String("[5,5,100,50]".into())),
            160,
        )?;
        {
            let arc = page.read_page_snapshot_arc()?;
            assert_eq!(Arc::as_ptr(&arc) as usize, ptr_before);
            assert_eq!(*arc, page.read_page_snapshot_uncached()?);
        }

        // 7. By-value read_page_snapshot() reuses the exclusive Arc in place on dirty reads.
        page.insert_text("p1", "prop:text", 0, "Val ", 170)?;
        let by_val = page.read_page_snapshot()?;
        assert_eq!(by_val, page.read_page_snapshot_uncached()?);
        assert_eq!(
            Arc::as_ptr(page.snapshot_cache_mut().assembled.as_ref().unwrap()) as usize,
            ptr_before
        );

        // 8. Shared Arc (strong_count >= 2) stays immutable and forces a new Arc allocation.
        let held = page.read_page_snapshot_arc()?;
        let held_p1 = match &held.block("p1").unwrap().content {
            BlockContent::Paragraph { text, .. } => text.plain.clone(),
            _ => panic!("expected paragraph"),
        };
        page.insert_text("p1", "prop:text", 0, "Shared ", 180)?;
        let updated = page.read_page_snapshot_arc()?;
        assert!(!Arc::ptr_eq(&held, &updated));
        assert_eq!(*updated, page.read_page_snapshot_uncached()?);
        match &held.block("p1").unwrap().content {
            BlockContent::Paragraph { text, .. } => assert_eq!(text.plain, held_p1),
            _ => panic!("expected paragraph"),
        }
        drop(held);
        drop(updated);

        // 9. Fail-closed full rebuild on numbered list prop:order and prop:type changes.
        page.set_block_prop("l2", "prop:order", SessionValue::Any(Any::Integer(5)), 190)?;
        {
            let arc = page.read_page_snapshot_arc()?;
            let BlockContent::List { numbered_index, .. } = &arc.block("l3").unwrap().content
            else {
                panic!("expected list");
            };
            assert_eq!(*numbered_index, Some(6));
            assert_eq!(*arc, page.read_page_snapshot_uncached()?);
        }
        page.set_block_prop(
            "l2",
            "prop:type",
            SessionValue::Any(Any::String("bulleted".into())),
            200,
        )?;
        {
            let arc = page.read_page_snapshot_arc()?;
            let BlockContent::List { numbered_index, .. } = &arc.block("l3").unwrap().content
            else {
                panic!("expected list");
            };
            assert_eq!(*numbered_index, Some(1));
            assert_eq!(*arc, page.read_page_snapshot_uncached()?);
        }

        // 10. Fail-closed full rebuild on block addition and deletion.
        page.add_block(
            "p-new",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Added".into(),
            },
            Some("note"),
            None,
            210,
        )?;
        {
            let arc = page.read_page_snapshot_arc()?;
            assert!(arc.block("p-new").is_some());
            assert_eq!(*arc, page.read_page_snapshot_uncached()?);
        }
        page.delete_block_subtree("note", "p-new", 220)?;
        {
            let arc = page.read_page_snapshot_arc()?;
            assert!(arc.block("p-new").is_none());
            assert_eq!(*arc, page.read_page_snapshot_uncached()?);
        }
        Ok(())
    }

    #[test]
    fn read_searchable_page_snapshot_hot_cache_matches_cold_across_all_block_types() -> DocResult {
        let mut page = seed_rich_page(91)?;

        // Format page title, paragraph, list, and database row title with bold marks.
        let mut bold = TextAttributes::new();
        bold.insert("bold".into(), Any::True);
        page.format_text("root", "prop:title", 0, 5, bold.clone(), 100)?;
        page.format_text("p1", "prop:text", 0, 5, bold.clone(), 101)?;
        page.set_block_prop(
            "p1",
            "prop:type",
            SessionValue::Any(Any::String("h2".into())),
            102,
        )?;
        page.set_block_prop("p1", "prop:collapsed", SessionValue::Any(Any::True), 103)?;
        page.set_block_prop(
            "p1",
            "prop:textAlign",
            SessionValue::Any(Any::String("center".into())),
            104,
        )?;
        page.format_text("l1", "prop:text", 0, 4, bold.clone(), 105)?;
        page.set_block_prop("l1", "prop:order", SessionValue::Any(Any::Integer(4)), 106)?;
        page.set_block_prop("l1", "prop:checked", SessionValue::Any(Any::True), 107)?;
        page.set_block_prop("l1", "prop:collapsed", SessionValue::Any(Any::True), 108)?;
        page.format_text("r1", "prop:text", 0, 3, bold.clone(), 109)?;

        // Add database grandchild (must be marked visited in searchable mode without emitting).
        page.add_block(
            "db-grandchild",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Hidden under db row".into(),
            },
            Some("r1"),
            None,
            110,
        )?;
        // Also reference db-grandchild under note so visited-set parity is exercised.
        page.inner_mut().array_push(
            &TypeTarget::Path(TypePath::root("blocks").key("note").key("sys:children")),
            vec![SessionValue::Any(Any::String("db-grandchild".into()))],
        )?;

        // Hidden note + EdgelessOnly note with shared child to test keep=false visited poisoning.
        page.add_block(
            "note-hidden",
            BlockSpec::Note {
                xywh: Some("[0,0,400,300]".into()),
            },
            Some("root"),
            Some(0),
            111,
        )?;
        page.set_block_prop(
            "note-hidden",
            "prop:hidden",
            SessionValue::Any(Any::True),
            112,
        )?;
        page.add_block(
            "shared-hidden-child",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Visited by hidden note first".into(),
            },
            Some("note-hidden"),
            None,
            113,
        )?;
        page.inner_mut().array_push(
            &TypeTarget::Path(TypePath::root("blocks").key("note").key("sys:children")),
            vec![SessionValue::Any(Any::String("shared-hidden-child".into()))],
        )?;
        page.add_block(
            "note-edgeless",
            BlockSpec::Note {
                xywh: Some("[10,10,400,300]".into()),
            },
            Some("root"),
            None,
            114,
        )?;
        page.set_block_prop(
            "note-edgeless",
            "prop:displayMode",
            SessionValue::Any(Any::String("edgeless".into())),
            115,
        )?;

        // Remaining block flavours under visible note.
        page.add_block("div-1", BlockSpec::Divider, Some("note"), None, 116)?;
        page.add_block(
            "code-1",
            BlockSpec::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into(),
                caption: "Code cap".into(),
            },
            Some("note"),
            None,
            117,
        )?;
        page.set_block_prop("code-1", "prop:wrap", SessionValue::Any(Any::True), 118)?;
        page.add_block(
            "img-1",
            BlockSpec::Image {
                source_id: "blob-1".into(),
                width: 320.0,
                height: 240.0,
                caption: "Img cap".into(),
                xywh: None,
            },
            Some("note"),
            None,
            120,
        )?;
        page.add_block(
            "bm-1",
            BlockSpec::Bookmark {
                url: "https://example.com".into(),
                title: Some("Example".into()),
                description: Some("Desc".into()),
            },
            Some("note"),
            None,
            121,
        )?;
        page.set_block_prop(
            "bm-1",
            "prop:caption",
            SessionValue::Any(Any::String("BM cap".into())),
            121,
        )?;
        page.add_block(
            "latex-1",
            BlockSpec::Latex {
                latex: "E = mc^2".into(),
            },
            Some("note"),
            None,
            122,
        )?;
        page.add_block(
            "callout-1",
            BlockSpec::Callout {
                icon: "🔥".into(),
                background_color: Some("red".into()),
            },
            Some("note"),
            None,
            123,
        )?;
        page.set_block_prop(
            "callout-1",
            "prop:text",
            SessionValue::Text(vec![y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text("Callout body".into()),
                format: Some(bold),
            }]),
            124,
        )?;
        page.add_block(
            "tbl-1",
            BlockSpec::Table {
                rows: vec![vec!["A1".into(), "B1".into()]],
            },
            Some("note"),
            None,
            125,
        )?;
        page.add_block(
            "att-1",
            BlockSpec::Attachment {
                name: "spec.pdf".into(),
                size: 4096,
                mime_type: "application/pdf".into(),
                source_id: "blob-pdf".into(),
                caption: "PDF cap".into(),
                embed: true,
            },
            Some("note"),
            None,
            126,
        )?;
        page.add_block(
            "linked-1",
            BlockSpec::EmbedLinkedDoc {
                page_id: "other-doc".into(),
                style: "vertical".into(),
                caption: "Linked cap".into(),
            },
            Some("note"),
            None,
            127,
        )?;
        page.add_block(
            "synced-1",
            BlockSpec::EmbedSyncedDoc {
                page_id: "synced-doc".into(),
                caption: "Synced cap".into(),
            },
            Some("note"),
            None,
            128,
        )?;
        page.add_block(
            "sref-1",
            BlockSpec::SurfaceRef {
                reference: "frame-s".into(),
                ref_flavour: "affine:frame".into(),
                caption: "Ref cap".into(),
            },
            Some("note"),
            None,
            129,
        )?;
        page.add_block(
            "ext-1",
            BlockSpec::ExternalEmbed {
                kind: crate::read::ExternalEmbedKind::Youtube,
                url: "https://example.com/watch".into(),
                title: Some("Video".into()),
                description: Some("Video desc".into()),
                html: Some("<iframe></iframe>".into()),
                caption: "Ext cap".into(),
            },
            Some("note"),
            None,
            130,
        )?;
        page.add_block(
            "frame-s",
            BlockSpec::Frame {
                title: "Canvas Frame".into(),
                xywh: Some("[0,0,200,200]".into()),
                presentation_index: Some("a0".into()),
            },
            Some("surface"),
            None,
            131,
        )?;
        page.add_block(
            "etext-1",
            BlockSpec::EdgelessText {
                xywh: Some("[10,10,100,40]".into()),
            },
            Some("surface"),
            None,
            132,
        )?;
        // Unknown flavour block under visible note.
        page.inner_mut().map_set(
            &TypeTarget::Path(TypePath::root("blocks")),
            "unk-1".into(),
            SessionValue::Map(vec![
                (
                    "sys:id".into(),
                    SessionValue::Any(Any::String("unk-1".into())),
                ),
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("custom:widget".into())),
                ),
                ("sys:children".into(), SessionValue::Array(Vec::new())),
            ]),
        )?;
        page.inner_mut().array_push(
            &TypeTarget::Path(TypePath::root("blocks").key("note").key("sys:children")),
            vec![SessionValue::Any(Any::String("unk-1".into()))],
        )?;

        // Rehydrate into two fresh sessions: one cold, one warmed via read_page_snapshot().
        let bytes = page.encode_update_v1()?;
        let mut cold_session = PageDocSession::new("doc:cache-parity", 101)?;
        cold_session.apply_remote_update_v1(&bytes)?;
        let mut hot_session = PageDocSession::new("doc:cache-parity", 102)?;
        hot_session.apply_remote_update_v1(&bytes)?;

        let cold_searchable = cold_session.read_searchable_page_snapshot()?;
        assert!(
            !cold_session.snapshot_cache_mut().is_initialized(),
            "cold read_searchable_page_snapshot must not populate SnapshotReadCache"
        );
        assert!(
            cold_session
                .snapshot_cache_mut()
                .searchable_projector()
                .is_none()
        );

        let _ = hot_session.read_page_snapshot()?;
        assert!(hot_session.snapshot_cache_mut().is_initialized());
        assert!(
            hot_session
                .snapshot_cache_mut()
                .searchable_projector()
                .is_some()
        );
        let hot_searchable = hot_session.read_searchable_page_snapshot()?;
        assert_eq!(hot_searchable, cold_searchable);

        // Dirty edit on hot session still matches cold read_searchable_page_snapshot().
        hot_session.insert_text("p1", "prop:text", 0, "Updated ", 200)?;
        let hot_after_edit = hot_session.read_searchable_page_snapshot()?;
        let mut cold_after_edit = PageDocSession::new("doc:cache-parity", 103)?;
        cold_after_edit.apply_remote_update_v1(&hot_session.encode_update_v1()?)?;
        assert_eq!(
            hot_after_edit,
            cold_after_edit.read_searchable_page_snapshot()?
        );

        // Clearing cache (via inner_mut) drops the projector and returns to cold non-populating reads.
        let _ = hot_session.inner_mut();
        assert!(!hot_session.snapshot_cache_mut().is_initialized());
        assert!(
            hot_session
                .snapshot_cache_mut()
                .searchable_projector()
                .is_none()
        );
        assert_eq!(
            hot_session.read_searchable_page_snapshot()?,
            cold_after_edit.read_searchable_page_snapshot()?
        );
        assert!(!hot_session.snapshot_cache_mut().is_initialized());
        Ok(())
    }

    #[test]
    fn database_mutations_preserve_hot_cache_and_session_mut_in_tx_guards() -> DocResult {
        let mut page = seed_rich_page(95)?;
        assert!(page.session_mut_in_tx().is_err());

        let _ = page.read_page_snapshot_arc()?;
        assert!(page.snapshot_cache_mut().is_initialized());

        // 1. Cell edit preserves unrelated cached leaves.
        page.set_database_cell_value(
            "db",
            "r1",
            "col-status",
            DatabaseCellSpec::Text("opt-a".into()),
            1000,
        )?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("p1"));
        assert!(page.snapshot_cache_mut().leaves.contains_key("surface"));
        assert_matches_uncached(&page, "db cell edit keeps cache warm")?;

        // 2. Column add, rename, type change, select option upsert/toggle, and delete.
        page.add_database_column(
            "db",
            Some("v1"),
            DatabaseColumnSpec {
                id: "col-tags".into(),
                column_type: "multi-select".into(),
                name: "Tags".into(),
                data: json!({"options": [{"id": "t1", "value": "One", "color": "gray"}]}),
            },
            None,
            1010,
        )?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("p1"));
        assert_matches_uncached(&page, "db add column keeps cache warm")?;

        page.rename_database_column("db", "col-tags", "Labels", 1020)?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("p1"));
        assert_matches_uncached(&page, "db rename column keeps cache warm")?;

        page.upsert_database_select_option("db", "col-tags", "t2", "Two", "blue", 1030)?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("p1"));
        assert_matches_uncached(&page, "db upsert option keeps cache warm")?;

        page.toggle_database_multi_select_option("db", "r1", "col-tags", "t2", 1040)?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("p1"));
        assert_matches_uncached(&page, "db toggle multi-select keeps cache warm")?;

        // 3. Row insert, move, delete.
        page.insert_database_row_at_with_cells(
            "db",
            "r3",
            None,
            "Row three",
            vec![("col-status".into(), DatabaseCellSpec::Text("opt-a".into()))],
            true,
            1050,
        )?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("p1"));
        assert_matches_uncached(&page, "db insert row keeps cache warm")?;

        page.move_database_row(
            "db",
            "r3",
            Some("r1"),
            crate::session::DatabaseRowGroupUpdate::None,
            1060,
        )?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("p1"));
        assert_matches_uncached(&page, "db move row keeps cache warm")?;

        page.delete_database_row("db", "r3", 1080)?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("p1"));
        assert_matches_uncached(&page, "db delete row keeps cache warm")?;

        page.change_database_column_type("db", "col-tags", "rich-text", 1090)?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("p1"));
        assert_matches_uncached(&page, "db change column type keeps cache warm")?;

        page.delete_database_column("db", "col-tags", 1100)?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert!(page.snapshot_cache_mut().leaves.contains_key("p1"));
        assert_matches_uncached(&page, "db delete column keeps cache warm")?;

        // 4. Live-pass failure inside structural_edit fails closed and clears cache.
        let calls = std::cell::Cell::new(0usize);
        let live_err = page.structural_edit(1200, |_tx_page| {
            let n = calls.get();
            calls.set(n + 1);
            if n == 1 {
                return Err(DocError::InvalidState("simulated live failure".into()));
            }
            Ok(())
        });
        assert!(live_err.is_err());
        assert!(!page.snapshot_cache_mut().is_initialized());
        assert_matches_uncached(&page, "after live-pass failure")?;
        Ok(())
    }

    #[test]
    fn read_page_title_matches_between_cold_and_hot_including_multi_root() -> DocResult {
        // Empty document -> None on both cold and hot paths.
        let empty = PageDocSession::new("doc:empty-title", 41)?;
        assert_eq!(empty.read_page_title()?, None);
        assert!(!empty.snapshot_cache_mut().is_initialized());
        let _ = empty.read_page_snapshot()?;
        assert_eq!(empty.read_page_title()?, None);

        // Multi-root document: lexicographically smallest affine:page wins on both cold and hot.
        let mut page = PageDocSession::new("doc:multi-root", 42)?;
        page.add_block(
            "p-z",
            BlockSpec::Page {
                title: "Z Title".into(),
            },
            None,
            None,
            1,
        )?;
        page.add_block(
            "p-a",
            BlockSpec::Page {
                title: "A Title".into(),
            },
            None,
            None,
            2,
        )?;
        assert_eq!(page.read_page_title()?, Some("A Title".into()));
        assert!(!page.snapshot_cache_mut().is_initialized());

        let _ = page.read_page_snapshot()?;
        assert!(page.snapshot_cache_mut().is_initialized());
        assert_eq!(page.read_page_title()?, Some("A Title".into()));

        // Editing title keeps assembled dirty while read_page_title() refreshes only the leaf.
        page.insert_text("p-a", "prop:title", 0, "Updated ", 10)?;
        assert_eq!(page.read_page_title()?, Some("Updated A Title".into()));
        assert_eq!(page.read_page_snapshot()?.title(), "Updated A Title");
        Ok(())
    }

    #[test]
    fn incremental_surface_element_patch_in_place_and_fallbacks_match_uncached() -> DocResult {
        use crate::schema::MindmapNodeSpec;

        let mut page = PageDocSession::new("doc:surface-inc", 51)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Surface Inc".into(),
            },
            None,
            None,
            1,
        )?;
        page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)?;
        for (i, id) in ["s1", "s2", "s3"].into_iter().enumerate() {
            page.add_surface_element(
                "surf",
                id,
                &format!("a{i}"),
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: format!("[{},0,100,60]", i * 120),
                    seed: (i + 1) as i32,
                    filled: true,
                    text: Some(format!("shape {i}")),
                },
                (i + 3) as u64,
            )?;
        }

        let snap0 = page.read_page_snapshot_arc()?;
        let arc0_ptr = Arc::as_ptr(&snap0);
        let els0_ptr = match &snap0.block("surf").unwrap().content {
            BlockContent::Surface { elements, .. } => elements.as_ptr(),
            _ => panic!("expected surface"),
        };
        drop(snap0);

        // 1. Single-element xywh edit hits in-place Arc::get_mut AND in-place surface element patch.
        page.set_surface_element_field(
            "surf",
            "s2",
            "xywh",
            SessionValue::Any(Any::String("[250,40,100,60]".into())),
            10,
        )?;
        let snap1 = page.read_page_snapshot_arc()?;
        assert_eq!(Arc::as_ptr(&snap1), arc0_ptr, "must reuse Arc in place");
        let els1_ptr = match &snap1.block("surf").unwrap().content {
            BlockContent::Surface { elements, .. } => elements.as_ptr(),
            _ => panic!("expected surface"),
        };
        assert_eq!(
            els1_ptr, els0_ptr,
            "single-element patch must mutate Vec in place without cloning surface"
        );
        assert_eq!(*snap1, page.read_page_snapshot_uncached()?);
        drop(snap1);

        // 2. Interleaved read_page_title and read_searchable_page_snapshot preserve assembled dirty patch.
        page.set_surface_element_field(
            "surf",
            "s1",
            "xywh",
            SessionValue::Any(Any::String("[15,25,100,60]".into())),
            20,
        )?;
        assert_eq!(page.read_page_title()?, Some("Surface Inc".into()));
        let _ = page.read_searchable_page_snapshot()?;
        let snap2 = page.read_page_snapshot_arc()?;
        assert_eq!(Arc::as_ptr(&snap2), arc0_ptr);
        assert_eq!(*snap2, page.read_page_snapshot_uncached()?);
        drop(snap2);

        // 3. Whole-block dirty -> local element dirty must NOT downgrade from whole-block dirty.
        page.set_block_prop("surf", "prop:customFlag", SessionValue::Any(Any::True), 30)?;
        page.set_surface_element_field(
            "surf",
            "s3",
            "xywh",
            SessionValue::Any(Any::String("[400,50,100,60]".into())),
            31,
        )?;
        assert!(
            !page
                .snapshot_cache_mut()
                .dirty_surface_elements
                .contains_key("surf"),
            "whole-block dirty surface must not downgrade to element-only patch"
        );
        let snap3 = page.read_page_snapshot_arc()?;
        assert_eq!(Arc::as_ptr(&snap3), arc0_ptr);
        assert_eq!(
            snap3.block("surf").unwrap().props.get("prop:customFlag"),
            Some(&json!(true))
        );
        assert_eq!(*snap3, page.read_page_snapshot_uncached()?);
        drop(snap3);

        // 4. Local element dirty -> whole-block dirty upgrades cleanly.
        page.set_surface_element_field(
            "surf",
            "s2",
            "xywh",
            SessionValue::Any(Any::String("[260,45,100,60]".into())),
            40,
        )?;
        assert!(
            page.snapshot_cache_mut()
                .dirty_surface_elements
                .contains_key("surf")
        );
        page.set_block_prop("surf", "prop:customFlag", SessionValue::Any(Any::False), 41)?;
        assert!(
            !page
                .snapshot_cache_mut()
                .dirty_surface_elements
                .contains_key("surf")
        );
        let snap4 = page.read_page_snapshot_arc()?;
        assert_eq!(Arc::as_ptr(&snap4), arc0_ptr);
        assert_eq!(*snap4, page.read_page_snapshot_uncached()?);
        drop(snap4);

        // 5. z-order index change falls back to single-block patch and matches uncached.
        page.set_surface_element_field(
            "surf",
            "s1",
            "index",
            SessionValue::Any(Any::String("z9".into())),
            50,
        )?;
        let snap5 = page.read_page_snapshot_arc()?;
        assert_eq!(Arc::as_ptr(&snap5), arc0_ptr);
        assert_eq!(*snap5, page.read_page_snapshot_uncached()?);
        drop(snap5);

        // 6. Membership change (add + delete) falls back cleanly and matches uncached.
        page.add_surface_element(
            "surf",
            "s4",
            "b0",
            SurfaceElementSpec::Shape {
                shape_type: "ellipse".into(),
                xywh: "[500,0,80,80]".into(),
                seed: 4,
                filled: true,
                text: Some("added".into()),
            },
            60,
        )?;
        let snap6 = page.read_page_snapshot_arc()?;
        assert_eq!(*snap6, page.read_page_snapshot_uncached()?);
        drop(snap6);
        page.remove_surface_element("surf", "s4", 65)?;
        let snap6b = page.read_page_snapshot_arc()?;
        assert_eq!(*snap6b, page.read_page_snapshot_uncached()?);
        drop(snap6b);

        // 7. Mindmap presence forces fallback to single-block patch (runs project_mindmap_owners).
        page.add_surface_element(
            "surf",
            "mm1",
            "c0",
            SurfaceElementSpec::Mindmap {
                seed: 5,
                layout_type: 0,
                style: 1,
                children: vec![(
                    "s1".into(),
                    MindmapNodeSpec {
                        index: "a0".into(),
                        parent: None,
                        collapsed: false,
                    },
                )],
            },
            70,
        )?;
        let snap7 = page.read_page_snapshot_arc()?;
        assert_eq!(*snap7, page.read_page_snapshot_uncached()?);
        drop(snap7);
        page.set_surface_element_field(
            "surf",
            "s2",
            "xywh",
            SessionValue::Any(Any::String("[270,50,100,60]".into())),
            75,
        )?;
        let snap7b = page.read_page_snapshot_arc()?;
        assert_eq!(*snap7b, page.read_page_snapshot_uncached()?);
        drop(snap7b);

        // 8. Undo / redo parity against uncached reads.
        page.stop_capturing()?;
        page.set_surface_element_field(
            "surf",
            "s2",
            "xywh",
            SessionValue::Any(Any::String("[310,80,100,60]".into())),
            90,
        )?;
        page.stop_capturing()?;
        let _ = page.read_page_snapshot_arc()?;
        assert!(page.undo()?.is_some());
        assert_eq!(
            *page.read_page_snapshot_arc()?,
            page.read_page_snapshot_uncached()?
        );
        assert!(page.redo()?.is_some());
        assert_eq!(
            *page.read_page_snapshot_arc()?,
            page.read_page_snapshot_uncached()?
        );
        Ok(())
    }

    #[test]
    fn multi_dirty_partial_patch_fallback_preserves_all_updates() -> DocResult {
        let mut page = seed_rich_page(61)?;
        page.add_block(
            "a-first-para",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Original".into(),
            },
            Some("note"),
            Some(0),
            20,
        )?;
        let _ = page.read_page_snapshot_arc()?;

        // In one transaction, edit "a-first-para" (sorts before "l2" in BTreeSet, succeeds in
        // try_patch_assembled and moves into prev_snap) and change "l2" prop:order (returns false
        // in try_patch_assembled, forcing needs_rebuild + reclaim_from_prev).
        page.structural_edit(30, |tx| {
            tx.insert_text("a-first-para", "prop:text", 8, " updated", 30)?;
            tx.set_block_prop("l2", "prop:order", SessionValue::Any(Any::Integer(9)), 30)?;
            Ok(())
        })?;

        let snap = assert_matches_uncached(&page, "multi-dirty partial patch fallback")?;
        match &snap.block("a-first-para").unwrap().content {
            BlockContent::Paragraph { text, .. } => assert_eq!(text.plain, "Original updated"),
            _ => panic!("expected paragraph"),
        }
        match &snap.block("l2").unwrap().content {
            BlockContent::List { numbered_index, .. } => assert_eq!(*numbered_index, Some(9)),
            _ => panic!("expected list"),
        }
        assert!(matches!(
            page.snapshot_cache_mut().leaves["a-first-para"].payload,
            LeafPayload::InAssembled
        ));
        Ok(())
    }

    #[test]
    fn detached_numbered_list_clears_numbered_index_on_exclusive_and_shared_rebuild() -> DocResult {
        for hold_shared_arc in [false, true] {
            let mut page = seed_rich_page(62)?;
            let mut peer = PageDocSession::new(page.guid(), 162)?;
            peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
            let sv = page.encode_state_vector_v1()?;

            let initial = page.read_page_snapshot_arc()?;
            match &initial.block("l2").unwrap().content {
                BlockContent::List { numbered_index, .. } => assert_eq!(*numbered_index, Some(2)),
                _ => panic!("expected list"),
            }
            let held = hold_shared_arc.then(|| Arc::clone(&initial));
            drop(initial);

            // Detach "l2" from "note"'s sys:children on peer without deleting "l2" from blocks.
            let note_children =
                TypeTarget::Path(TypePath::root("blocks").key("note").key("sys:children"));
            let children = peer.inner().read_array(&note_children)?;
            let l2_pos = children
                .iter()
                .position(|v| matches!(v, SessionReadValue::Any(Any::String(s)) if s == "l2"))
                .expect("l2 in note children");
            peer.inner_mut()
                .array_remove(&note_children, l2_pos as u64, 1)?;
            let diff = peer.encode_diff_v1(&sv)?;
            page.apply_remote_update_v1(&diff)?;

            // Cache must remain warm with "l2" still InAssembled before rebuild.
            assert!(page.snapshot_cache_mut().is_initialized());
            assert!(matches!(
                page.snapshot_cache_mut().leaves["l2"].payload,
                LeafPayload::InAssembled
            ));

            let rebuilt = page.read_page_snapshot_arc()?;
            assert_eq!(*rebuilt, page.read_page_snapshot_uncached()?);
            let detached_l2 = rebuilt
                .detached
                .iter()
                .find(|n| n.id == "l2")
                .expect("l2 must be detached");
            match &detached_l2.content {
                BlockContent::List { numbered_index, .. } => assert_eq!(*numbered_index, None),
                _ => panic!("expected list"),
            }
            if let Some(old) = held {
                match &old.block("l2").unwrap().content {
                    BlockContent::List { numbered_index, .. } => {
                        assert_eq!(*numbered_index, Some(2));
                    }
                    _ => panic!("expected list"),
                }
            }
        }
        Ok(())
    }

    #[test]
    fn shared_arc_add_delete_and_max_depth_cutoff_roundtrip_preserve_all_blocks() -> DocResult {
        let mut page = PageDocSession::new("doc:deep-shared", 63)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Deep".into(),
            },
            None,
            None,
            1,
        )?;
        let mut parent = "root".to_string();
        for depth in 1..=MAX_BLOCK_DEPTH {
            let id = format!("d-{depth:03}");
            page.add_block(
                &id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("node {depth}"),
                },
                Some(&parent),
                None,
                (depth + 1) as u64,
            )?;
            parent = id;
        }
        let held0 = page.read_page_snapshot_arc()?;
        let held0_copy = (*held0).clone();
        assert_eq!(*held0, page.read_page_snapshot_uncached()?);

        // Push a child beyond MAX_BLOCK_DEPTH under held Arc, plus add/delete sibling.
        let deep_leaf = format!("d-{MAX_BLOCK_DEPTH:03}");
        page.add_block(
            "d-overflow",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "beyond max depth".into(),
            },
            Some(&deep_leaf),
            None,
            500,
        )?;
        page.add_block(
            "temp-sib",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "temp".into(),
            },
            Some("root"),
            None,
            501,
        )?;
        let held1 = page.read_page_snapshot_arc()?;
        assert_eq!(*held0, held0_copy, "held Arc 0 must stay immutable");
        assert_eq!(*held1, page.read_page_snapshot_uncached()?);
        assert!(held1.detached.iter().any(|n| n.id == "d-overflow"));
        let held1_copy = (*held1).clone();

        // Pull "d-overflow" back under root and delete "temp-sib" while both old Arcs are held.
        page.reparent_block("d-overflow", &deep_leaf, "root", 0, 502)?;
        page.delete_block_subtree("root", "temp-sib", 503)?;
        let snap2 = page.read_page_snapshot_arc()?;
        assert_eq!(*held0, held0_copy, "held Arc 0 must stay immutable");
        assert_eq!(*held1, held1_copy, "held Arc 1 must stay immutable");
        assert_eq!(*snap2, page.read_page_snapshot_uncached()?);
        assert!(snap2.detached.is_empty());
        assert!(snap2.block("d-overflow").is_some());
        assert!(snap2.block("temp-sib").is_none());
        Ok(())
    }

    #[test]
    fn interleaved_whole_block_title_surface_element_and_searchable_avoid_drifted_redecode()
    -> DocResult {
        let mut page = seed_rich_page(64)?;
        let _ = page.read_page_snapshot_arc()?;
        assert!(matches!(
            page.snapshot_cache_mut().leaves["surface"].payload,
            LeafPayload::InAssembled
        ));

        // 1. Whole-block property edit on surface.
        page.set_block_prop(
            "surface",
            "prop:customFlag",
            SessionValue::Any(Any::String("kept".into())),
            100,
        )?;
        // 2. read_page_title refreshes dirty_blocks -> surface re-decoded as Owned.
        assert_eq!(page.read_page_title()?, Some("Cache Parity".into()));
        assert!(matches!(
            page.snapshot_cache_mut().leaves["surface"].payload,
            LeafPayload::Owned { .. }
        ));
        assert!(page.snapshot_cache_mut().dirty_blocks.is_empty());

        // 3. Add a new surface element (membership_changed = true) and edit existing element.
        page.add_surface_element(
            "surface",
            "s-added",
            "b5",
            SurfaceElementSpec::Shape {
                shape_type: "ellipse".into(),
                xywh: "[30,30,50,50]".into(),
                seed: 9,
                filled: true,
                text: Some("New shape".into()),
            },
            110,
        )?;
        // 4. Interleaved read_searchable_page_snapshot must NOT consume dirty_surface_elements
        //    or trigger a false `drifted` whole-block re-decode.
        let searchable = page.read_searchable_page_snapshot()?;
        let mut cold = PageDocSession::new(page.guid(), 164)?;
        cold.apply_remote_update_v1(&page.encode_update_v1()?)?;
        assert_eq!(searchable, cold.read_searchable_page_snapshot()?);
        {
            let cache = page.snapshot_cache_mut();
            assert!(
                cache.dirty_blocks.is_empty(),
                "searchable read must not trigger drifted whole-block dirty on surface"
            );
            assert!(cache.dirty_surface_elements.contains_key("surface"));
            assert!(matches!(
                cache.leaves["surface"].payload,
                LeafPayload::Owned { .. }
            ));
        }

        // 5. Full read preserves both the whole-block prop and the new surface element.
        let full = assert_matches_uncached(&page, "interleaved surface sequence")?;
        let surf = full.block("surface").unwrap();
        assert_eq!(surf.props.get("prop:customFlag"), Some(&json!("kept")));
        match &surf.content {
            BlockContent::Surface { elements, .. } => {
                assert!(elements.iter().any(|el| el.id == "s-added"));
            }
            _ => panic!("expected surface"),
        }
        assert!(matches!(
            page.snapshot_cache_mut().leaves["surface"].payload,
            LeafPayload::InAssembled
        ));
        Ok(())
    }

    #[test]
    fn mindmap_full_lifecycle_transitions_between_in_assembled_and_owned() -> DocResult {
        use crate::schema::MindmapNodeSpec;

        let mut page = seed_rich_page(65)?;
        let initial = page.read_page_snapshot_arc()?;
        assert!(matches!(
            page.snapshot_cache_mut().leaves["surface"].payload,
            LeafPayload::InAssembled
        ));
        drop(initial);

        let mm_spec = |root_id: &str| SurfaceElementSpec::Mindmap {
            seed: 1,
            style: 1,
            layout_type: 0,
            children: vec![
                (
                    root_id.into(),
                    MindmapNodeSpec {
                        index: "a0".into(),
                        parent: None,
                        collapsed: false,
                    },
                ),
                (
                    "s1".into(),
                    MindmapNodeSpec {
                        index: "a1".into(),
                        parent: Some(root_id.into()),
                        collapsed: false,
                    },
                ),
            ],
        };

        // 0 -> 2 conflicting mindmaps in one transaction.
        page.stop_capturing()?;
        page.structural_edit(100, |tx| {
            tx.add_surface_element("surface", "mm-a", "c0", mm_spec("root-a"), 100)?;
            tx.add_surface_element("surface", "mm-b", "c1", mm_spec("root-b"), 100)?;
            Ok(())
        })?;
        let snap_two = page.read_page_snapshot_arc()?;
        assert_eq!(*snap_two, page.read_page_snapshot_uncached()?);
        assert!(matches!(
            page.snapshot_cache_mut().leaves["surface"].payload,
            LeafPayload::Owned { .. }
        ));
        let _ = page.read_searchable_page_snapshot()?;

        // Delete winner "mm-a" while holding external Arc -> loser "mm-b" recovers "s1".
        page.stop_capturing()?;
        page.remove_surface_element("surface", "mm-a", 200)?;
        let snap_one = page.read_page_snapshot_arc()?;
        assert_eq!(*snap_one, page.read_page_snapshot_uncached()?);
        assert!(matches!(
            page.snapshot_cache_mut().leaves["surface"].payload,
            LeafPayload::Owned { .. }
        ));
        let has_s1 = |snap: &PageSnapshot, mm_id: &str| {
            match &snap.block("surface").unwrap().content
        {
            BlockContent::Surface { elements, .. } => elements.iter().any(|el| {
                el.id == mm_id
                    && matches!(&el.kind, crate::read::SurfaceElementKind::Mindmap(m) if m.nodes.contains_key("s1"))
            }),
            _ => false,
        }
        };
        assert!(has_s1(&snap_two, "mm-a") && !has_s1(&snap_two, "mm-b"));
        assert!(has_s1(&snap_one, "mm-b"));
        drop(snap_two);
        drop(snap_one);

        // Undo restores "mm-a" as winner; redo deletes it again.
        assert!(page.undo()?.is_some());
        let after_undo = assert_matches_uncached(&page, "mindmap undo winner delete")?;
        assert!(has_s1(&after_undo, "mm-a") && !has_s1(&after_undo, "mm-b"));
        assert!(page.redo()?.is_some());
        let after_redo = assert_matches_uncached(&page, "mindmap redo winner delete")?;
        assert!(has_s1(&after_redo, "mm-b"));

        // Delete last mindmap -> back to 0 mindmaps -> returns to InAssembled!
        page.stop_capturing()?;
        page.remove_surface_element("surface", "mm-b", 300)?;
        let _ = assert_matches_uncached(&page, "mindmap back to zero")?;
        assert!(matches!(
            page.snapshot_cache_mut().leaves["surface"].payload,
            LeafPayload::InAssembled
        ));

        // Undo brings "mm-b" back -> back to Owned.
        assert!(page.undo()?.is_some());
        let _ = assert_matches_uncached(&page, "mindmap undo back to one")?;
        assert!(matches!(
            page.snapshot_cache_mut().leaves["surface"].payload,
            LeafPayload::Owned { .. }
        ));
        Ok(())
    }

    #[test]
    fn read_only_bypasses_read_in_assembled_payloads_and_fail_closed_when_missing() -> DocResult {
        let mut page = seed_rich_page(66)?;
        // Add a lexicographically smaller detached affine:page block.
        page.add_block(
            "a-detached-page",
            BlockSpec::Page {
                title: "Detached Lex First".into(),
            },
            None,
            None,
            20,
        )?;
        let _ = page.read_page_snapshot_arc()?;
        {
            let cache = page.snapshot_cache_mut();
            assert!(matches!(
                cache.leaves["a-detached-page"].payload,
                LeafPayload::InAssembled
            ));
            assert!(matches!(
                cache.leaves["root"].payload,
                LeafPayload::InAssembled
            ));
            assert!(matches!(
                cache.leaves["db"].payload,
                LeafPayload::InAssembled
            ));
            assert!(matches!(
                cache.leaves["r1"].payload,
                LeafPayload::InAssembled
            ));
        }

        let mut cold = PageDocSession::new(page.guid(), 166)?;
        cold.apply_remote_update_v1(&page.encode_update_v1()?)?;

        // Hot InAssembled reads match cold reads.
        assert_eq!(page.read_page_title()?, Some("Detached Lex First".into()));
        assert_eq!(page.read_page_title()?, cold.read_page_title()?);
        assert_eq!(
            page.read_searchable_page_snapshot()?,
            cold.read_searchable_page_snapshot()?
        );

        // Remove assembled snapshot while leaves remain InAssembled -> both bypasses fail closed
        // to direct y-octo reads instead of returning wrong or empty data.
        page.snapshot_cache_mut().assembled = None;
        assert_eq!(page.read_page_title()?, Some("Detached Lex First".into()));
        assert_eq!(
            page.read_searchable_page_snapshot()?,
            cold.read_searchable_page_snapshot()?
        );
        Ok(())
    }

    #[test]
    fn leaf_payload_is_pointer_sized_and_trimmed_props_preserve_corrupt_and_unknown_keys()
    -> DocResult {
        assert_eq!(
            std::mem::size_of::<LeafPayload>(),
            std::mem::size_of::<usize>(),
            "boxed LeafPayload::Owned must niche-optimize to pointer size"
        );
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<CachedLeafBlock>(), 32);
        let mut page = PageDocSession::new("doc:trim-props", 211)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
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
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 3)?;
        page.add_block(
            "p-clean",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H2,
                text: "Clean".into(),
            },
            Some("note"),
            None,
            4,
        )?;
        page.add_block(
            "p-corrupt",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Corrupt".into(),
            },
            Some("note"),
            None,
            5,
        )?;
        page.set_block_prop(
            "p-corrupt",
            "prop:type",
            SessionValue::Any(Any::String("future-kind".into())),
            6,
        )?;
        page.set_block_prop(
            "p-corrupt",
            "prop:collapsed",
            SessionValue::Any(Any::Integer(7)),
            7,
        )?;
        page.set_block_prop(
            "p-corrupt",
            "prop:textAlign",
            SessionValue::Any(Any::String("justify".into())),
            8,
        )?;
        page.set_block_prop(
            "p-corrupt",
            "prop:customExt",
            SessionValue::Any(Any::String("keep".into())),
            9,
        )?;
        page.add_block(
            "l-clean",
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: "Item".into(),
                checked: false,
                order: Some(3),
            },
            Some("note"),
            None,
            10,
        )?;
        page.add_block(
            "l-corrupt",
            BlockSpec::List {
                list_type: ListType::Todo,
                text: "BadOrder".into(),
                checked: true,
                order: None,
            },
            Some("note"),
            None,
            11,
        )?;
        page.set_block_prop(
            "l-corrupt",
            "prop:order",
            SessionValue::Any(Any::Float64(1.5.into())),
            12,
        )?;
        page.add_block(
            "lx-clean",
            BlockSpec::Latex {
                latex: "a+b".into(),
            },
            Some("note"),
            None,
            13,
        )?;
        page.add_block(
            "lx-corrupt",
            BlockSpec::Latex {
                latex: String::new(),
            },
            Some("note"),
            None,
            14,
        )?;
        page.set_block_prop(
            "lx-corrupt",
            "prop:latex",
            SessionValue::Any(Any::Integer(9)),
            15,
        )?;
        page.add_block(
            "code",
            BlockSpec::Code {
                text: "fn f() {}".into(),
                language: Some("rust".into()),
                caption: "cap".into(),
            },
            Some("note"),
            None,
            16,
        )?;
        page.add_block(
            "callout",
            BlockSpec::Callout {
                icon: "\u{1F4A1}".into(),
                background_color: Some("blue".into()),
            },
            Some("note"),
            None,
            17,
        )?;
        page.add_block(
            "frame",
            BlockSpec::Frame {
                title: "F1".into(),
                xywh: Some("[0,0,100,100]".into()),
                presentation_index: Some("a0".into()),
            },
            Some("root"),
            None,
            18,
        )?;
        page.add_surface_element(
            "surface",
            "s1",
            "a0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[0,0,50,50]".into(),
                seed: 1,
                filled: false,
                text: Some("S1".into()),
            },
            19,
        )?;

        let snap = assert_matches_uncached(&page, "trimmed props initial")?;
        assert!(snap.block("root").unwrap().props.is_empty());
        assert!(snap.block("p-clean").unwrap().props.is_empty());
        assert!(snap.block("l-clean").unwrap().props.is_empty());
        assert!(
            !snap
                .block("lx-clean")
                .unwrap()
                .props
                .contains_key("prop:latex")
        );

        let pc = snap.block("p-corrupt").unwrap();
        assert_eq!(pc.props["prop:type"], json!("future-kind"));
        assert_eq!(pc.props["prop:collapsed"], json!(7));
        assert_eq!(pc.props["prop:textAlign"], json!("justify"));
        assert_eq!(pc.props["prop:customExt"], json!("keep"));
        assert!(!pc.props.contains_key("prop:text"));

        let lc = snap.block("l-corrupt").unwrap();
        assert_eq!(lc.props["prop:order"], json!(1.5));
        assert!(!lc.props.contains_key("prop:text"));
        assert!(!lc.props.contains_key("prop:checked"));

        assert_eq!(
            snap.block("lx-corrupt").unwrap().props["prop:latex"],
            json!(9)
        );
        let code = snap.block("code").unwrap();
        assert!(code.props.contains_key("prop:text"));
        assert_eq!(code.props["prop:language"], json!("rust"));
        assert_eq!(code.props["prop:caption"], json!("cap"));
        let callout = snap.block("callout").unwrap();
        assert!(!callout.props.contains_key("prop:text"));
        assert!(callout.props.contains_key("prop:icon"));
        assert!(callout.props.contains_key("prop:backgroundColorName"));
        let frame = snap.block("frame").unwrap();
        assert!(!frame.props.contains_key("prop:title"));
        assert_eq!(frame.props["prop:xywh"], json!("[0,0,100,100]"));

        // Single-element surface patch works without props["prop:elements"]["value"].
        page.splice_surface_element_text("surface", "s1", "text", 2, 0, "!", 20)?;
        let patched = assert_matches_uncached(&page, "surface patch without value map")?;
        let BlockContent::Surface { elements, .. } = &patched.block("surface").unwrap().content
        else {
            panic!("expected surface");
        };
        assert_eq!(elements[0].props["text"], json!([{ "insert": "S1!" }]));

        // Non-Map entry `7` under prop:elements.value is sparsely preserved as raw `7` in materialized_props.
        let value_map = TypeTarget::Path(
            TypePath::root("blocks")
                .key("surface")
                .key("prop:elements")
                .key("value"),
        );
        page.inner_mut().map_set(
            &value_map,
            "bad-num".into(),
            SessionValue::Any(Any::Integer(7)),
        )?;
        let bad_snap = assert_matches_uncached(&page, "sparse non-map surface element")?;
        let bad_surface = bad_snap.block("surface").unwrap();
        assert_eq!(
            bad_surface.props["prop:elements"]["value"]["bad-num"],
            json!(7)
        );
        let mat_surface = bad_snap.materialized_props(bad_surface);
        assert_eq!(mat_surface["prop:elements"]["value"]["bad-num"], json!(7));
        assert!(mat_surface["prop:elements"]["value"]["s1"].is_object());

        // Standard document produces empty non_standard_flags (0 extra heap memory).
        let mut std_page = PageDocSession::new("doc:std-zero-meta", 212)?;
        std_page.add_block("root", BlockSpec::Page { title: "S".into() }, None, None, 1)?;
        std_page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )?;
        std_page.add_block("surface", BlockSpec::Surface, Some("root"), None, 3)?;
        std_page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Hi".into(),
            },
            Some("note"),
            None,
            4,
        )?;
        let std_snap = assert_matches_uncached(&std_page, "standard empty non_standard_flags")?;
        assert!(
            std_snap
                .lookup
                .trimmed
                .as_deref()
                .unwrap()
                .non_standard_flags
                .is_empty()
        );

        // Surface prop:elements 3-state parity (missing vs empty Y.Map {} vs { value: {} })
        // and List prop:order BigInt64(2^53 + 1) exact 64-bit preservation.
        let mut edge = PageDocSession::new("doc:r3-edge", 213)?;
        edge.add_block("root", BlockSpec::Page { title: "E".into() }, None, None, 1)?;
        edge.add_raw_block(
            "surf-missing",
            "affine:surface",
            5,
            vec![],
            Some("root"),
            None,
            2,
        )?;
        edge.add_raw_block(
            "surf-empty-outer",
            "affine:surface",
            5,
            vec![("prop:elements".into(), SessionValue::Map(vec![]))],
            Some("root"),
            None,
            3,
        )?;
        edge.add_raw_block(
            "surf-empty-val",
            "affine:surface",
            5,
            vec![(
                "prop:elements".into(),
                SessionValue::Map(vec![("value".into(), SessionValue::Map(vec![]))]),
            )],
            Some("root"),
            None,
            4,
        )?;
        edge.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            5,
        )?;
        edge.add_block(
            "list-bigint",
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: "Big".into(),
                checked: false,
                order: None,
            },
            Some("note"),
            None,
            6,
        )?;
        const EXACT_I64: i64 = 9_007_199_254_740_993;
        edge.set_block_prop(
            "list-bigint",
            "prop:order",
            SessionValue::Any(Any::BigInt64(EXACT_I64)),
            7,
        )?;
        let edge_snap = assert_matches_uncached(&edge, "r3 surface 3-state and bigint64 order")?;
        let exported = edge.export_doc_json()?;
        for id in [
            "surf-missing",
            "surf-empty-outer",
            "surf-empty-val",
            "list-bigint",
        ] {
            let node = edge_snap.block(id).unwrap();
            let mat = edge_snap.materialized_props(node);
            let exp: BTreeMap<String, JsonValue> = exported["blocks"][id]
                .as_object()
                .unwrap()
                .iter()
                .filter(|(k, _)| k.starts_with("prop:"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            assert_eq!(mat, exp, "materialized_props mismatch for {id}");
        }
        assert!(
            !edge_snap
                .block("surf-missing")
                .unwrap()
                .props
                .contains_key("prop:elements")
        );
        assert_eq!(
            edge_snap.block("surf-empty-outer").unwrap().props["prop:elements"],
            json!({})
        );
        assert!(edge_snap.block("surf-empty-val").unwrap().props.is_empty());
        assert_eq!(
            edge_snap
                .materialized_props(edge_snap.block("list-bigint").unwrap())
                .get("prop:order"),
            Some(&json!(EXACT_I64))
        );
        Ok(())
    }

    #[test]
    fn multi_page_root_selection_matches_uncached_and_searchable() -> DocResult {
        let mut page = PageDocSession::new("multi-page-order", 71)?;
        let blocks = TypeTarget::Path(TypePath::root("blocks"));
        for (page_id, title, note_id, para_id, text) in [
            ("page-z", "Zeta", "note-z", "para-z", "zeta body"),
            ("page-m", "Mid", "note-m", "para-m", "mid body"),
            ("page-a", "Alpha", "note-a", "para-a", "alpha body"),
        ] {
            page.inner_mut().map_set(
                &blocks,
                page_id.into(),
                SessionValue::Map(vec![
                    (
                        "sys:flavour".into(),
                        SessionValue::Any(Any::String("affine:page".into())),
                    ),
                    (
                        "prop:title".into(),
                        SessionValue::Any(Any::String(title.into())),
                    ),
                    (
                        "sys:children".into(),
                        SessionValue::Array(vec![SessionValue::Any(Any::String(note_id.into()))]),
                    ),
                ]),
            )?;
            page.inner_mut().map_set(
                &blocks,
                note_id.into(),
                SessionValue::Map(vec![
                    (
                        "sys:flavour".into(),
                        SessionValue::Any(Any::String("affine:note".into())),
                    ),
                    (
                        "sys:children".into(),
                        SessionValue::Array(vec![SessionValue::Any(Any::String(para_id.into()))]),
                    ),
                ]),
            )?;
            page.inner_mut().map_set(
                &blocks,
                para_id.into(),
                SessionValue::Map(vec![
                    (
                        "sys:flavour".into(),
                        SessionValue::Any(Any::String("affine:paragraph".into())),
                    ),
                    (
                        "prop:type".into(),
                        SessionValue::Any(Any::String("text".into())),
                    ),
                    (
                        "prop:text".into(),
                        SessionValue::Any(Any::String(text.into())),
                    ),
                    ("sys:children".into(), SessionValue::Array(vec![])),
                ]),
            )?;
        }

        let cold_searchable = page.read_searchable_page_snapshot()?;
        let cached = assert_matches_uncached(&page, "multi-page root selection")?;
        let warm_searchable = page.read_searchable_page_snapshot()?;

        assert_eq!(cached.root.as_ref().unwrap().id, "page-a");
        assert_eq!(cold_searchable.root.as_ref().unwrap().id, "page-a");
        assert_eq!(warm_searchable.root.as_ref().unwrap().id, "page-a");
        assert_eq!(warm_searchable, cold_searchable);
        Ok(())
    }

    #[test]
    fn detached_subtrees_and_cycles_keep_lexicographic_order_matching_uncached() -> DocResult {
        let mut page = PageDocSession::new("detached-order", 72)?;
        let blocks = TypeTarget::Path(TypePath::root("blocks"));
        for (id, flavour, children) in [
            ("z-solo", "affine:divider", &[][..]),
            ("m-island", "affine:divider", &["m-child"]),
            ("m-child", "affine:divider", &[]),
            ("z-cyc-b", "affine:divider", &["z-cyc-a"]),
            ("z-cyc-a", "affine:divider", &["z-cyc-b"]),
            ("p-root", "affine:page", &["p-note"]),
            ("p-note", "affine:note", &[]),
            ("a-island", "affine:divider", &["a-child"]),
            ("a-child", "affine:divider", &[]),
            ("k-solo", "affine:divider", &[]),
            ("c-cyc-b", "affine:divider", &["c-cyc-a"]),
            ("c-cyc-a", "affine:divider", &["c-cyc-b"]),
            ("d-solo", "affine:divider", &[]),
        ] {
            page.inner_mut().map_set(
                &blocks,
                id.into(),
                SessionValue::Map(vec![
                    (
                        "sys:flavour".into(),
                        SessionValue::Any(Any::String(flavour.into())),
                    ),
                    (
                        "sys:children".into(),
                        SessionValue::Array(
                            children
                                .iter()
                                .map(|child| SessionValue::Any(Any::String((*child).into())))
                                .collect(),
                        ),
                    ),
                ]),
            )?;
        }

        let cached = assert_matches_uncached(&page, "detached subtrees and cycles")?;
        let uncached = page.read_page_snapshot_uncached()?;
        let exported = page.export_doc_json()?;
        let mut replay = PageDocSession::new("detached-order", 73)?;
        replay.apply_remote_update_v1(&page.encode_update_v1()?)?;
        assert_eq!(exported, replay.export_doc_json()?);
        assert_eq!(cached.root.as_ref().unwrap().id, "p-root");
        let detached_ids: Vec<&str> = cached.detached.iter().map(|n| n.id.as_str()).collect();
        let uncached_ids: Vec<&str> = uncached.detached.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            detached_ids,
            [
                "a-island", "d-solo", "k-solo", "m-island", "z-solo", "c-cyc-a", "z-cyc-a"
            ]
        );
        assert_eq!(detached_ids, uncached_ids);
        Ok(())
    }
}
