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

    /// Whether this drop writes workspace content (blocked when `is_workspace_readonly()`).
    pub(crate) fn writes_workspace(&self) -> bool {
        !matches!(
            self,
            Self::Split { .. }
                | Self::AppTab { .. }
                | Self::SplitFolderWarning
                | Self::Favorite { .. }
                | Self::FirstFavorite(_)
        )
    }

    /// Whether this drop writes personal favorites (blocked only on read-only SQLite previews).
    pub(crate) fn writes_favorites(&self) -> bool {
        matches!(self, Self::Favorite { .. } | Self::FirstFavorite(_))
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
    can_favorite: bool,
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
    match (&target.zone, target.edge) {
        (DropZone::Favorites, _) => {
            return (can_favorite
                && !store.is_readonly_sqlite()
                && doc.is_none_or(|doc| state.is_openable_doc(doc)))
            .then(|| DropPlan::FirstFavorite(source.favorite_ref()));
        }
        (DropZone::Favorite(anchor), edge)
            if !(edge == Edge::Inside && anchor.kind == FavoriteKind::Doc) =>
        {
            if !can_favorite || store.is_readonly_sqlite() {
                return None;
            }
            let favorite = source.favorite_ref();
            let after = edge == Edge::After;
            let position = if after {
                FavoritePosition::After(anchor)
            } else {
                FavoritePosition::Before(anchor)
            };
            return store
                .can_place_favorite(&favorite, position)
                .then(|| DropPlan::Favorite {
                    source: favorite,
                    anchor: anchor.clone(),
                    after,
                });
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
        (DropZone::Favorites, _) => None,
        (DropZone::Favorite(anchor), Edge::Inside) if anchor.kind == FavoriteKind::Doc => {
            link_child(&anchor.id)
        }
        (DropZone::Favorite(_), _) => None,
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
    /// Whether personal favorites can be written by DnD in the active workspace:
    /// allows an active cloud `viewer` (`ws.read_only`), while rejecting read-only SQLite
    /// previews, write-fenced workspaces, and blocked cloud access (`Sealed`/`SignedOut`/`VaultLocked`).
    pub(super) fn can_favorite_drop(&self) -> bool {
        if self.state.store.is_readonly_sqlite() || self.is_workspace_write_fenced() {
            return false;
        }
        let Some(binding) = self
            .cloud
            .active_cloud_binding(&self.state.store.active_workspace().id)
        else {
            return true;
        };
        use affine_client::AccountAccess;
        let workspace_access = self
            .cloud
            .workspace_access
            .iter()
            .find(|((scope, id), _)| scope == &binding.scope && id == &binding.remote_id)
            .map(|(_, access)| access);
        let access_blocked = matches!(
            workspace_access,
            Some(AccountAccess::Sealed | AccountAccess::SignedOut | AccountAccess::VaultLocked)
        ) || matches!(
            self.cloud.access.get(&binding.scope),
            Some(AccountAccess::Sealed | AccountAccess::SignedOut | AccountAccess::VaultLocked)
        );
        !access_blocked
    }

    /// Run the command of `plan`. Returns whether it changed the workspace or the layout, or
    /// opened the trash confirmation.
    pub(super) fn apply_drop(
        &mut self,
        plan: DropPlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if plan.writes_workspace() && self.is_workspace_readonly() {
            return false;
        }
        if plan.writes_favorites() && !self.can_favorite_drop() {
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use affine_client::{AccountAccess, remote::RemoteWorkspace};
    use affine_store::AccountScope;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        WorkspaceKind,
        cloud::CloudBinding,
        doc_store::{PendingUpdates, SessionWriter},
        editor_host::tests::open_test_shell,
        workbench::StoredWorkspaces,
    };

    fn drop_target(zone: DropZone, edge: Edge) -> DropTarget {
        DropTarget {
            zone,
            edge,
            split: None,
            expand: None,
        }
    }

    #[test]
    fn cloud_viewer_can_drop_and_reorder_favorites_but_not_link_children_or_write_workspace() {
        const TIME: i64 = 1_796_385_600_000;
        let (mut state, mut sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::new(),
            ThemeMode::Light,
            "2026-12-03",
            TIME,
        )
        .expect("open workspace");
        let workspace = state.store.active_workspace().id.clone();
        let index = sessions
            .iter()
            .position(|(id, _)| id == &workspace)
            .expect("active session");
        let (_, mut session) = sessions.swap_remove(index);
        let _ = session.drain_persist_updates();
        let session = Arc::new(Mutex::new(session));
        let editor_updates = PendingUpdates::default();
        state.store.bind_writer(SessionWriter::new(
            &workspace,
            session.clone(),
            editor_updates.clone(),
            TIME,
        ));
        state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
        let folder = state.store.create_folder("Alpha", None);
        let anchor_ref = FavoriteRef::new(FavoriteKind::Doc, "doc-arch");
        if !state.store.is_favorite(&anchor_ref) {
            assert!(state.store.toggle_favorite("doc-arch"));
        }
        assert!(state.store.is_favorite(&anchor_ref));
        assert!(
            !state
                .store
                .is_favorite(&FavoriteRef::new(FavoriteKind::Doc, "doc-board"))
        );

        let (_platform, app, handle, _window) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let scope = AccountScope {
                        origin: "https://example.com".parse().expect("origin"),
                        user_id: "viewer-1".into(),
                    };
                    shell.cloud.active_scope = Some(scope.clone());
                    shell
                        .cloud
                        .access
                        .insert(scope.clone(), AccountAccess::Active);
                    shell
                        .cloud
                        .accounts
                        .entry(scope.clone())
                        .or_default()
                        .workspaces
                        .push(RemoteWorkspace {
                            id: "remote-ws-1".into(),
                            name: "Shared".into(),
                            read_only: true,
                        });
                    shell.cloud.binding = Some(CloudBinding {
                        scope: scope.clone(),
                        remote_id: "remote-ws-1".into(),
                        shell_id: workspace.clone(),
                        session: session.clone(),
                        editor_updates: editor_updates.clone(),
                        doc_id: None,
                        collaborators: Vec::new(),
                        #[cfg(target_arch = "wasm32")]
                        web_root_revision: None,
                        #[cfg(target_arch = "wasm32")]
                        web_doc_revisions: Default::default(),
                    });
                    assert!(shell.is_cloud_workspace_readonly());
                    assert!(shell.is_workspace_readonly());
                    assert!(shell.can_favorite_drop());
                    assert!(!shell.state.store.is_readonly_sqlite());

                    let source = DragSource::doc("doc-board".to_owned(), DragOrigin::List);
                    let anchor = FavoriteRef::new(FavoriteKind::Doc, "doc-arch");

                    // Dropping onto Favorites section succeeds for active cloud viewer.
                    let first = plan(
                        &source,
                        &drop_target(DropZone::Favorites, Edge::Inside),
                        &shell.state,
                        shell.is_workspace_readonly(),
                        shell.can_favorite_drop(),
                    );
                    assert_eq!(
                        first,
                        Some(DropPlan::FirstFavorite(FavoriteRef::new(
                            FavoriteKind::Doc,
                            "doc-board"
                        )))
                    );
                    assert!(shell.apply_drop(first.unwrap(), window, cx));
                    assert!(
                        shell
                            .state
                            .store
                            .is_favorite(&FavoriteRef::new(FavoriteKind::Doc, "doc-board"))
                    );

                    // Reordering inside Favorites succeeds for active cloud viewer.
                    let reorder = plan(
                        &source,
                        &drop_target(DropZone::Favorite(anchor.clone()), Edge::After),
                        &shell.state,
                        shell.is_workspace_readonly(),
                        shell.can_favorite_drop(),
                    );
                    assert!(matches!(
                        reorder,
                        Some(DropPlan::Favorite { after: true, .. })
                    ));
                    assert!(shell.apply_drop(reorder.unwrap(), window, cx));

                    // Edge::Inside on a favorite doc (link_child) is still rejected for cloud viewer.
                    assert_eq!(
                        plan(
                            &source,
                            &drop_target(DropZone::Favorite(anchor.clone()), Edge::Inside),
                            &shell.state,
                            shell.is_workspace_readonly(),
                            shell.can_favorite_drop(),
                        ),
                        None
                    );

                    // Folder Inside, Trash, Collection, and Tag drops are still rejected for cloud viewer.
                    for target in [
                        drop_target(DropZone::Folder(folder.clone()), Edge::Inside),
                        drop_target(DropZone::Trash, Edge::Inside),
                        drop_target(DropZone::Collection("col-rust-core".into()), Edge::Inside),
                        drop_target(DropZone::Tag("design".into()), Edge::Inside),
                    ] {
                        assert_eq!(
                            plan(
                                &source,
                                &target,
                                &shell.state,
                                shell.is_workspace_readonly(),
                                shell.can_favorite_drop(),
                            ),
                            None,
                            "cloud viewer must reject {target:?}"
                        );
                    }

                    // Write-fenced workspace rejects Favorites drop and reorder in plan() & apply_drop().
                    let blocked_doc = FavoriteRef::new(FavoriteKind::Doc, "doc-journal-today");
                    assert!(!shell.state.store.is_favorite(&blocked_doc));
                    shell
                        .cloud
                        .write_fenced_workspaces
                        .insert((scope.clone(), "remote-ws-1".into()));
                    assert!(!shell.can_favorite_drop());
                    assert_eq!(
                        plan(
                            &source,
                            &drop_target(DropZone::Favorites, Edge::Inside),
                            &shell.state,
                            shell.is_workspace_readonly(),
                            shell.can_favorite_drop(),
                        ),
                        None
                    );
                    assert_eq!(
                        plan(
                            &source,
                            &drop_target(DropZone::Favorite(anchor.clone()), Edge::After),
                            &shell.state,
                            shell.is_workspace_readonly(),
                            shell.can_favorite_drop(),
                        ),
                        None
                    );
                    assert!(!shell.apply_drop(
                        DropPlan::FirstFavorite(blocked_doc.clone()),
                        window,
                        cx,
                    ));
                    assert!(!shell.state.store.is_favorite(&blocked_doc));
                    shell
                        .cloud
                        .write_fenced_workspaces
                        .remove(&(scope.clone(), "remote-ws-1".into()));
                    assert!(shell.can_favorite_drop());

                    // SignedOut, VaultLocked, and Sealed cloud access reject Favorites drop and reorder.
                    for access in [
                        AccountAccess::SignedOut,
                        AccountAccess::VaultLocked,
                        AccountAccess::Sealed,
                    ] {
                        shell.cloud.access.insert(scope.clone(), access);
                        assert!(!shell.can_favorite_drop(), "{access:?}");
                        assert_eq!(
                            plan(
                                &source,
                                &drop_target(DropZone::Favorites, Edge::Inside),
                                &shell.state,
                                shell.is_workspace_readonly(),
                                shell.can_favorite_drop(),
                            ),
                            None,
                            "{access:?}"
                        );
                        assert_eq!(
                            plan(
                                &source,
                                &drop_target(DropZone::Favorite(anchor.clone()), Edge::After),
                                &shell.state,
                                shell.is_workspace_readonly(),
                                shell.can_favorite_drop(),
                            ),
                            None,
                            "{access:?}"
                        );
                        assert!(
                            !shell.apply_drop(
                                DropPlan::FirstFavorite(blocked_doc.clone()),
                                window,
                                cx,
                            ),
                            "{access:?}"
                        );
                        assert!(!shell.state.store.is_favorite(&blocked_doc), "{access:?}");
                    }
                    shell
                        .cloud
                        .access
                        .insert(scope.clone(), AccountAccess::Active);

                    // Read-only SQLite preview still rejects Favorites drops in both plan() and apply_drop().
                    shell.state.store.sqlite_backing =
                        Some(crate::sqlite_loader::SqliteLazyBacking::new(
                            std::path::PathBuf::from("readonly.affine"),
                            "ws-ro",
                            0,
                        ));
                    assert!(shell.state.store.is_readonly_sqlite());
                    assert!(!shell.can_favorite_drop());
                    assert_eq!(
                        plan(
                            &source,
                            &drop_target(DropZone::Favorites, Edge::Inside),
                            &shell.state,
                            shell.is_workspace_readonly(),
                            shell.can_favorite_drop(),
                        ),
                        None
                    );
                    assert!(!shell.apply_drop(
                        DropPlan::FirstFavorite(blocked_doc.clone()),
                        window,
                        cx,
                    ));
                    assert!(!shell.state.store.is_favorite(&blocked_doc));
                })
                .expect("desktop shell");
        });
    }
}
