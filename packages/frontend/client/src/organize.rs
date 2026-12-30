//! Read-only sanitized folder forest (`db$folders`) with `revision`-keyed caching.
//!
//! Enforces strict graph hygiene:
//! - Returns [`FolderForestState::Unresolved`] whenever `!folders_resolved`.
//! - Resolves each ancestor chain once, without recursion, with depth cap [`MAX_FOLDER_DEPTH`] (`64`).
//! - Drops entire corrupted branches (cycles, dangling `parent_id`, non-`"folder"` ancestors,
//!   or tombstoned breaks) so they never inflate a document's valid placement count `M`.
//! - Deduplicates duplicate leaf links pointing to the same `doc_id` under the same `parent_id`,
//!   while preserving distinct folders with different IDs even when they share a name.
//! - Reads the four `0.27.5` row types (`folder`, `doc`, `collection`, `tag`). Rows of any other
//!   type stay in the table untouched: no projection shows them and no plan rewrites them.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use affine_store::workspace_db::FolderRow;
use blocksuite_playground_doc::fractional_index::{generate_key_between, generate_n_keys_between};
use serde::{Deserialize, Serialize};

/// Hard depth limit when walking folder ancestor chains.
pub const MAX_FOLDER_DEPTH: usize = 64;

/// The type of a `db$folders` link row: the row's `data` holds the ID of its target.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum LinkKind {
    Doc,
    Collection,
    Tag,
}

impl LinkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Doc => "doc",
            Self::Collection => "collection",
            Self::Tag => "tag",
        }
    }

    pub fn parse(folder_type: &str) -> Option<Self> {
        match folder_type {
            "doc" => Some(Self::Doc),
            "collection" => Some(Self::Collection),
            "tag" => Some(Self::Tag),
            _ => None,
        }
    }
}

/// Whether `0.27.5` reads a row of `folder_type` (`OrganizeSupportType`). No plan deletes or
/// rewrites a row of another type.
pub fn is_organize_type(folder_type: &str) -> bool {
    folder_type == "folder" || LinkKind::parse(folder_type).is_some()
}

/// A collection or tag link of a folder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FolderLink {
    /// Stable `db$folders` row ID.
    pub link_id: String,
    pub kind: LinkKind,
    /// The collection or tag ID.
    pub target: String,
    pub index: String,
}

/// One folder segment along a sanitized ancestor chain.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderSegment {
    pub folder_id: String,
    pub name: String,
    pub index: String,
}

/// One valid placement of a document inside the sanitized folder forest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderPlacement {
    /// Stable `db$folders` leaf row ID (`type == "doc"`).
    pub link_id: String,
    pub doc_id: String,
    /// Root-to-direct-parent folder chain (non-empty for folder-mounted docs; empty for root-mounted leaf).
    pub ancestors: Vec<FolderSegment>,
    pub leaf_index: String,
}

impl FolderPlacement {
    /// Human-readable path preview joined by ` / ` (for location menus and sheets).
    pub fn display_path(&self) -> String {
        if self.ancestors.is_empty() {
            "Root".to_string()
        } else {
            self.ancestors
                .iter()
                .map(|seg| seg.name.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        }
    }
}

fn cmp_tree_order(a: &FolderPlacement, b: &FolderPlacement) -> std::cmp::Ordering {
    let key_a = a
        .ancestors
        .iter()
        .map(|seg| (seg.index.as_str(), seg.folder_id.as_str()))
        .chain(std::iter::once((a.leaf_index.as_str(), a.link_id.as_str())));
    let key_b = b
        .ancestors
        .iter()
        .map(|seg| (seg.index.as_str(), seg.folder_id.as_str()))
        .chain(std::iter::once((b.leaf_index.as_str(), b.link_id.as_str())));
    key_a.cmp(key_b)
}

/// Sanitized read-only folder forest built from a `db$folders` snapshot.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FolderForest {
    revision: u64,
    folders: BTreeMap<String, FolderRow>,
    /// Valid root folder IDs (`parent_id == None`), sorted by `(index, id)`.
    root_folder_ids: Vec<String>,
    /// Valid child folder IDs per non-empty parent folder ID, sorted by `(index, id)`.
    child_folder_ids: BTreeMap<String, Vec<String>>,
    folder_chains: BTreeMap<String, Vec<FolderSegment>>,
    /// The only copy of each placement: one slot per document in `doc_id` order, each slot
    /// sorted by tree order. Other indexes point into it by `(doc_slot, slot_index)`.
    doc_slots: Vec<Vec<FolderPlacement>>,
    placements_by_link: BTreeMap<String, (usize, usize)>,
    /// Direct document link placements per non-empty parent folder ID, sorted by
    /// `(leaf_index, link_id)`.
    doc_link_ids_by_folder: BTreeMap<String, Vec<(usize, usize)>>,
    /// Collection and tag links per valid folder, sorted by `(index, id)`.
    group_links: BTreeMap<String, Vec<FolderLink>>,
}

/// Readiness-aware folder forest projection backed by `Arc` to avoid per-frame clones.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FolderForestState {
    Unresolved,
    Ready(Arc<FolderForest>),
}

impl FolderForest {
    /// Build a sanitized [`FolderForest`] from a read-only slice of live (non-deleted) [`FolderRow`]s.
    pub fn from_rows(rows: &[FolderRow], revision: u64) -> Self {
        let by_id: HashMap<&str, &FolderRow> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
        let (folders, folder_chains) = resolve_folder_chains(rows, &by_id);

        let mut root_ids: Vec<(&str, &str)> = Vec::new();
        let mut child_ids: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
        for row in folders.values() {
            let key = (row.index.as_str(), row.id.as_str());
            match row.parent_id.as_deref() {
                None => root_ids.push(key),
                Some(parent_id) => child_ids.entry(parent_id).or_default().push(key),
            }
        }
        let sorted_ids = |mut ids: Vec<(&str, &str)>| -> Vec<String> {
            crate::sort_slice(&mut ids);
            ids.into_iter().map(|(_, id)| id.to_owned()).collect()
        };
        let root_folder_ids = sorted_ids(root_ids);
        let child_folder_ids: BTreeMap<String, Vec<String>> = crate::collect_btree_map(
            child_ids
                .into_iter()
                .map(|(parent_id, ids)| (parent_id.to_owned(), sorted_ids(ids))),
        );

        // Collect valid `"doc"` leaf links, deduplicating identical `(parent_id, doc_id)` pairs.
        let mut doc_rows: Vec<&FolderRow> = rows
            .iter()
            .filter(|r| r.folder_type == "doc" && !r.data.trim().is_empty())
            .collect();
        crate::sort_slice_by(&mut doc_rows, |a, b| {
            a.parent_id
                .cmp(&b.parent_id)
                .then_with(|| a.index.cmp(&b.index))
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut seen_parent_doc: HashSet<(Option<&str>, &str)> = HashSet::new();
        let mut last_by_link: HashMap<&str, usize> = HashMap::new();
        let mut leaves: Vec<(&FolderRow, &[FolderSegment])> = Vec::new();
        for row in doc_rows {
            let ancestors = match row.parent_id.as_deref() {
                None => &[][..],
                // Dangling parent, cycle, non-folder parent, or depth overflow -> drop branch.
                Some(parent_id) => match folder_chains.get(parent_id) {
                    Some(chain) if chain.len() < MAX_FOLDER_DEPTH => chain.as_slice(),
                    _ => continue,
                },
            };
            if seen_parent_doc.insert((row.parent_id.as_deref(), row.data.as_str())) {
                last_by_link.insert(row.id.as_str(), leaves.len());
                leaves.push((row, ancestors));
            }
        }
        // A later row with the same link ID overwrites an earlier one.
        let leaves: Vec<_> = (leaves.into_iter().enumerate())
            .filter(|(i, (row, _))| last_by_link.get(row.id.as_str()) == Some(i))
            .map(|(_, leaf)| leaf)
            .collect();

        let mut by_doc: BTreeMap<&str, Vec<FolderPlacement>> = BTreeMap::new();
        for (row, ancestors) in &leaves {
            by_doc.entry(&row.data).or_default().push(FolderPlacement {
                link_id: row.id.clone(),
                doc_id: row.data.clone(),
                ancestors: ancestors.to_vec(),
                leaf_index: row.index.clone(),
            });
        }
        // Sort each slot before the coordinates are taken, as the sort moves placements.
        let doc_slots: Vec<Vec<FolderPlacement>> = (by_doc.into_values())
            .map(|mut slot| {
                crate::sort_slice_by(&mut slot, cmp_tree_order);
                slot
            })
            .collect();
        let placements_by_link: BTreeMap<String, (usize, usize)> =
            crate::collect_btree_map((doc_slots.iter().enumerate()).flat_map(|(d, slot)| {
                (slot.iter().enumerate()).map(move |(s, p)| (p.link_id.clone(), (d, s)))
            }));
        // `leaves` keeps the `(parent_id, index, id)` order, so each folder list is sorted.
        let mut doc_link_ids_by_folder: BTreeMap<String, Vec<(usize, usize)>> = BTreeMap::new();
        for (row, _) in &leaves {
            if let Some(parent_id) = row.parent_id.as_deref()
                && let Some(&at) = placements_by_link.get(row.id.as_str())
            {
                doc_link_ids_by_folder
                    .entry(parent_id.to_owned())
                    .or_default()
                    .push(at);
            }
        }

        // Collection and tag links mount only inside a valid folder, as `0.27.5` shows the
        // root with folders only. A second link to one target in one folder is dropped.
        let mut group_links: BTreeMap<String, Vec<FolderLink>> = BTreeMap::new();
        let mut seen_links = HashSet::new();
        let mut link_rows: Vec<(&FolderRow, LinkKind, &str)> = rows
            .iter()
            .filter(|r| !r.data.trim().is_empty())
            .filter_map(|r| {
                let kind = LinkKind::parse(&r.folder_type).filter(|k| *k != LinkKind::Doc)?;
                let parent = r.parent_id.as_deref()?;
                folder_chains
                    .get(parent)
                    .filter(|chain| chain.len() < MAX_FOLDER_DEPTH)?;
                Some((r, kind, parent))
            })
            .collect();
        crate::sort_slice_by(&mut link_rows, |a, b| {
            (&a.0.index, &a.0.id).cmp(&(&b.0.index, &b.0.id))
        });
        for (row, kind, parent) in link_rows {
            if seen_links.insert((parent, kind, row.data.as_str())) {
                group_links
                    .entry(parent.to_owned())
                    .or_default()
                    .push(FolderLink {
                        link_id: row.id.clone(),
                        kind,
                        target: row.data.clone(),
                        index: row.index.clone(),
                    });
            }
        }

        Self {
            revision,
            folders,
            root_folder_ids,
            child_folder_ids,
            folder_chains,
            doc_slots,
            placements_by_link,
            doc_link_ids_by_folder,
            group_links,
        }
    }

    fn placement_at(&self, (doc_slot, at): (usize, usize)) -> Option<&FolderPlacement> {
        self.doc_slots.get(doc_slot)?.get(at)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Valid sanitized placements of `doc_id`, sorted by tree `(index, id)` order.
    pub fn placements_for_doc(&self, doc_id: &str) -> &[FolderPlacement] {
        (self.doc_slots)
            .binary_search_by(|slot| slot.first().map_or("", |p| p.doc_id.as_str()).cmp(doc_id))
            .ok()
            .and_then(|doc_slot| self.doc_slots.get(doc_slot))
            .map_or(&[], Vec::as_slice)
    }

    /// Look up one valid placement by its stable `db$folders` leaf row ID.
    pub fn placement_by_link(&self, link_id: &str) -> Option<&FolderPlacement> {
        self.placement_at(*self.placements_by_link.get(link_id)?)
    }

    /// Root-to-self folder chain for a valid folder ID.
    pub fn folder_chain(&self, folder_id: &str) -> Option<&[FolderSegment]> {
        self.folder_chains.get(folder_id).map(Vec::as_slice)
    }

    /// Return all valid folder rows in deterministic `(parent_id, index, id)` order.
    pub fn list_valid_folders(&self) -> Vec<&FolderRow> {
        let mut out: Vec<&FolderRow> = self.folders.values().collect();
        crate::sort_slice_by(&mut out, |a, b| {
            a.parent_id
                .cmp(&b.parent_id)
                .then_with(|| a.index.cmp(&b.index))
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// Return direct child folders of `parent_id` (`None` for root folders) sorted by `(index, id)`.
    pub fn child_folders(&self, parent_id: Option<&str>) -> Vec<&FolderRow> {
        let ids = match parent_id {
            None => self.root_folder_ids.as_slice(),
            Some(pid) => self
                .child_folder_ids
                .get(pid)
                .map_or(&[][..], Vec::as_slice),
        };
        ids.iter().filter_map(|id| self.folders.get(id)).collect()
    }

    /// True pre-order DFS traversal of the sanitized folder tree with exact depth (`0, 1, 2, ...`).
    pub fn dfs_folders(&self) -> Vec<(&FolderRow, usize)> {
        fn walk<'a>(
            forest: &'a FolderForest,
            ids: &[String],
            depth: usize,
            out: &mut Vec<(&'a FolderRow, usize)>,
        ) {
            for id in ids {
                let Some(row) = forest.folders.get(id) else {
                    continue;
                };
                out.push((row, depth));
                if let Some(children) = forest.child_folder_ids.get(id.as_str()) {
                    walk(forest, children.as_slice(), depth + 1, out);
                }
            }
        }
        let mut out = Vec::with_capacity(self.folders.len());
        walk(self, self.root_folder_ids.as_slice(), 0, &mut out);
        out
    }

    /// The collection and tag links of `folder_id`, sorted by `(index, id)`.
    pub fn group_links_in_folder(&self, folder_id: &str) -> &[FolderLink] {
        self.group_links.get(folder_id).map_or(&[], Vec::as_slice)
    }

    /// Document placements directly in the organization root.
    pub fn root_doc_links(&self) -> impl Iterator<Item = &FolderPlacement> {
        self.doc_slots
            .iter()
            .flatten()
            .filter(|link| link.ancestors.is_empty())
    }

    /// Return all valid document placements whose direct parent folder is `folder_id`.
    pub fn doc_links_in_folder(&self, folder_id: &str) -> Vec<&FolderPlacement> {
        self.doc_link_ids_by_folder
            .get(folder_id)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|&at| self.placement_at(at))
            .collect()
    }
}

/// Where a sidebar drag drops: relative to a row of the organization tree, or onto a tag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FolderDrop<'a> {
    Before(&'a str),
    After(&'a str),
    Inside(&'a str),
    /// Add the tag to the dragged document. No folder row changes.
    Tag(&'a str),
}

impl<'a> FolderDrop<'a> {
    pub fn expanded_folder(self) -> Option<&'a str> {
        match self {
            Self::Inside(id) => Some(id),
            _ => None,
        }
    }
}

/// What a sidebar drag moves: a row of the organization tree, or a document, collection, or
/// tag from any other section of the sidebar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DropSource<'a> {
    Row(&'a str),
    Doc(&'a str),
    /// A collection or tag, which a folder links.
    Group(LinkKind, &'a str),
}

impl<'a> From<&'a String> for DropSource<'a> {
    fn from(id: &'a String) -> Self {
        Self::Row(id)
    }
}

/// Return the changed rows for a valid drop. A drop that keeps the current order can be empty.
pub fn plan_folder_drop(
    rows: &[FolderRow],
    id: &str,
    drop: FolderDrop<'_>,
) -> Option<Vec<FolderRow>> {
    let by_id: HashMap<&str, &FolderRow> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let source = *by_id.get(id)?;
    if !is_organize_type(&source.folder_type) {
        return None;
    }
    let (parent, anchor) = match drop {
        FolderDrop::Before(target) | FolderDrop::After(target) => {
            let row = by_id.get(target)?;
            if id == target || !is_organize_type(&row.folder_type) {
                return None;
            }
            (row.parent_id.as_deref(), Some(target))
        }
        FolderDrop::Inside(target) => (Some(target), None),
        FolderDrop::Tag(_) => return None,
    };
    if parent.is_none() && source.folder_type != "folder" {
        return None;
    }
    if let Some(parent) = parent {
        let chain = resolve_folder_chain(parent, &by_id)?;
        if chain.iter().any(|segment| segment.folder_id == id) || chain.len() >= MAX_FOLDER_DEPTH {
            return None;
        }
        if source.folder_type == "folder" {
            let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
            for row in rows {
                if let Some(parent) = row.parent_id.as_deref() {
                    children.entry(parent).or_default().push(&row.id);
                }
            }
            let mut pending = vec![(id, chain.len() + 1)];
            let mut seen = HashSet::new();
            while let Some((node, depth)) = pending.pop() {
                if depth > MAX_FOLDER_DEPTH || !seen.insert(node) {
                    return None;
                }
                if let Some(nodes) = children.get(node) {
                    pending.extend(nodes.iter().map(|node| (*node, depth + 1)));
                }
            }
        }
    }
    // Rows of an unknown type never take part in the order, so no plan rewrites them.
    let mut siblings: Vec<_> = rows
        .iter()
        .filter(|row| {
            row.parent_id.as_deref() == parent && row.id != id && is_organize_type(&row.folder_type)
        })
        .collect();
    if source.folder_type != "folder"
        && siblings
            .iter()
            .any(|row| row.folder_type == source.folder_type && row.data == source.data)
    {
        return None;
    }
    crate::sort_slice_by(&mut siblings, |a, b| {
        (&a.index, &a.id).cmp(&(&b.index, &b.id))
    });
    let at = match anchor {
        Some(anchor) => {
            let at = siblings.iter().position(|row| row.id == anchor)?;
            at + usize::from(matches!(drop, FolderDrop::After(_)))
        }
        None => 0,
    };
    let (before, after) = siblings.split_at(at);
    let lower = before.last().map(|row| row.index.as_str());
    let upper = after.first().map(|row| row.index.as_str());
    let parent_id = parent.map(str::to_owned);
    let key = (&source.index, &source.id);
    if source.parent_id == parent_id
        && before.last().is_none_or(|row| (&row.index, &row.id) < key)
        && after.first().is_none_or(|row| key < (&row.index, &row.id))
    {
        return Some(Vec::new());
    }
    if let Some(tied) = lower.filter(|lower| Some(*lower) == upper) {
        let start = before.partition_point(|row| row.index.as_str() < tied);
        let end = after.partition_point(|row| row.index.as_str() == tied);
        let lower = before[..start].last().map(|row| row.index.as_str());
        let upper = after.get(end).map(|row| row.index.as_str());
        let keys = generate_n_keys_between(lower, upper, at - start + end + 1).ok()?;
        let ordered = before[start..]
            .iter()
            .copied()
            .chain(std::iter::once(source))
            .chain(after[..end].iter().copied());
        return Some(
            ordered
                .zip(keys)
                .filter(|(row, index)| row.index != *index || row.parent_id != parent_id)
                .map(|(row, index)| FolderRow {
                    index,
                    parent_id: parent_id.clone(),
                    ..row.clone()
                })
                .collect(),
        );
    }

    let index = generate_key_between(lower, upper).ok()?;
    Some(vec![FolderRow {
        parent_id,
        index,
        ..source.clone()
    }])
}

/// The destination and row changes of a drop from outside the organization tree.
#[derive(Debug, PartialEq)]
pub struct FolderLinkDrop {
    pub parent: String,
    pub existing: Option<String>,
    pub rows: Vec<FolderRow>,
}

/// Move the live link already in the destination, or insert the new row `link_id`.
pub fn plan_link_drop(
    rows: &[FolderRow],
    kind: LinkKind,
    target: &str,
    link_id: &str,
    drop: FolderDrop<'_>,
) -> Option<FolderLinkDrop> {
    let parent = match drop {
        FolderDrop::Before(anchor) | FolderDrop::After(anchor) => rows
            .iter()
            .find(|row| row.id == anchor)?
            .parent_id
            .as_deref()?,
        FolderDrop::Inside(folder) => folder,
        FolderDrop::Tag(_) => return None,
    };
    let existing = rows.iter().find(|row| {
        row.folder_type == kind.as_str()
            && row.data == target
            && row.parent_id.as_deref() == Some(parent)
    });
    let changed = if let Some(existing) = existing {
        plan_folder_drop(rows, &existing.id, drop)?
    } else {
        if rows.iter().any(|row| row.id == link_id) {
            return None;
        }
        let mut linked = Vec::with_capacity(rows.len() + 1);
        linked.extend_from_slice(rows);
        linked.push(FolderRow {
            id: link_id.to_owned(),
            parent_id: None,
            data: target.to_owned(),
            folder_type: kind.as_str().to_owned(),
            index: String::new(),
        });
        plan_folder_drop(&linked, link_id, drop)?
    };
    Some(FolderLinkDrop {
        parent: parent.to_owned(),
        existing: existing.map(|row| row.id.clone()),
        rows: changed,
    })
}

/// Return the new link row `link_id` that appends the `kind` target `target` to `folder_id`
/// (`FolderNode.createLink` at `indexAt('after')`), or `None` when `folder_id` is no valid
/// folder or already links the target.
pub fn plan_create_link(
    rows: &[FolderRow],
    folder_id: &str,
    kind: LinkKind,
    target: &str,
    link_id: &str,
) -> Option<FolderRow> {
    if target.trim().is_empty()
        || rows.iter().any(|row| {
            row.parent_id.as_deref() == Some(folder_id)
                && row.folder_type == kind.as_str()
                && row.data == target
        })
    {
        return None;
    }
    let drop = rows
        .iter()
        .filter(|row| {
            row.parent_id.as_deref() == Some(folder_id) && is_organize_type(&row.folder_type)
        })
        .max_by(|a, b| (&a.index, &a.id).cmp(&(&b.index, &b.id)))
        .map_or(FolderDrop::Inside(folder_id), |last| {
            FolderDrop::After(&last.id)
        });
    let mut plan = plan_link_drop(rows, kind, target, link_id, drop)?.rows;
    plan.pop()
        .filter(|row| row.id == link_id && plan.is_empty())
}

/// Revision-keyed cache avoiding redundant forest sanitization when `db$folders` has not changed.
#[derive(Clone, Debug, Default)]
pub struct FolderForestCache {
    cached_revision: Option<u64>,
    cached: Option<Arc<FolderForest>>,
}

impl FolderForestCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return [`FolderForestState::Unresolved`] if `!folders_resolved`, otherwise return
    /// an `Arc`-shared cached or freshly sanitized [`FolderForest`] for `revision`.
    pub fn resolve(
        &mut self,
        folders_resolved: bool,
        revision: u64,
        rows: &[FolderRow],
    ) -> FolderForestState {
        if !folders_resolved {
            return FolderForestState::Unresolved;
        }
        if self.cached_revision == Some(revision)
            && let Some(forest) = &self.cached
        {
            return FolderForestState::Ready(Arc::clone(forest));
        }
        let forest = Arc::new(FolderForest::from_rows(rows, revision));
        self.cached_revision = Some(revision);
        self.cached = Some(Arc::clone(&forest));
        FolderForestState::Ready(forest)
    }
}

fn resolve_folder_chain(
    start_folder_id: &str,
    by_id: &HashMap<&str, &FolderRow>,
) -> Option<Vec<FolderSegment>> {
    let mut visited: HashSet<&str> = HashSet::new();
    let mut reversed: Vec<FolderSegment> = Vec::new();
    let mut cur_id = start_folder_id;

    loop {
        if reversed.len() >= MAX_FOLDER_DEPTH {
            return None;
        }
        if !visited.insert(cur_id) {
            // Cycle detected -> discard entire branch.
            return None;
        }
        let row = by_id.get(cur_id)?;
        if row.folder_type != "folder" {
            // Non-folder ancestor -> discard entire branch.
            return None;
        }
        reversed.push(FolderSegment {
            folder_id: row.id.clone(),
            name: row.data.clone(),
            index: row.index.clone(),
        });
        match row.parent_id.as_deref() {
            None => break,
            Some(parent_id) => {
                // Dangling parent -> discard entire branch.
                if !by_id.contains_key(parent_id) {
                    return None;
                }
                cur_id = parent_id;
            }
        }
    }

    reversed.reverse();
    Some(reversed)
}

/// The resolution mark of one folder ID in [`resolve_folder_chains`].
#[derive(Clone, Copy)]
enum Mark {
    /// On the current path, so a second visit is a cycle.
    Visiting,
    Invalid,
    Valid,
}

/// Return the valid `"folder"` rows and their root-to-self chains. Each folder ID goes on the
/// path at most once, so the work is `O(F)` and a long corrupt chain uses heap, not stack.
fn resolve_folder_chains(
    rows: &[FolderRow],
    by_id: &HashMap<&str, &FolderRow>,
) -> (
    BTreeMap<String, FolderRow>,
    BTreeMap<String, Vec<FolderSegment>>,
) {
    let mut folders = BTreeMap::new();
    let mut chains: BTreeMap<String, Vec<FolderSegment>> = BTreeMap::new();
    let mut marks: HashMap<&str, Mark> = HashMap::with_capacity(by_id.len());
    let mut path: Vec<&FolderRow> = Vec::new();
    for start in rows.iter().filter(|r| r.folder_type == "folder") {
        // Walk up until a known mark, a root, or a broken link. `Some(None)` is the root.
        let mut cur = start.id.as_str();
        let mut base: Option<Option<&str>> = loop {
            match marks.get(cur) {
                Some(Mark::Valid) => break Some(Some(cur)),
                Some(Mark::Visiting | Mark::Invalid) => break None,
                None => {}
            }
            let Some(&row) = by_id.get(cur).filter(|r| r.folder_type == "folder") else {
                break None;
            };
            marks.insert(cur, Mark::Visiting);
            path.push(row);
            match row.parent_id.as_deref() {
                None => break Some(None),
                Some(parent_id) => cur = parent_id,
            }
        };
        // Unwind from the root side, so each chain extends the chain of its parent.
        while let Some(row) = path.pop() {
            let parent_chain = match base {
                Some(None) => Some(&[][..]),
                Some(Some(id)) => chains.get(id).map(Vec::as_slice),
                None => None,
            };
            let Some(parent_chain) = parent_chain.filter(|c| c.len() < MAX_FOLDER_DEPTH) else {
                marks.insert(&row.id, Mark::Invalid);
                base = None;
                continue;
            };
            let mut chain = Vec::with_capacity(parent_chain.len() + 1);
            chain.extend_from_slice(parent_chain);
            chain.push(FolderSegment {
                folder_id: row.id.clone(),
                name: row.data.clone(),
                index: row.index.clone(),
            });
            chains.insert(row.id.clone(), chain);
            folders.insert(row.id.clone(), row.clone());
            marks.insert(&row.id, Mark::Valid);
            base = Some(Some(&row.id));
        }
    }
    (folders, chains)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: &str, parent: Option<&str>, name: &str, index: &str) -> FolderRow {
        FolderRow {
            id: id.into(),
            parent_id: parent.map(str::to_string),
            data: name.into(),
            folder_type: "folder".into(),
            index: index.into(),
        }
    }

    fn doc_link(id: &str, parent: Option<&str>, doc_id: &str, index: &str) -> FolderRow {
        FolderRow {
            id: id.into(),
            parent_id: parent.map(str::to_string),
            data: doc_id.into(),
            folder_type: "doc".into(),
            index: index.into(),
        }
    }

    #[test]
    fn forest_drops_cycles_orphans_non_folder_parents_and_dedups_same_parent_leaves() {
        let rows = vec![
            // Valid two-folder tree with same-name distinct folders.
            folder("f-root-1", None, "Projects", "a0"),
            folder("f-root-2", None, "Projects", "a1"),
            folder("f-child", Some("f-root-1"), "Mobile", "a0"),
            // Cycle: c1 -> c2 -> c1.
            folder("f-cyc-1", Some("f-cyc-2"), "Cyc1", "a0"),
            folder("f-cyc-2", Some("f-cyc-1"), "Cyc2", "a1"),
            // Dangling orphan: parent missing.
            folder("f-orphan", Some("f-missing"), "Orphan", "a0"),
            // Non-folder parent row.
            FolderRow {
                id: "f-not-folder".into(),
                parent_id: None,
                data: "tag-x".into(),
                folder_type: "tag".into(),
                index: "a0".into(),
            },
            // Doc links for doc-1: two valid placements + duplicate in f-child + 3 corrupted branches.
            doc_link("link-a", Some("f-child"), "doc-1", "a0"),
            doc_link("link-a-dup", Some("f-child"), "doc-1", "a1"),
            doc_link("link-b", Some("f-root-2"), "doc-1", "a0"),
            doc_link("link-cyc", Some("f-cyc-1"), "doc-1", "a0"),
            doc_link("link-orphan", Some("f-orphan"), "doc-1", "a0"),
            doc_link("link-bad-parent", Some("f-not-folder"), "doc-1", "a0"),
        ];

        let mut cache = FolderForestCache::new();
        assert_eq!(
            cache.resolve(false, 1, &rows),
            FolderForestState::Unresolved
        );

        let FolderForestState::Ready(forest) = cache.resolve(true, 1, &rows) else {
            panic!("expected Ready forest");
        };
        let placements = forest.placements_for_doc("doc-1");
        assert_eq!(
            placements.len(),
            2,
            "corrupt branches and duplicates must be excluded from M"
        );
        assert_eq!(placements[0].link_id, "link-a");
        assert_eq!(placements[0].display_path(), "Projects / Mobile");
        assert_eq!(placements[1].link_id, "link-b");
        assert_eq!(placements[1].display_path(), "Projects");
    }

    #[test]
    fn forest_enforces_max_depth_64() {
        let mut rows = Vec::new();
        for i in 0..70 {
            let parent = if i == 0 {
                None
            } else {
                Some(format!("f-{}", i - 1))
            };
            rows.push(FolderRow {
                id: format!("f-{i}"),
                parent_id: parent,
                data: format!("Level {i}"),
                folder_type: "folder".into(),
                index: "a0".into(),
            });
        }
        rows.push(doc_link("l-deep", Some("f-68"), "doc-deep", "a0"));
        rows.push(doc_link("l-ok", Some("f-10"), "doc-ok", "a0"));

        let forest = FolderForest::from_rows(&rows, 5);
        assert!(forest.placements_for_doc("doc-deep").is_empty());
        assert_eq!(forest.placements_for_doc("doc-ok").len(), 1);
    }

    #[test]
    fn doc_link_drop_adds_one_link_per_folder_and_moves_an_existing_link() {
        let rows = vec![
            folder("f-a", None, "A", "a0"),
            folder("f-b", None, "B", "a1"),
            doc_link("l-1", Some("f-a"), "doc-1", "a0"),
            doc_link("l-2", Some("f-a"), "doc-2", "a1"),
        ];
        let parent_and_index = |plan: &[FolderRow], id: &str| {
            plan.iter()
                .find(|row| row.id == id)
                .map(|row| (row.parent_id.clone(), row.index.clone()))
        };
        // A new link goes inside, before, or after a row of the destination folder.
        for (drop, after, before) in [
            (FolderDrop::Inside("f-b"), None, None),
            (FolderDrop::Inside("f-a"), None, Some("a0")),
            (FolderDrop::Before("l-1"), None, Some("a0")),
            (FolderDrop::After("l-1"), Some("a0"), Some("a1")),
            (FolderDrop::After("l-2"), Some("a1"), None),
        ] {
            let plan = plan_link_drop(&rows, LinkKind::Doc, "doc-3", "l-new", drop)
                .unwrap()
                .rows;
            let (parent, index) = parent_and_index(&plan, "l-new").unwrap();
            let expected = match drop {
                FolderDrop::Inside(id) => id,
                _ => "f-a",
            };
            assert_eq!(parent.as_deref(), Some(expected), "{drop:?}");
            assert!(after.is_none_or(|after| after < index.as_str()), "{drop:?}");
            assert!(
                before.is_none_or(|before| index.as_str() < before),
                "{drop:?}"
            );
            assert_eq!(plan[0].data, "doc-3");
        }
        // The folder that links the document moves its link and adds no row.
        let plan = plan_link_drop(
            &rows,
            LinkKind::Doc,
            "doc-1",
            "l-new",
            FolderDrop::After("l-2"),
        )
        .unwrap();
        assert_eq!(plan.existing.as_deref(), Some("l-1"));
        assert_eq!(plan.rows.len(), 1);
        assert_eq!(plan.rows[0].id, "l-1");
        assert!(parent_and_index(&plan.rows, "l-new").is_none());
        // The root, a tag, an unknown anchor, and the link itself are no destinations.
        for drop in [
            FolderDrop::Tag("tag"),
            FolderDrop::Before("missing"),
            FolderDrop::Before("f-a"),
            FolderDrop::Before("l-1"),
        ] {
            let doc = if drop == FolderDrop::Before("l-1") {
                "doc-1"
            } else {
                "doc-3"
            };
            assert_eq!(
                plan_link_drop(&rows, LinkKind::Doc, doc, "l-new", drop),
                None,
                "{drop:?}"
            );
        }
    }

    #[test]
    fn dfs_folders_emits_true_preorder_hierarchy_and_depths() {
        let rows = vec![
            folder("f-eng", None, "Engineering", "a0"),
            folder("f-prod", None, "Product Specs", "a1"),
            folder("f-mobile", Some("f-eng"), "Mobile Rust", "a0"),
            folder("f-core", Some("f-mobile"), "Core", "a0"),
        ];
        let forest = FolderForest::from_rows(&rows, 2);
        let dfs: Vec<(&str, usize)> = forest
            .dfs_folders()
            .into_iter()
            .map(|(r, d)| (r.id.as_str(), d))
            .collect();
        assert_eq!(
            dfs,
            vec![("f-eng", 0), ("f-mobile", 1), ("f-core", 2), ("f-prod", 0),]
        );
    }

    fn link(id: &str, parent: Option<&str>, kind: &str, target: &str, index: &str) -> FolderRow {
        FolderRow {
            id: id.into(),
            parent_id: parent.map(str::to_string),
            data: target.into(),
            folder_type: kind.into(),
            index: index.into(),
        }
    }

    #[test]
    fn forest_projects_collection_and_tag_links_and_skips_unknown_types() {
        let rows = vec![
            folder("f-a", None, "A", "a0"),
            folder("f-b", Some("f-a"), "B", "a1"),
            link("c-1", Some("f-a"), "collection", "col-1", "a2"),
            link("t-1", Some("f-a"), "tag", "tag-1", "a0"),
            // A second link to one target in one folder.
            link("t-dup", Some("f-a"), "tag", "tag-1", "a3"),
            // The same target in another folder.
            link("t-2", Some("f-b"), "tag", "tag-1", "a0"),
            // The root and a dangling parent mount no link.
            link("c-root", None, "collection", "col-1", "a0"),
            link("c-orphan", Some("missing"), "collection", "col-1", "a0"),
            // A link without a target.
            link("c-empty", Some("f-a"), "collection", " ", "a4"),
            // A row of a type that `0.27.5` does not know.
            link("x-1", Some("f-a"), "link", "doc-1", "a5"),
            doc_link("d-1", Some("f-a"), "doc-1", "a6"),
        ];
        let forest = FolderForest::from_rows(&rows, 1);
        let ids = |folder: &str| -> Vec<(String, LinkKind, String)> {
            forest
                .group_links_in_folder(folder)
                .iter()
                .map(|l| (l.link_id.clone(), l.kind, l.target.clone()))
                .collect()
        };
        assert_eq!(
            ids("f-a"),
            [
                ("t-1".into(), LinkKind::Tag, "tag-1".into()),
                ("c-1".into(), LinkKind::Collection, "col-1".into()),
            ]
        );
        assert_eq!(ids("f-b"), [("t-2".into(), LinkKind::Tag, "tag-1".into())]);
        assert!(forest.group_links_in_folder("missing").is_empty());
        assert_eq!(forest.placements_for_doc("doc-1").len(), 1);
        assert!(forest.placement_by_link("x-1").is_none());
    }

    #[test]
    fn link_plans_move_create_and_never_rewrite_unknown_rows() {
        let rows = vec![
            folder("f-a", None, "A", "a0"),
            folder("f-b", None, "B", "a1"),
            link("c-1", Some("f-a"), "collection", "col-1", "a0"),
            link("t-1", Some("f-a"), "tag", "tag-1", "a1"),
            doc_link("d-1", Some("f-b"), "doc-1", "a0"),
            link("x-1", Some("f-b"), "link", "doc-9", "a1"),
            link("t-b", Some("f-b"), "tag", "tag-1", "a2"),
        ];
        let moved = |id: &str, drop: FolderDrop<'_>| {
            plan_folder_drop(&rows, id, drop).map(|plan| {
                plan.iter()
                    .map(|row| (row.id.clone(), row.parent_id.clone()))
                    .collect::<Vec<_>>()
            })
        };
        let f_b = Some(Some("f-b".to_string()));
        for (id, drop, expected) in [
            // A collection link moves into another folder, before or after its rows.
            ("c-1", FolderDrop::Inside("f-b"), f_b.clone()),
            ("c-1", FolderDrop::Before("d-1"), f_b.clone()),
            ("c-1", FolderDrop::After("t-b"), f_b.clone()),
            // A tag link moves before a document of its folder.
            (
                "t-1",
                FolderDrop::Before("c-1"),
                Some(Some("f-a".to_string())),
            ),
            // The other folder already links the tag.
            ("t-1", FolderDrop::Inside("f-b"), None),
            // Links never mount at the root.
            // An unknown row is neither a source nor an anchor.
            ("x-1", FolderDrop::Inside("f-a"), None),
            ("c-1", FolderDrop::Before("x-1"), None),
        ] {
            let plan = moved(id, drop);
            assert_eq!(
                plan.as_ref()
                    .map(|plan| plan.iter().find(|(row, _)| row == id).map(|r| r.1.clone())),
                expected.map(Some),
                "{id} {drop:?}"
            );
            assert!(
                plan.into_iter().flatten().all(|(row, _)| row != "x-1"),
                "{id} {drop:?}"
            );
        }

        // `Add Collection` and `Add Tag` append a new link after every known row.
        for (folder, kind, target, after) in [
            ("f-b", LinkKind::Collection, "col-1", "a2"),
            ("f-a", LinkKind::Tag, "tag-2", "a1"),
            ("f-a", LinkKind::Doc, "doc-1", "a1"),
        ] {
            let row = plan_create_link(&rows, folder, kind, target, "l-new").unwrap();
            assert_eq!(row.parent_id.as_deref(), Some(folder));
            assert_eq!(row.folder_type, kind.as_str());
            assert_eq!(row.data, target);
            assert!(row.index.as_str() > after, "{kind:?}");
        }
        for (folder, kind, target) in [
            // The folder already links the target.
            ("f-a", LinkKind::Collection, "col-1"),
            // No folder, a link row as a parent, and an empty target.
            ("missing", LinkKind::Tag, "tag-2"),
            ("c-1", LinkKind::Tag, "tag-2"),
            ("f-a", LinkKind::Tag, ""),
        ] {
            assert_eq!(
                plan_create_link(&rows, folder, kind, target, "l-new"),
                None,
                "{folder} {kind:?} {target}"
            );
        }
    }

    #[test]
    fn duplicate_doc_link_id_overwrites_cleanly_across_and_within_folders() {
        // Cross-folder collision: `dup-cross` appears in `f-a` and `f-b` (f-b sorts after f-a).
        // `f-a` becomes empty after displacement and must not retain a stale key.
        // Same-folder collision: `dup-same` appears twice in `f-b` with different doc_ids.
        let rows = vec![
            folder("f-a", None, "A", "a0"),
            folder("f-b", None, "B", "a1"),
            doc_link("dup-cross", Some("f-a"), "doc-old", "a0"),
            doc_link("dup-cross", Some("f-b"), "doc-new", "a2"),
            doc_link("dup-same", Some("f-b"), "doc-s1", "a0"),
            doc_link("dup-same", Some("f-b"), "doc-s2", "a3"),
            doc_link("keep-b", Some("f-b"), "doc-keep", "a1"),
        ];
        let forest = FolderForest::from_rows(&rows, 7);

        assert!(forest.doc_links_in_folder("f-a").is_empty());
        assert!(!forest.doc_link_ids_by_folder.contains_key("f-a"));
        for overwritten in ["doc-old", "doc-s1"] {
            assert!(forest.placements_for_doc(overwritten).is_empty());
        }

        let b_links: Vec<(&str, &str, &str)> = forest
            .doc_links_in_folder("f-b")
            .into_iter()
            .map(|p| (p.link_id.as_str(), p.doc_id.as_str(), p.leaf_index.as_str()))
            .collect();
        assert_eq!(
            b_links,
            vec![
                ("keep-b", "doc-keep", "a1"),
                ("dup-cross", "doc-new", "a2"),
                ("dup-same", "doc-s2", "a3"),
            ]
        );
        assert_eq!(
            forest
                .placement_by_link("dup-cross")
                .map(|p| p.doc_id.as_str()),
            Some("doc-new")
        );
        assert_eq!(
            forest
                .placement_by_link("dup-same")
                .map(|p| p.doc_id.as_str()),
            Some("doc-s2")
        );

        // Equivalent forest without the displaced entries must match link and folder-index maps
        // (confirming no stale empty keys remain in `doc_link_ids_by_folder`).
        let clean_rows = vec![
            folder("f-a", None, "A", "a0"),
            folder("f-b", None, "B", "a1"),
            doc_link("dup-cross", Some("f-b"), "doc-new", "a2"),
            doc_link("keep-b", Some("f-b"), "doc-keep", "a1"),
            doc_link("dup-same", Some("f-b"), "doc-s2", "a3"),
        ];
        let clean_forest = FolderForest::from_rows(&clean_rows, 7);
        assert_eq!(forest.placements_by_link, clean_forest.placements_by_link);
        assert_eq!(
            forest.doc_link_ids_by_folder,
            clean_forest.doc_link_ids_by_folder
        );
        assert_eq!(forest.root_folder_ids, clean_forest.root_folder_ids);
        assert_eq!(forest.child_folder_ids, clean_forest.child_folder_ids);
        assert_ne!(clean_forest, FolderForest::from_rows(&clean_rows, 8));
    }

    #[test]
    fn root_none_and_empty_string_parent_are_isolated() {
        let rows = vec![
            folder("f-root", None, "RootFolder", "a0"),
            folder("", None, "EmptyIdFolder", "a1"),
            folder("f-under-empty", Some(""), "UnderEmpty", "a0"),
            doc_link("l-root-doc", None, "doc-root", "a0"),
            doc_link("l-empty-doc", Some(""), "doc-empty", "a0"),
            doc_link("l-normal-doc", Some("f-root"), "doc-normal", "a0"),
        ];
        let forest = FolderForest::from_rows(&rows, 3);

        let root_ids: Vec<&str> = forest
            .child_folders(None)
            .into_iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(root_ids, vec!["f-root", ""]);

        let empty_children: Vec<&str> = forest
            .child_folders(Some(""))
            .into_iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(empty_children, vec!["f-under-empty"]);

        assert!(forest.child_folders(Some("f-root")).is_empty());
        assert!(!forest.child_folder_ids.contains_key("f-root"));

        // Root doc (`parent_id == None`) must never enter `doc_link_ids_by_folder`.
        assert_eq!(forest.placements_for_doc("doc-root").len(), 1);
        assert_eq!(
            forest
                .root_doc_links()
                .map(|link| link.doc_id.as_str())
                .collect::<Vec<_>>(),
            ["doc-root"],
        );
        let empty_docs: Vec<&str> = forest
            .doc_links_in_folder("")
            .into_iter()
            .map(|p| p.doc_id.as_str())
            .collect();
        assert_eq!(empty_docs, vec!["doc-empty"]);
    }

    #[test]
    fn indexed_queries_match_reference_on_deep_out_of_order_tree() {
        let rows = vec![
            folder("f-2", None, "Zeta", "b0"),
            folder("f-1", None, "Alpha", "a0"),
            folder("f-1-b", Some("f-1"), "Beta", "a1"),
            folder("f-1-a", Some("f-1"), "Ante", "a0"),
            folder("f-1-a-1", Some("f-1-a"), "Deep1", "a0"),
            folder("f-1-a-1-x", Some("f-1-a-1"), "Deep2", "a0"),
            folder("f-2-a", Some("f-2"), "SubZ", "a0"),
            doc_link("d-3", Some("f-1-a-1-x"), "doc-shared", "a2"),
            doc_link("d-1", Some("f-1-a-1-x"), "doc-1", "a0"),
            doc_link("d-2", Some("f-1"), "doc-shared", "a1"),
            doc_link("d-0", None, "doc-shared", "a0"),
        ];
        let forest = FolderForest::from_rows(&rows, 42);

        // Reference naive child_folders
        let ref_children = |parent: Option<&str>| -> Vec<&str> {
            let mut out: Vec<&FolderRow> = forest
                .folders
                .values()
                .filter(|r| r.parent_id.as_deref() == parent)
                .collect();
            out.sort_by(|a, b| a.index.cmp(&b.index).then_with(|| a.id.cmp(&b.id)));
            out.into_iter().map(|r| r.id.as_str()).collect()
        };
        // Reference naive dfs_folders
        fn ref_dfs<'a>(
            forest: &'a FolderForest,
            parent: Option<&str>,
            depth: usize,
            out: &mut Vec<(&'a str, usize)>,
        ) {
            let mut children: Vec<&FolderRow> = forest
                .folders
                .values()
                .filter(|r| r.parent_id.as_deref() == parent)
                .collect();
            children.sort_by(|a, b| a.index.cmp(&b.index).then_with(|| a.id.cmp(&b.id)));
            for row in children {
                out.push((row.id.as_str(), depth));
                ref_dfs(forest, Some(row.id.as_str()), depth + 1, out);
            }
        }
        // Reference naive doc_links_in_folder
        let ref_doc_links = |fid: &str| -> Vec<&str> {
            let mut out: Vec<&FolderPlacement> = forest
                .placements_by_link
                .values()
                .filter_map(|&at| forest.placement_at(at))
                .filter(|p| p.ancestors.last().is_some_and(|s| s.folder_id == fid))
                .collect();
            out.sort_by(|a, b| {
                a.leaf_index
                    .cmp(&b.leaf_index)
                    .then_with(|| a.link_id.cmp(&b.link_id))
            });
            out.into_iter().map(|p| p.link_id.as_str()).collect()
        };

        let mut expected_dfs = Vec::new();
        ref_dfs(&forest, None, 0, &mut expected_dfs);
        let actual_dfs: Vec<(&str, usize)> = forest
            .dfs_folders()
            .into_iter()
            .map(|(r, d)| (r.id.as_str(), d))
            .collect();
        assert_eq!(actual_dfs, expected_dfs);

        for parent in [
            None,
            Some("f-1"),
            Some("f-1-a"),
            Some("f-1-a-1"),
            Some("f-2"),
            Some("missing"),
        ] {
            let actual: Vec<&str> = forest
                .child_folders(parent)
                .into_iter()
                .map(|r| r.id.as_str())
                .collect();
            assert_eq!(actual, ref_children(parent), "parent={parent:?}");
        }

        for fid in ["f-1", "f-1-a", "f-1-a-1-x", "f-2", "missing"] {
            let actual: Vec<&str> = forest
                .doc_links_in_folder(fid)
                .into_iter()
                .map(|p| p.link_id.as_str())
                .collect();
            assert_eq!(actual, ref_doc_links(fid), "fid={fid}");
        }

        // Verify cmp_tree_order matches expected root -> deep order for shared doc.
        let shared_links: Vec<&str> = forest
            .placements_for_doc("doc-shared")
            .iter()
            .map(|p| p.link_id.as_str())
            .collect();
        assert_eq!(shared_links, vec!["d-0", "d-3", "d-2"]);

        // Reversed input order produces an `Eq` forest.
        let reversed_rows: Vec<FolderRow> = rows.iter().cloned().rev().collect();
        assert_eq!(forest, FolderForest::from_rows(&reversed_rows, 42));
    }

    #[test]
    fn folder_chains_resolve_deep_cyclic_and_broken_links_in_any_row_order() {
        let chain_rows = |len: usize, top: Option<&str>| -> Vec<FolderRow> {
            (0..len)
                .map(|i| {
                    let parent = if i == 0 {
                        top.map(str::to_owned)
                    } else {
                        Some(format!("f-{}", i - 1))
                    };
                    folder(&format!("f-{i}"), parent.as_deref(), "Level", "a0")
                })
                .collect()
        };
        // A rooted chain keeps 64 levels. A chain of 10,000 levels without a root keeps none.
        for (top, valid) in [(None, MAX_FOLDER_DEPTH), (Some("missing"), 0)] {
            let mut rows = chain_rows(10_000, top);
            rows.push(doc_link("l-63", Some("f-62"), "doc-63", "a0"));
            rows.push(doc_link("l-64", Some("f-63"), "doc-64", "a0"));
            for rows in [rows.clone(), rows.into_iter().rev().collect()] {
                let forest = FolderForest::from_rows(&rows, 1);
                assert_eq!(forest.folders.len(), valid, "{top:?}");
                assert_eq!(forest.folder_chains.len(), valid, "{top:?}");
                assert_eq!(forest.dfs_folders().len(), valid, "{top:?}");
                let last = forest.folder_chain(&format!("f-{}", valid.max(1) - 1));
                assert_eq!(last.map(<[_]>::len), (valid > 0).then_some(valid));
                assert_eq!(
                    forest.placements_for_doc("doc-63").len(),
                    usize::from(valid > 0)
                );
                assert!(forest.placements_for_doc("doc-64").is_empty());
            }
        }

        let rows = vec![
            folder("", None, "Empty", "a0"),
            folder("f-a", Some(""), "A", "a0"),
            folder("f-self", Some("f-self"), "Self", "a0"),
            folder("f-c", Some("f-x"), "C", "a0"),
            folder("f-x", Some("f-y"), "X", "a0"),
            folder("f-y", Some("f-x"), "Y", "a0"),
            folder("f-under-c", Some("f-c"), "UnderC", "a0"),
            folder("f-dangling", Some("missing"), "Dangling", "a0"),
            folder("f-under-doc", Some("l-a"), "UnderDoc", "a0"),
            doc_link("l-a", Some("f-a"), "doc-a", "a0"),
            doc_link("l-c", Some("f-c"), "doc-c", "a0"),
        ];
        let forest = FolderForest::from_rows(&rows, 2);
        for (id, chain) in [
            ("", Some(vec![""])),
            ("f-a", Some(vec!["", "f-a"])),
            ("f-self", None),
            ("f-c", None),
            ("f-x", None),
            ("f-y", None),
            ("f-under-c", None),
            ("f-dangling", None),
            ("f-under-doc", None),
        ] {
            let actual = forest
                .folder_chain(id)
                .map(|c| c.iter().map(|s| s.folder_id.as_str()).collect::<Vec<_>>());
            assert_eq!(actual, chain, "{id:?}");
        }
        assert_eq!(
            forest.placements_for_doc("doc-a")[0].display_path(),
            "Empty / A"
        );
        assert!(forest.placements_for_doc("doc-c").is_empty());
        assert_eq!(forest.child_folder_ids.keys().collect::<Vec<_>>(), [""]);
        for order in 0..rows.len() {
            let mut rotated = rows.clone();
            rotated.rotate_left(order);
            assert_eq!(forest, FolderForest::from_rows(&rotated, 2), "{order}");
        }
    }
}
