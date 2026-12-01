//! Rows of the Favorites section: favorite documents, and favorite folders, collections, and
//! tags with the documents below them when expanded.

use affine_store::workspace_db::{FavoriteKind, FavoriteRef};

use super::{DocRoot, FavoriteExpansion, LinkedRows, RowRef, SidebarRow};
use crate::{
    doc_store::{DesktopDocStore, DocViews, FolderChild},
    sidebar::SidebarState,
};

/// Rows of the Favorites section below its top-level documents, by [`RowRef::Fav`] index.
#[derive(Debug, Default)]
pub(super) struct FavoriteRows(pub(super) Vec<SidebarRow>);

struct Builder<'a> {
    rows: &'a mut Vec<RowRef>,
    favorites: &'a mut FavoriteRows,
    linked: &'a mut LinkedRows,
    sidebar: &'a SidebarState,
    store: &'a DesktopDocStore,
    views: &'a DocViews,
}

impl Builder<'_> {
    fn push(&mut self, row: SidebarRow) {
        self.rows.push(RowRef::Fav(self.favorites.0.len() as u32));
        self.favorites.0.push(row);
    }

    fn push_doc(&mut self, root: DocRoot, doc_id: &str, folder_id: Option<&str>, depth: u16) {
        self.push(SidebarRow::FavoriteDoc {
            path: super::DocPath::new(root.clone(), doc_id),
            folder_id: folder_id.map(str::to_owned),
            depth: usize::from(depth),
        });
        self.linked
            .push_children(self.rows, self.sidebar, self.store, || root, doc_id, depth);
    }

    fn push_folder(&mut self, id: &str, ancestors: &mut Vec<String>) {
        let depth = ancestors.len() as u16;
        self.push(SidebarRow::FavoriteFolder {
            id: id.to_owned(),
            ancestors: ancestors.clone(),
            depth: usize::from(depth),
        });
        ancestors.push(id.to_owned());
        let expanded = FavoriteExpansion::Folder(ancestors.clone());
        if !self.sidebar.expanded_favorites.contains(&expanded) {
            ancestors.pop();
            return;
        }
        let views = self.views;
        let children = views.folders.children(Some(id));
        if children.is_empty() {
            self.rows.push(RowRef::Empty("Empty folder", depth + 1));
        }
        for child in children {
            match child {
                FolderChild::Folder(child) => self.push_folder(child, ancestors),
                FolderChild::Group { link, kind, index } => self.push(SidebarRow::FolderGroup {
                    link_id: link.clone(),
                    kind: *kind,
                    index: *index,
                    depth: usize::from(depth + 1),
                    favorite_path: ancestors.clone(),
                }),
                FolderChild::Doc { link, doc } => {
                    let root = DocRoot::FavoriteFolder {
                        ancestors: ancestors.clone(),
                        link: link.clone(),
                    };
                    self.push_doc(root, doc, Some(id), depth + 1);
                }
            }
        }
        ancestors.pop();
    }

    fn push_group(&mut self, target: &FavoriteRef) {
        self.push(SidebarRow::FavoriteGroup(target.clone()));
        if !self
            .sidebar
            .expanded_favorites
            .contains(&FavoriteExpansion::Group(target.clone()))
        {
            return;
        }
        let (store, views) = (self.store, self.views);
        let (root, docs, empty): (_, Vec<&String>, _) = match target.kind {
            FavoriteKind::Collection => {
                let collection = store.collections.iter().find(|c| c.id == target.id);
                let docs = views
                    .visible
                    .iter()
                    .filter(|id| {
                        let meta = store.get_doc(id).map(|doc| &doc.meta);
                        collection
                            .zip(meta)
                            .is_some_and(|(c, meta)| c.matches(meta))
                    })
                    .collect();
                (
                    DocRoot::Collection(target.id.clone()),
                    docs,
                    "Empty collection",
                )
            }
            _ => {
                let docs = views
                    .tag(&target.id)
                    .map_or_else(Vec::new, |t| t.docs.iter().collect());
                (DocRoot::Tag(target.id.clone()), docs, "No docs")
            }
        };
        if docs.is_empty() {
            self.rows.push(RowRef::Empty(empty, 1));
        }
        let root = DocRoot::InFavorites(Box::new(root));
        for doc in docs {
            self.push_doc(root.clone(), doc, None, 1);
        }
    }
}

/// Push the rows of the Favorites section in favorite order.
pub(super) fn push_favorite_rows(
    rows: &mut Vec<RowRef>,
    favorites: &mut FavoriteRows,
    linked: &mut LinkedRows,
    sidebar: &SidebarState,
    store: &DesktopDocStore,
    views: &DocViews,
) {
    let mut builder = Builder {
        rows,
        favorites,
        linked,
        sidebar,
        store,
        views,
    };
    for (index, target) in views.favorites.iter().enumerate() {
        match target.kind {
            FavoriteKind::Doc => {
                builder.rows.push(RowRef::Favorite(index as u32));
                builder.linked.push_children(
                    builder.rows,
                    sidebar,
                    store,
                    || DocRoot::Favorites,
                    &target.id,
                    0,
                );
            }
            FavoriteKind::Folder => builder.push_folder(&target.id, &mut Vec::new()),
            FavoriteKind::Collection | FavoriteKind::Tag => builder.push_group(target),
        }
    }
}

#[cfg(test)]
mod tests {
    use affine_store::workspace_db::FavoritePosition;

    use super::*;
    use crate::{
        sidebar::SidebarSection,
        sidebar_tree::{DocPath, build_rows},
    };

    /// The rows of the Favorites section, without its header.
    fn favorite_rows(sidebar: &SidebarState, store: &DesktopDocStore) -> Vec<SidebarRow> {
        build_rows(sidebar, store)
            .into_iter()
            .skip(1)
            .take_while(|row| !matches!(row, SidebarRow::Section(_)))
            .collect()
    }

    #[test]
    fn favorites_section_orders_each_kind_and_expands_apart_from_the_organize_tree() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let collection = store
            .collections
            .iter()
            .find(|c| !store.docs_for_collection(&c.id).is_empty())
            .map(|c| c.id.clone())
            .unwrap();
        let tag = store.views().tags[0].definition.id.clone();
        let (folder_ref, collection_ref, tag_ref) = (
            FavoriteRef::new(FavoriteKind::Folder, "f-eng"),
            FavoriteRef::new(FavoriteKind::Collection, collection.as_str()),
            FavoriteRef::new(FavoriteKind::Tag, tag.as_str()),
        );
        for target in [&tag_ref, &collection_ref, &folder_ref] {
            assert!(store.toggle_favorite_target(target));
            assert!(store.is_favorite(target));
        }
        let mut sidebar = SidebarState::default();
        sidebar.expanded_sections = [SidebarSection::Favorites].into();
        let organize = sidebar.expanded_folders.clone();
        assert_eq!(
            favorite_rows(&sidebar, &store),
            [
                SidebarRow::FavoriteFolder {
                    id: "f-eng".into(),
                    ancestors: vec![],
                    depth: 0
                },
                SidebarRow::FavoriteGroup(collection_ref.clone()),
                SidebarRow::FavoriteGroup(tag_ref.clone()),
                SidebarRow::Favorite("doc-arch".into()),
                SidebarRow::Favorite("doc-sync".into()),
            ]
        );

        // A drop between favorites moves only the favorite order.
        let folders = store.folder_rows.clone();
        assert!(store.place_favorite(&tag_ref, FavoritePosition::Before(&folder_ref)));
        assert!(!store.can_place_favorite(&tag_ref, FavoritePosition::Before(&tag_ref)));
        assert_eq!(store.folder_rows, folders);
        let order: Vec<_> = store.views().favorites.clone();
        assert_eq!(order[..2], [tag_ref.clone(), folder_ref.clone()]);

        // Favorite folders and their subfolders expand in the Favorites section only.
        sidebar
            .expanded_favorites
            .insert(FavoriteExpansion::Folder(vec![folder_ref.id.clone()]));
        sidebar
            .expanded_favorites
            .insert(FavoriteExpansion::Folder(vec![
                "f-eng".into(),
                "f-desktop".into(),
            ]));
        sidebar
            .expanded_favorites
            .insert(FavoriteExpansion::Group(collection_ref.clone()));
        assert_eq!(sidebar.expanded_folders, organize);
        let doc = |root: DocRoot, id: &str, folder: Option<&str>, depth| SidebarRow::FavoriteDoc {
            path: DocPath::new(root, id),
            folder_id: folder.map(str::to_owned),
            depth,
        };
        let collection_root =
            DocRoot::InFavorites(Box::new(DocRoot::Collection(collection.clone())));
        let members: Vec<SidebarRow> = store
            .docs_for_collection(&collection)
            .iter()
            .map(|meta| doc(collection_root.clone(), &meta.id, None, 1))
            .collect();
        let folder_root = |link: &str| DocRoot::FavoriteFolder {
            ancestors: vec!["f-eng".into(), "f-desktop".into()],
            link: link.into(),
        };
        let mut expected = vec![
            SidebarRow::FavoriteGroup(tag_ref.clone()),
            SidebarRow::FavoriteFolder {
                id: "f-eng".into(),
                ancestors: vec![],
                depth: 0,
            },
            SidebarRow::FavoriteFolder {
                id: "f-desktop".into(),
                ancestors: vec!["f-eng".into()],
                depth: 1,
            },
            doc(folder_root("link-arch-1"), "doc-arch", Some("f-desktop"), 2),
            doc(folder_root("link-sync-1"), "doc-sync", Some("f-desktop"), 2),
            SidebarRow::FavoriteGroup(collection_ref.clone()),
        ];
        expected.extend(members);
        expected.extend(["doc-arch", "doc-sync"].map(|id| SidebarRow::Favorite(id.into())));
        assert_eq!(favorite_rows(&sidebar, &store), expected);

        // Trashed documents and removed favorites leave the section.
        assert!(store.trash_doc("doc-sync", 1));
        assert!(!store.toggle_favorite_target(&collection_ref));
        let rows = favorite_rows(&sidebar, &store);
        assert!(!rows.contains(&SidebarRow::Favorite("doc-sync".into())));
        assert!(!rows.contains(&SidebarRow::FavoriteGroup(collection_ref)));
        assert!(store.is_favorite(&FavoriteRef::new(FavoriteKind::Doc, "doc-sync")));
    }

    #[test]
    fn favorite_child_folder_keeps_its_top_level_and_nested_identities() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let parent = FavoriteRef::new(FavoriteKind::Folder, "f-eng");
        let child = FavoriteRef::new(FavoriteKind::Folder, "f-desktop");
        assert!(store.toggle_favorite_target(&parent));
        assert!(store.toggle_favorite_target(&child));
        let mut sidebar = SidebarState::default();
        sidebar.expanded_sections = [SidebarSection::Favorites].into();
        sidebar
            .expanded_favorites
            .insert(FavoriteExpansion::Folder(vec![parent.id]));

        let placements: Vec<_> = favorite_rows(&sidebar, &store)
            .into_iter()
            .filter_map(|row| match row {
                SidebarRow::FavoriteFolder {
                    id,
                    ancestors,
                    depth,
                } if id == child.id => Some((ancestors, depth)),
                _ => None,
            })
            .collect();
        assert_eq!(placements, [(vec![], 0), (vec!["f-eng".into()], 1)]);
    }
}
