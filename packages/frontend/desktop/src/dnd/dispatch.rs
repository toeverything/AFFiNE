//! What a drop does: each target maps to one existing store or layout command.

use affine_client::organize::{DropSource, FolderDrop, LinkKind};
use affine_store::workspace_db::{FavoriteKind, FavoritePosition, FavoriteRef};
use ui::{Context, Window};

use super::{DragEntity, DragOrigin, DragSource, DropTarget, DropZone, Edge};
use crate::{
    DesktopAppState,
    sidebar::SidebarSection,
    split_view::{DesktopRoute, DocViewMode, PaneId, SplitEdge, TabItem},
    workbench::DesktopShellView,
};

/// The badge of the drag preview.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DropEffect {
    Move,
    Link,
}

/// A drop that the target accepts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DropPlan {
    /// Place a row or a document in the Organize tree, or tag a document.
    Organize {
        source: OrganizeSource,
        drop: Placement,
    },
    /// Move or add a favorite next to another favorite.
    Favorite {
        source: FavoriteRef,
        anchor: FavoriteRef,
        after: bool,
    },
    /// Add or move a favorite to the start of the section.
    FirstFavorite(FavoriteRef),
    /// Add a document to the documents of a collection. The rules stay.
    Collection {
        collection: String,
        doc: String,
    },
    /// Link `child` from `parent` as a linked document.
    LinkChild {
        parent: String,
        child: String,
    },
    /// Ask to move a document to the trash.
    Trash(String),
    /// Open a workspace route in a new app tab.
    AppTab {
        at: usize,
        route: DesktopRoute,
        mode: DocViewMode,
    },
    /// Open a workspace route in a new split view beside a pane.
    Split {
        pane: PaneId,
        edge: SplitEdge,
        route: DesktopRoute,
        mode: DocViewMode,
    },
    SplitFolderWarning,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OrganizeSource {
    Row(String),
    Doc(String),
    /// A collection or tag that a folder links.
    Group(LinkKind, String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Placement {
    Before(String),
    After(String),
    Inside(String),
    Tag(String),
}

impl Placement {
    fn folder_drop(&self) -> FolderDrop<'_> {
        match self {
            Self::Before(id) => FolderDrop::Before(id),
            Self::After(id) => FolderDrop::After(id),
            Self::Inside(id) => FolderDrop::Inside(id),
            Self::Tag(id) => FolderDrop::Tag(id),
        }
    }
}

impl OrganizeSource {
    fn drop_source(&self) -> DropSource<'_> {
        match self {
            Self::Row(id) => DropSource::Row(id),
            Self::Doc(id) => DropSource::Doc(id),
            Self::Group(kind, id) => DropSource::Group(*kind, id),
        }
    }
}

impl DropPlan {
    pub(crate) fn effect(&self) -> Option<DropEffect> {
        Some(match self {
            Self::Organize {
                source: OrganizeSource::Row(_),
                drop,
            } if !matches!(drop, Placement::Tag(_)) => DropEffect::Move,
            Self::Favorite { .. } | Self::Trash(_) | Self::AppTab { .. } => DropEffect::Move,
            Self::SplitFolderWarning => return None,
            _ => DropEffect::Link,
        })
    }

    pub(crate) fn writes(&self) -> bool {
        !matches!(
            self,
            Self::Split { .. } | Self::AppTab { .. } | Self::SplitFolderWarning
        )
    }
}

impl DragSource {
    /// The source of a drop onto the Organize tree or onto a tag.
    fn organize(&self) -> Option<OrganizeSource> {
        match (&self.origin, &self.entity) {
            (DragOrigin::TreeRow(id), _) => Some(OrganizeSource::Row(id.clone())),
            (_, DragEntity::Doc(id)) => Some(OrganizeSource::Doc(id.clone())),
            (_, DragEntity::Collection(id)) => {
                Some(OrganizeSource::Group(LinkKind::Collection, id.clone()))
            }
            (_, DragEntity::Tag(id)) => Some(OrganizeSource::Group(LinkKind::Tag, id.clone())),
            _ => None,
        }
    }

    fn open_route(&self, state: &DesktopAppState) -> Option<(DesktopRoute, DocViewMode)> {
        match &self.entity {
            DragEntity::Doc(id) => {
                Some((DesktopRoute::Doc(id.clone()), state.openable_doc_mode(id)?))
            }
            DragEntity::Tag(id) if state.store.views().tag(id).is_some() => {
                Some((DesktopRoute::Tag(id.clone()), DocViewMode::Page))
            }
            DragEntity::Collection(id) if state.store.collection_record(id).is_some() => {
                Some((DesktopRoute::Collection(id.clone()), DocViewMode::Page))
            }
            _ => None,
        }
    }

    /// The favorite that a drop into the Favorites section adds or moves.
    fn favorite_ref(&self) -> FavoriteRef {
        if let DragOrigin::Favorite(target) = &self.origin {
            return target.clone();
        }
        let (kind, id) = match &self.entity {
            DragEntity::Doc(id) => (FavoriteKind::Doc, id),
            DragEntity::Folder(id) => (FavoriteKind::Folder, id),
            DragEntity::Collection(id) => (FavoriteKind::Collection, id),
            DragEntity::Tag(id) => (FavoriteKind::Tag, id),
        };
        FavoriteRef::new(kind, id.as_str())
    }
}

/// An entity drop inserts an unpinned tab beside the target.
pub(crate) fn app_tab_insert_index(tabs: &[TabItem], tab: u64, edge: Edge) -> Option<usize> {
    let index = tabs.iter().position(|item| item.id == tab)?;
    let pinned = tabs.iter().take_while(|item| item.pinned).count();
    Some((index + usize::from(edge == Edge::After)).max(pinned))
}

/// The drop of `source` on `target`, or `None` when the target refuses it or the drop would
/// change nothing.
pub(crate) fn plan(
    source: &DragSource,
    target: &DropTarget,
    state: &DesktopAppState,
    readonly: bool,
) -> Option<DropPlan> {
    let store = &state.store;
    let doc = source.doc_id();
    match &target.zone {
        DropZone::Pane(pane) => {
            if matches!(source.origin, DragOrigin::AppTab { .. }) {
                return None;
            }
            let edge = target.split?;
            state.split.split_insert_index(*pane, edge)?;
            if matches!(source.entity, DragEntity::Folder(_)) && !state.web_chrome {
                return Some(DropPlan::SplitFolderWarning);
            }
            let (route, mode) = source.open_route(state)?;
            return Some(DropPlan::Split {
                pane: *pane,
                edge,
                route,
                mode,
            });
        }
        DropZone::AppTab(_) | DropZone::AppTabsSpacer => {
            if state.web_chrome || matches!(source.origin, DragOrigin::AppTab { .. }) {
                return None;
            }
            let (route, mode) = source.open_route(state)?;
            let pane = &state.split.panes[0];
            let at = if let DropZone::AppTab(tab) = target.zone {
                app_tab_insert_index(&pane.tabs, tab, target.edge)?
            } else {
                pane.tabs.len()
            };
            return Some(DropPlan::AppTab { at, route, mode });
        }
        _ => {}
    }
    if readonly {
        return None;
    }
    let link_child = |parent: &str| {
        let child = doc?;
        let linked = store
            .get_doc(parent)
            .is_some_and(|entry| entry.meta.outgoing_refs.iter().any(|id| id == child));
        (parent != child
            && !linked
            && state.is_openable_doc(parent)
            && state.is_openable_doc(child))
        .then(|| DropPlan::LinkChild {
            parent: parent.to_owned(),
            child: child.to_owned(),
        })
    };
    let organize = |drop: Placement| {
        let source = source.organize()?;
        store
            .can_drop_folder_row(source.drop_source(), drop.folder_drop())
            .then_some(DropPlan::Organize { source, drop })
    };
    match (&target.zone, target.edge) {
        (DropZone::Pane(_) | DropZone::AppTab(_) | DropZone::AppTabsSpacer, _) => None,
        (DropZone::Trash, _) => doc
            .filter(|doc| state.is_openable_doc(doc))
            .map(|doc| DropPlan::Trash(doc.to_owned())),
        (DropZone::Favorites, _) => doc
            .is_none_or(|doc| state.is_openable_doc(doc))
            .then(|| DropPlan::FirstFavorite(source.favorite_ref())),
        (DropZone::Favorite(anchor), Edge::Inside) if anchor.kind == FavoriteKind::Doc => {
            link_child(&anchor.id)
        }
        (DropZone::Favorite(anchor), edge) => {
            let favorite = source.favorite_ref();
            let after = edge == Edge::After;
            let position = if after {
                FavoritePosition::After(anchor)
            } else {
                FavoritePosition::Before(anchor)
            };
            store
                .can_place_favorite(&favorite, position)
                .then(|| DropPlan::Favorite {
                    source: favorite,
                    anchor: anchor.clone(),
                    after,
                })
        }
        (DropZone::Collection(collection), _) => {
            let doc = doc.filter(|doc| state.is_openable_doc(doc))?;
            let record = store.collection_record(collection)?;
            (!record.allow_list.iter().any(|id| id == doc)).then(|| DropPlan::Collection {
                collection: collection.clone(),
                doc: doc.to_owned(),
            })
        }
        (DropZone::DocLink { doc: parent, .. }, Edge::Inside) | (DropZone::Doc(parent), _) => {
            link_child(parent)
        }
        (
            DropZone::DocLink { link, .. } | DropZone::Folder(link) | DropZone::GroupLink(link),
            Edge::Before,
        ) => organize(Placement::Before(link.clone())),
        (
            DropZone::DocLink { link, .. } | DropZone::Folder(link) | DropZone::GroupLink(link),
            Edge::After,
        ) => organize(Placement::After(link.clone())),
        // A collection or tag link takes no child.
        (DropZone::GroupLink(_), Edge::Inside) => None,
        (DropZone::Folder(id), Edge::Inside) => organize(Placement::Inside(id.clone())),
        (DropZone::Tag(id), _) => {
            let tagged = |doc: &str| {
                store
                    .get_doc(doc)
                    .is_some_and(|entry| entry.meta.tags.iter().any(|tag| tag == id))
            };
            let doc = match source.organize()? {
                OrganizeSource::Doc(doc) => doc,
                OrganizeSource::Group(..) => return None,
                OrganizeSource::Row(row) => store
                    .folder_rows
                    .iter()
                    .find(|r| r.id == row && r.folder_type == "doc")?
                    .data
                    .clone(),
            };
            if tagged(&doc) {
                return None;
            }
            organize(Placement::Tag(id.clone()))
        }
    }
}

impl DesktopShellView {
    /// Run the command of `plan`. Returns whether it changed the workspace or the layout, or
    /// opened the trash confirmation.
    pub(super) fn apply_drop(
        &mut self,
        plan: DropPlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if plan.writes() && self.is_workspace_readonly() {
            return false;
        }
        let store = &mut self.state.store;
        let changed = match &plan {
            DropPlan::Organize { source, drop } => {
                let placed = store.drop_folder_row(source.drop_source(), drop.folder_drop());
                if placed && let Placement::Inside(folder) = drop {
                    self.state.sidebar.expanded_folders.insert(folder.clone());
                }
                placed
            }
            DropPlan::Favorite {
                source,
                anchor,
                after,
            } => {
                let position = if *after {
                    FavoritePosition::After(anchor)
                } else {
                    FavoritePosition::Before(anchor)
                };
                store.place_favorite(source, position)
            }
            DropPlan::FirstFavorite(target) => {
                let changed = store.place_favorite(target, FavoritePosition::First);
                self.state
                    .sidebar
                    .expanded_sections
                    .insert(SidebarSection::Favorites)
                    || changed
            }
            DropPlan::Collection { collection, doc } => store
                .add_doc_to_collection(collection, doc)
                .unwrap_or(false),
            DropPlan::LinkChild { parent, child } => {
                let now = self.state.next_timestamp_ms();
                self.state.store.link_child_doc(parent, child, now)
            }
            DropPlan::Trash(doc) => return self.confirm_move_to_trash(doc, window, cx),
            DropPlan::AppTab { at, route, mode } => {
                self.open_dragged_app_tab(*at, route.clone(), *mode);
                window.focus(&self.focus_handle, cx);
                true
            }
            DropPlan::SplitFolderWarning => {
                self.show_split_folder_warning(cx);
                return true;
            }
            DropPlan::Split {
                pane,
                edge,
                route,
                mode,
            } => {
                let scope = self.state.current_scope();
                let opened =
                    self.state
                        .split
                        .open_in_split_at(scope, *pane, *edge, route.clone(), *mode);
                if opened.is_some() {
                    window.focus(&self.peek_focus.active_pane_focus, cx);
                }
                opened.is_some()
            }
        };
        if changed {
            self.flush_persistence();
            cx.notify();
        }
        changed
    }
}
