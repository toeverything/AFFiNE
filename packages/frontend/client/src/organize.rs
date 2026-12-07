//! Read-only sanitized folder forest (`db$folders`) with `revision`-keyed caching.
//!
//! Enforces strict graph hygiene:
//! - Returns [`FolderForestState::Unresolved`] whenever `!folders_resolved`.
//! - Walks ancestor chains with per-path `visited` sets and depth cap [`MAX_FOLDER_DEPTH`] (`64`).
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

    fn sort_key(&self) -> Vec<(&str, &str)> {
        let mut key: Vec<(&str, &str)> = self
            .ancestors
            .iter()
            .map(|seg| (seg.index.as_str(), seg.folder_id.as_str()))
            .collect();
        key.push((self.leaf_index.as_str(), self.link_id.as_str()));
        key
    }
}

/// Sanitized read-only folder forest built from a `db$folders` snapshot.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FolderForest {
    revision: u64,
    folders: BTreeMap<String, FolderRow>,
    /// Valid child folder IDs per parent (`None` for roots), sorted by `(index, id)`.
    child_folder_ids: BTreeMap<Option<String>, Vec<String>>,
    folder_chains: BTreeMap<String, Vec<FolderSegment>>,
    placements_by_doc: BTreeMap<String, Vec<FolderPlacement>>,
    placements_by_link: BTreeMap<String, FolderPlacement>,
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

        // First validate every `"folder"` row's root-to-self chain.
        let mut folders = BTreeMap::new();
        let mut folder_chains = BTreeMap::new();
        for row in rows {
            if row.folder_type != "folder" {
                continue;
            }
            if let Some(chain) = resolve_folder_chain(row.id.as_str(), &by_id) {
                folders.insert(row.id.clone(), row.clone());
                folder_chains.insert(row.id.clone(), chain);
            }
        }

        let mut child_folder_ids: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
        for row in folders.values() {
            child_folder_ids
                .entry(row.parent_id.clone())
                .or_default()
                .push(row.id.clone());
        }
        for ids in child_folder_ids.values_mut() {
            ids.sort_by(|a, b| {
                let (a, b) = (&folders[a], &folders[b]);
                a.index.cmp(&b.index).then_with(|| a.id.cmp(&b.id))
            });
        }

        // Collect valid `"doc"` leaf links, deduplicating identical `(parent_id, doc_id)` pairs.
        let mut doc_rows: Vec<&FolderRow> = rows
            .iter()
            .filter(|r| r.folder_type == "doc" && !r.data.trim().is_empty())
            .collect();
        doc_rows.sort_by(|a, b| {
            a.parent_id
                .cmp(&b.parent_id)
                .then_with(|| a.index.cmp(&b.index))
                .then_with(|| a.id.cmp(&b.id))
        });

        let mut seen_parent_doc: HashSet<(Option<String>, String)> = HashSet::new();
        let mut placements_by_doc: BTreeMap<String, Vec<FolderPlacement>> = BTreeMap::new();
        let mut placements_by_link: BTreeMap<String, FolderPlacement> = BTreeMap::new();

        for row in doc_rows {
            let ancestors = match row.parent_id.as_deref() {
                None => Vec::new(),
                Some(parent_id) => {
                    // Dangling parent, cycle, non-folder parent, or depth overflow -> drop branch.
                    let Some(chain) = folder_chains.get(parent_id) else {
                        continue;
                    };
                    if chain.len() >= MAX_FOLDER_DEPTH {
                        continue;
                    }
                    chain.clone()
                }
            };

            let dedup_key = (row.parent_id.clone(), row.data.clone());
            if !seen_parent_doc.insert(dedup_key) {
                continue;
            }

            let placement = FolderPlacement {
                link_id: row.id.clone(),
                doc_id: row.data.clone(),
                ancestors,
                leaf_index: row.index.clone(),
            };
            placements_by_link.insert(placement.link_id.clone(), placement.clone());
            placements_by_doc
                .entry(placement.doc_id.clone())
                .or_default()
                .push(placement);
        }

        for list in placements_by_doc.values_mut() {
            list.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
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
        link_rows.sort_by(|a, b| (&a.0.index, &a.0.id).cmp(&(&b.0.index, &b.0.id)));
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
            child_folder_ids,
            folder_chains,
            placements_by_doc,
            placements_by_link,
            group_links,
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Valid sanitized placements of `doc_id`, sorted by tree `(index, id)` order.
    pub fn placements_for_doc(&self, doc_id: &str) -> &[FolderPlacement] {
        self.placements_by_doc
            .get(doc_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Look up one valid placement by its stable `db$folders` leaf row ID.
    pub fn placement_by_link(&self, link_id: &str) -> Option<&FolderPlacement> {
        self.placements_by_link.get(link_id)
    }

    /// Root-to-self folder chain for a valid folder ID.
    pub fn folder_chain(&self, folder_id: &str) -> Option<&[FolderSegment]> {
        self.folder_chains.get(folder_id).map(Vec::as_slice)
    }

    /// Return all valid folder rows in deterministic `(parent_id, index, id)` order.
    pub fn list_valid_folders(&self) -> Vec<&FolderRow> {
        let mut out: Vec<&FolderRow> = self.folders.values().collect();
        out.sort_by(|a, b| {
            a.parent_id
                .cmp(&b.parent_id)
                .then_with(|| a.index.cmp(&b.index))
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// Return direct child folders of `parent_id` (`None` for root folders) sorted by `(index, id)`.
    pub fn child_folders(&self, parent_id: Option<&str>) -> Vec<&FolderRow> {
        self.child_folder_ids
            .get(&parent_id.map(str::to_owned))
            .into_iter()
            .flatten()
            .map(|id| &self.folders[id])
            .collect()
    }

    /// True pre-order DFS traversal of the sanitized folder tree with exact depth (`0, 1, 2, ...`).
    pub fn dfs_folders(&self) -> Vec<(&FolderRow, usize)> {
        fn walk<'a>(
            forest: &'a FolderForest,
            parent_id: Option<&str>,
            depth: usize,
            out: &mut Vec<(&'a FolderRow, usize)>,
        ) {
            for row in forest.child_folders(parent_id) {
                out.push((row, depth));
                walk(forest, Some(row.id.as_str()), depth + 1, out);
            }
        }
        let mut out = Vec::with_capacity(self.folders.len());
        walk(self, None, 0, &mut out);
        out
    }

    /// The collection and tag links of `folder_id`, sorted by `(index, id)`.
    pub fn group_links_in_folder(&self, folder_id: &str) -> &[FolderLink] {
        self.group_links.get(folder_id).map_or(&[], Vec::as_slice)
    }

    /// Return all valid document placements whose direct parent folder is `folder_id`.
    pub fn doc_links_in_folder(&self, folder_id: &str) -> Vec<&FolderPlacement> {
        let mut out: Vec<&FolderPlacement> = self
            .placements_by_link
            .values()
            .filter(|p| {
                p.ancestors
                    .last()
                    .is_some_and(|seg| seg.folder_id == folder_id)
            })
            .collect();
        out.sort_by(|a, b| {
            a.leaf_index
                .cmp(&b.leaf_index)
                .then_with(|| a.link_id.cmp(&b.link_id))
        });
        out
    }
}

/// Where a sidebar drag drops: relative to a row of the organization tree, or onto a tag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FolderDrop<'a> {
    Before(&'a str),
    After(&'a str),
    Inside(&'a str),
    Root,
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
        FolderDrop::Root => (None, None),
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
    siblings.sort_unstable_by(|a, b| (&a.index, &a.id).cmp(&(&b.index, &b.id)));
    let at = match anchor {
        Some(anchor) => {
            let at = siblings.iter().position(|row| row.id == anchor)?;
            at + usize::from(matches!(drop, FolderDrop::After(_)))
        }
        None => siblings.len(),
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

/// Return the changed rows that link the `kind` target `target` at `drop`. When the destination
/// folder already links the target, that link moves. Otherwise the plan adds the link row
/// `link_id`.
pub fn plan_link_drop(
    rows: &[FolderRow],
    kind: LinkKind,
    target: &str,
    link_id: &str,
    drop: FolderDrop<'_>,
) -> Option<Vec<FolderRow>> {
    let parent = match drop {
        FolderDrop::Before(anchor) | FolderDrop::After(anchor) => rows
            .iter()
            .find(|row| row.id == anchor)?
            .parent_id
            .as_deref(),
        FolderDrop::Inside(folder) => Some(folder),
        FolderDrop::Root | FolderDrop::Tag(_) => return None,
    };
    if let Some(existing) = rows.iter().find(|row| {
        row.folder_type == kind.as_str() && row.data == target && row.parent_id.as_deref() == parent
    }) {
        return plan_folder_drop(rows, &existing.id, drop);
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
    plan_folder_drop(&linked, link_id, drop)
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
    let mut plan = plan_link_drop(rows, kind, target, link_id, FolderDrop::Inside(folder_id))?;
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
            (FolderDrop::Before("l-1"), None, Some("a0")),
            (FolderDrop::After("l-1"), Some("a0"), Some("a1")),
            (FolderDrop::After("l-2"), Some("a1"), None),
        ] {
            let plan = plan_link_drop(&rows, LinkKind::Doc, "doc-3", "l-new", drop).unwrap();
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
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].id, "l-1");
        assert!(parent_and_index(&plan, "l-new").is_none());
        // The root, a tag, an unknown anchor, and the link itself are no destinations.
        for drop in [
            FolderDrop::Root,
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
            ("c-1", FolderDrop::Root, None),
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
}
