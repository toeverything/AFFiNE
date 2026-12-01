//! Linked documents below the document rows of the sidebar tree.

use std::fmt;

use super::RowRef;
use crate::{doc_store::DesktopDocStore, sidebar::SidebarState};

/// The placement of the document row at the top of a linked document chain.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum DocRoot {
    Favorites,
    /// A document link of the organization tree, by its row ID.
    Folder(String),
    Collection(String),
    Tag(String),
    FavoriteFolder {
        ancestors: Vec<String>,
        link: String,
    },
    /// A placement below a collection or tag of the Favorites section.
    InFavorites(Box<DocRoot>),
}

fn write_path_segment(f: &mut fmt::Formatter<'_>, id: &str) -> fmt::Result {
    let mut start = 0;
    for (index, separator) in id.match_indices(['%', '/', ':']) {
        f.write_str(&id[start..index])?;
        f.write_str(match separator {
            "%" => "%25",
            "/" => "%2F",
            _ => "%3A",
        })?;
        start = index + 1;
    }
    f.write_str(&id[start..])
}

impl fmt::Display for DocRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Favorites => f.write_str("fav"),
            Self::Folder(link) => write!(f, "fdoc:{link}"),
            Self::Collection(id) => write!(f, "col:{id}"),
            Self::Tag(id) => write!(f, "tag:{id}"),
            Self::FavoriteFolder { ancestors, link } => {
                f.write_str("fav-fdoc")?;
                for id in ancestors {
                    f.write_str("/")?;
                    write_path_segment(f, id)?;
                }
                f.write_str(":")?;
                write_path_segment(f, link)
            }
            Self::InFavorites(root) => write!(f, "fav-{root}"),
        }
    }
}

/// A document row of the sidebar tree: its placement and the documents from the top of the
/// placement down to the row. Each document row keeps its own expansion state.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DocPath {
    root: DocRoot,
    docs: Vec<String>,
}

impl DocPath {
    pub(crate) fn new(root: DocRoot, doc_id: &str) -> Self {
        Self {
            root,
            docs: vec![doc_id.to_owned()],
        }
    }

    pub(crate) fn doc_id(&self) -> &str {
        self.docs.last().map_or("", String::as_str)
    }

    fn child(&self, doc_id: &str) -> Self {
        let mut docs = Vec::with_capacity(self.docs.len() + 1);
        docs.extend_from_slice(&self.docs);
        docs.push(doc_id.to_owned());
        Self {
            root: self.root.clone(),
            docs,
        }
    }

    /// A document that also occurs above itself in the chain shows no children, so that
    /// documents which link to each other give a finite tree.
    pub(crate) fn repeats_ancestor(&self) -> bool {
        self.docs
            .split_last()
            .is_some_and(|(doc, ancestors)| ancestors.contains(doc))
    }
}

impl fmt::Display for DocPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.root)?;
        for doc in &self.docs {
            f.write_str("/")?;
            if matches!(self.root, DocRoot::FavoriteFolder { .. }) {
                write_path_segment(f, doc)?;
            } else {
                f.write_str(doc)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorite_folder_doc_ids_keep_path_segments_distinct() {
        let path = |ancestors: &[&str], link: &str, doc: &str| {
            DocPath::new(
                DocRoot::FavoriteFolder {
                    ancestors: ancestors.iter().map(|id| (*id).into()).collect(),
                    link: link.into(),
                },
                doc,
            )
        };
        let paths = [
            path(&["a/b"], "c", "d"),
            path(&["a%2Fb"], "c", "d"),
            path(&["a", "b"], "c", "d"),
            path(&["a"], "b:c", "d"),
            path(&["a:b"], "c", "d"),
            path(&["a"], "b", "c/d"),
            path(&["a"], "b", "c").child("d"),
        ];
        let ids: std::collections::BTreeSet<_> = paths.iter().map(ToString::to_string).collect();
        assert_eq!(ids.len(), paths.len());
    }
}

/// Whether the row at `path` shows the expand control.
pub(crate) fn can_expand(sidebar: &SidebarState, path: &DocPath) -> bool {
    sidebar.show_linked_doc_in_sidebar() && !path.repeats_ancestor()
}

/// The documents that `doc_id` links to and that are not in the trash, once each in link order.
fn linked_children<'a>(store: &'a DesktopDocStore, doc_id: &str) -> Vec<&'a str> {
    let mut children: Vec<&str> = Vec::new();
    for child in store
        .get_doc(doc_id)
        .into_iter()
        .flat_map(|entry| &entry.meta.outgoing_refs)
    {
        if !children.contains(&child.as_str())
            && store.get_doc(child).is_some_and(|doc| !doc.meta.trashed)
        {
            children.push(child);
        }
    }
    children
}

/// Linked document rows below the document rows of one row build.
#[derive(Debug, Default)]
pub(super) struct LinkedRows(pub(super) Vec<(DocPath, u16)>);

impl LinkedRows {
    /// Push the rows below the document row at `path` when that row is expanded. `depth` is
    /// the depth of the row at `path`.
    pub(super) fn push_children(
        &mut self,
        rows: &mut Vec<RowRef>,
        sidebar: &SidebarState,
        store: &DesktopDocStore,
        root: impl FnOnce() -> DocRoot,
        doc_id: &str,
        depth: u16,
    ) {
        if sidebar.expanded_docs.is_empty() || !sidebar.show_linked_doc_in_sidebar() {
            return;
        }
        let path = DocPath::new(root(), doc_id);
        if sidebar.expanded_docs.contains(&path) {
            self.push_expanded(rows, sidebar, store, &path, depth);
        }
    }

    fn push_expanded(
        &mut self,
        rows: &mut Vec<RowRef>,
        sidebar: &SidebarState,
        store: &DesktopDocStore,
        path: &DocPath,
        depth: u16,
    ) {
        let start = rows.len();
        for child in linked_children(store, path.doc_id()) {
            let child = path.child(child);
            rows.push(RowRef::Linked(self.0.len() as u32));
            self.0.push((child.clone(), depth + 1));
            if !child.repeats_ancestor() && sidebar.expanded_docs.contains(&child) {
                self.push_expanded(rows, sidebar, store, &child, depth + 1);
            }
        }
        if rows.len() == start {
            rows.push(RowRef::Empty("No linked docs", depth + 1));
        }
    }
}
