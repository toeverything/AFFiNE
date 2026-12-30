//! Sidebar folder tree built once per revision from the sanitized folder forest.

use std::collections::{BTreeMap, HashMap};

use affine_client::{FolderForest, organize::LinkKind};

use super::{DesktopDocStore, VisibleTag};

/// Folder rows in sidebar order, built once per revision from the sanitized folder forest.
#[derive(Debug, Default)]
pub(crate) struct SidebarFolderTree {
    roots: Vec<FolderChild>,
    nodes: HashMap<String, FolderNode>,
}

#[derive(Debug, Default)]
struct FolderNode {
    name: String,
    children: Vec<FolderChild>,
    docs: Vec<String>,
}

#[derive(Debug)]
pub(crate) enum FolderChild {
    Folder(String),
    Doc {
        link: String,
        doc: String,
    },
    /// A collection or tag link. `index` is the position of the target in
    /// `DesktopDocStore::collections` or in `DocViewData::tags`.
    Group {
        link: String,
        kind: LinkKind,
        index: usize,
    },
}

impl SidebarFolderTree {
    /// Links to a deleted collection or tag show no row, as in `0.27.5`.
    pub(super) fn build(
        forest: Option<&FolderForest>,
        store: &DesktopDocStore,
        tags: &[VisibleTag],
    ) -> Self {
        let Some(forest) = forest else {
            return Self::default();
        };
        let folders = forest.list_valid_folders();
        let mut nodes: HashMap<String, FolderNode> = folders
            .iter()
            .map(|row| {
                (
                    row.id.clone(),
                    FolderNode {
                        name: row.data.clone(),
                        ..FolderNode::default()
                    },
                )
            })
            .collect();
        let mut linked = BTreeMap::<Option<&str>, Vec<(&str, &str, FolderChild)>>::new();
        for row in &folders {
            linked.entry(row.parent_id.as_deref()).or_default().push((
                &row.index,
                &row.id,
                FolderChild::Folder(row.id.clone()),
            ));
        }
        let collections: HashMap<&str, usize> = store
            .collections
            .iter()
            .enumerate()
            .map(|(index, collection)| (collection.id.as_str(), index))
            .collect();
        let tags: HashMap<&str, usize> = tags
            .iter()
            .enumerate()
            .map(|(index, tag)| (tag.definition.id.as_str(), index))
            .collect();
        for row in &folders {
            for link in forest.group_links_in_folder(&row.id) {
                let targets = match link.kind {
                    LinkKind::Collection => &collections,
                    _ => &tags,
                };
                if let Some(&index) = targets.get(link.target.as_str()) {
                    linked.entry(Some(&row.id)).or_default().push((
                        &link.index,
                        &link.link_id,
                        FolderChild::Group {
                            link: link.link_id.clone(),
                            kind: link.kind,
                            index,
                        },
                    ));
                }
            }
        }
        for entry in store.docs.values().filter(|e| !e.meta.trashed) {
            for placement in forest.placements_for_doc(&entry.meta.id) {
                let parent = placement
                    .ancestors
                    .last()
                    .map(|segment| segment.folder_id.as_str());
                linked.entry(parent).or_default().push((
                    &placement.leaf_index,
                    &placement.link_id,
                    FolderChild::Doc {
                        link: placement.link_id.clone(),
                        doc: entry.meta.id.clone(),
                    },
                ));
            }
        }
        let mut roots = Vec::new();
        for (parent, mut children) in linked {
            affine_client::sort_slice_by(&mut children, |a, b| (a.0, a.1).cmp(&(b.0, b.1)));
            let children: Vec<_> = children.into_iter().map(|(_, _, child)| child).collect();
            if let Some(parent) = parent {
                if let Some(node) = nodes.get_mut(parent) {
                    node.docs
                        .extend(children.iter().filter_map(|child| match child {
                            FolderChild::Doc { doc, .. } => Some(doc.clone()),
                            FolderChild::Folder(_) | FolderChild::Group { .. } => None,
                        }));
                    node.children = children;
                }
            } else {
                roots = children;
            }
        }
        Self { roots, nodes }
    }

    pub(crate) fn name(&self, folder_id: &str) -> Option<&str> {
        self.nodes.get(folder_id).map(|n| n.name.as_str())
    }

    pub(crate) fn children(&self, parent: Option<&str>) -> &[FolderChild] {
        match parent {
            Some(id) => self.nodes.get(id).map_or(&[], |node| &node.children),
            None => &self.roots,
        }
    }

    pub(crate) fn docs(&self, folder_id: &str) -> &[String] {
        self.nodes.get(folder_id).map_or(&[], |n| &n.docs)
    }
}
