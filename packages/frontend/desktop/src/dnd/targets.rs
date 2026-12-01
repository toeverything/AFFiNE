//! Drop candidates: the rows and panes that a frame painted, hit-tested in window coordinates
//! inside their visible clip rectangles.

use std::{cell::RefCell, rc::Rc};

use affine_client::organize::LinkKind;
use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::{
    AnyElement, Bounds, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, Point, Styled, canvas, div, px,
};

use super::{DndState, DragEntity, DragOrigin, DragSource, DropTarget, DropZone, Edge, ExpandKey};
use crate::{
    DesktopPalette,
    doc_store::{DesktopDocStore, DocViews},
    sidebar::{SidebarSection, SidebarState},
    sidebar_tree::{
        DocPath, DocRoot, Expand, FavoriteExpansion, SidebarRow, TreeGroup, can_expand,
    },
    split_view::{PaneId, SplitEdge},
    workbench::DesktopShellView,
};

/// The largest gap in pixels between two panes that still makes one seam.
const SEAM_TOLERANCE: f32 = 1.0;
/// The widest edge of a pane that opens a split view.
const SPLIT_EDGE_MAX: f32 = 160.0;

#[derive(Debug)]
struct Hit {
    bounds: Bounds<Pixels>,
    clipped: Bounds<Pixels>,
    zone: DropZone,
    expand: Option<ExpandKey>,
}

/// The drop candidates of the last painted frame, in paint order.
#[derive(Clone, Debug, Default)]
pub(crate) struct HitRegistry(Rc<RefCell<Vec<Hit>>>);

impl HitRegistry {
    pub(crate) fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    pub(crate) fn push(
        &self,
        bounds: Bounds<Pixels>,
        clip: Bounds<Pixels>,
        zone: DropZone,
        expand: Option<ExpandKey>,
    ) {
        let clipped = bounds.intersect(&clip);
        if clipped.size.width > px(0.0) && clipped.size.height > px(0.0) {
            self.0.borrow_mut().push(Hit {
                bounds,
                clipped,
                zone,
                expand,
            });
        }
    }

    /// The bounds of the body of pane `pane`.
    pub(crate) fn pane_bounds(&self, pane: PaneId) -> Option<Bounds<Pixels>> {
        let hits = self.0.borrow();
        let hit = hits.iter().find(|hit| hit.zone == DropZone::Pane(pane))?;
        Some(hit.bounds)
    }

    /// The pane whose body is the topmost candidate under `point`.
    pub(crate) fn pane_at(&self, point: Point<Pixels>) -> Option<PaneId> {
        let hits = self.0.borrow();
        match hits
            .iter()
            .rev()
            .find(|hit| hit.clipped.contains(&point))?
            .zone
        {
            DropZone::Pane(pane) => Some(pane),
            _ => None,
        }
    }

    /// The topmost candidate under `point`, with the edge that the pointer picks.
    pub(crate) fn target_at(&self, point: Point<Pixels>) -> Option<DropTarget> {
        let hits = self.0.borrow();
        let hit = hits.iter().rev().find(|hit| hit.clipped.contains(&point))?;
        let height = f32::from(hit.bounds.size.height).max(1.0);
        let fraction = f32::from(point.y - hit.bounds.top()) / height;
        let three_way = || match fraction {
            f if f < 0.25 => Edge::Before,
            f if f > 0.75 => Edge::After,
            _ => Edge::Inside,
        };
        let (zone, edge, split) = match &hit.zone {
            DropZone::Folder(_) | DropZone::DocLink { .. } => (hit.zone.clone(), three_way(), None),
            DropZone::Favorite(target) if target.kind == FavoriteKind::Doc => {
                (hit.zone.clone(), three_way(), None)
            }
            DropZone::Favorite(_) | DropZone::GroupLink(_) if fraction < 0.5 => {
                (hit.zone.clone(), Edge::Before, None)
            }
            DropZone::Favorite(_) | DropZone::GroupLink(_) => (hit.zone.clone(), Edge::After, None),
            DropZone::AppTab(_) => {
                let edge = if point.x < hit.bounds.center().x {
                    Edge::Before
                } else {
                    Edge::After
                };
                (hit.zone.clone(), edge, None)
            }
            DropZone::Pane(pane) => {
                let width = f32::from(hit.bounds.size.width);
                let reach = (width * 0.25).min(SPLIT_EDGE_MAX);
                let x = f32::from(point.x - hit.bounds.left());
                let edge = if x < reach {
                    SplitEdge::Left
                } else if width - x < reach {
                    SplitEdge::Right
                } else {
                    return None;
                };
                // The seam between two panes is one target: the left edge of the right pane.
                let right = hit.bounds.right();
                let (pane, edge) = match hits.iter().find_map(|next| match next.zone {
                    DropZone::Pane(id)
                        if edge == SplitEdge::Right
                            && (f32::from(next.bounds.left()) - f32::from(right)).abs()
                                <= SEAM_TOLERANCE =>
                    {
                        Some(id)
                    }
                    _ => None,
                }) {
                    Some(next) => (next, SplitEdge::Left),
                    None => (*pane, edge),
                };
                (DropZone::Pane(pane), Edge::Inside, Some(edge))
            }
            _ => (hit.zone.clone(), Edge::Inside, None),
        };
        Some(DropTarget {
            zone,
            edge,
            split,
            expand: hit.expand.clone(),
        })
    }
}

/// The drag source of a sidebar row, if it can be dragged.
fn row_drag_source(
    row: &SidebarRow,
    store: &DesktopDocStore,
    views: &DocViews,
) -> Option<DragSource> {
    let listed = |entity| {
        Some(DragSource {
            entity,
            origin: DragOrigin::List,
        })
    };
    match row {
        SidebarRow::Folder { id, .. } => Some(DragSource {
            entity: DragEntity::Folder(id.clone()),
            origin: DragOrigin::TreeRow(id.clone()),
        }),
        SidebarRow::FolderDoc {
            link_id, doc_id, ..
        } => Some(DragSource::doc(
            doc_id,
            DragOrigin::TreeRow(link_id.clone()),
        )),
        SidebarRow::FolderGroup {
            link_id,
            kind,
            index,
            favorite_path,
            ..
        } if favorite_path.is_empty() => {
            let entity = match kind {
                LinkKind::Collection => store
                    .collections
                    .get(*index)
                    .map(|collection| DragEntity::Collection(collection.id.clone())),
                _ => views
                    .tags
                    .get(*index)
                    .map(|tag| DragEntity::Tag(tag.definition.id.clone())),
            };
            entity.map(|entity| DragSource {
                entity,
                origin: DragOrigin::TreeRow(link_id.clone()),
            })
        }
        SidebarRow::Tag(index) => views
            .tags
            .get(*index)
            .and_then(|tag| listed(DragEntity::Tag(tag.definition.id.clone()))),
        SidebarRow::Collection(index) => store
            .collections
            .get(*index)
            .and_then(|collection| listed(DragEntity::Collection(collection.id.clone()))),
        SidebarRow::Favorite(doc_id) => Some(DragSource::favorite(FavoriteRef::new(
            FavoriteKind::Doc,
            doc_id.as_str(),
        ))),
        SidebarRow::FavoriteFolder { id, depth: 0, .. } => Some(DragSource::favorite(
            FavoriteRef::new(FavoriteKind::Folder, id.as_str()),
        )),
        SidebarRow::FavoriteGroup(target) => Some(DragSource::favorite(target.clone())),
        SidebarRow::GroupDoc { doc_id, .. } => Some(DragSource::doc(doc_id, DragOrigin::List)),
        SidebarRow::FavoriteDoc { path, .. } | SidebarRow::LinkedDoc { path, .. } => {
            Some(DragSource::doc(path.doc_id(), DragOrigin::List))
        }
        _ => None,
    }
}

/// The drop zone and collapsed tree state of a sidebar row, while a drag runs.
fn row_drop_zone(
    row: &SidebarRow,
    store: &DesktopDocStore,
    views: &DocViews,
    sidebar: &SidebarState,
) -> Option<(DropZone, Option<ExpandKey>)> {
    let doc_path = |path: DocPath| can_expand(sidebar, &path).then_some(ExpandKey::Doc(path));
    match row {
        SidebarRow::Folder { id, .. } => Some((
            DropZone::Folder(id.clone()),
            Some(ExpandKey::Tree(Expand::Folder(id.clone()))),
        )),
        SidebarRow::FolderDoc {
            link_id, doc_id, ..
        } => Some((
            DropZone::DocLink {
                link: link_id.clone(),
                doc: doc_id.clone(),
            },
            doc_path(DocPath::new(DocRoot::Folder(link_id.clone()), doc_id)),
        )),
        SidebarRow::FolderGroup {
            link_id,
            favorite_path,
            ..
        } if favorite_path.is_empty() => Some((DropZone::GroupLink(link_id.clone()), None)),
        SidebarRow::Section(SidebarSection::Favorites)
        | SidebarRow::EmptySection(SidebarSection::Favorites) => Some((DropZone::Favorites, None)),
        SidebarRow::Trash => Some((DropZone::Trash, None)),
        SidebarRow::Tag(index) => views.tags.get(*index).map(|tag| {
            let id = tag.definition.id.clone();
            (
                DropZone::Tag(id.clone()),
                Some(ExpandKey::Tree(Expand::Group(TreeGroup::Tag(id)))),
            )
        }),
        SidebarRow::Collection(index) => store.collections.get(*index).map(|collection| {
            let id = collection.id.clone();
            (
                DropZone::Collection(id.clone()),
                Some(ExpandKey::Tree(Expand::Group(TreeGroup::Collection(id)))),
            )
        }),
        SidebarRow::Favorite(doc_id) => Some((
            DropZone::Favorite(FavoriteRef::new(FavoriteKind::Doc, doc_id.as_str())),
            doc_path(DocPath::new(DocRoot::Favorites, doc_id)),
        )),
        SidebarRow::FavoriteFolder { id, depth: 0, .. } => Some((
            DropZone::Favorite(FavoriteRef::new(FavoriteKind::Folder, id.as_str())),
            Some(ExpandKey::Tree(Expand::Favorite(
                FavoriteExpansion::Folder(vec![id.clone()]),
            ))),
        )),
        SidebarRow::FavoriteGroup(target) => Some((
            DropZone::Favorite(target.clone()),
            Some(ExpandKey::Tree(Expand::Favorite(FavoriteExpansion::Group(
                target.clone(),
            )))),
        )),
        SidebarRow::GroupDoc { group, doc_id } => {
            let root = match group {
                TreeGroup::Collection(id) => DocRoot::Collection(id.clone()),
                TreeGroup::Tag(id) => DocRoot::Tag(id.clone()),
            };
            Some((
                DropZone::Doc(doc_id.clone()),
                doc_path(DocPath::new(root, doc_id)),
            ))
        }
        SidebarRow::FavoriteDoc { path, .. } | SidebarRow::LinkedDoc { path, .. } => Some((
            DropZone::Doc(path.doc_id().to_owned()),
            doc_path(path.clone()),
        )),
        _ => None,
    }
}

/// Drag source and (when dragging) drop zone extracted before `render_row` consumes the row.
pub(crate) struct SidebarRowDnd {
    source: Option<DragSource>,
    drop: Option<(DropZone, Option<ExpandKey>)>,
}

/// Extract drag source and active-drag drop zone metadata for a sidebar row.
pub(crate) fn prepare_sidebar_dnd(
    row: &SidebarRow,
    dnd: &DndState,
    store: &DesktopDocStore,
    views: &DocViews,
    sidebar: &SidebarState,
) -> SidebarRowDnd {
    if store.is_readonly_sqlite() {
        return SidebarRowDnd {
            source: None,
            drop: None,
        };
    }
    SidebarRowDnd {
        source: row_drag_source(row, store, views),
        drop: dnd
            .is_dragging()
            .then(|| row_drop_zone(row, store, views, sidebar))
            .flatten(),
    }
}

/// Wrap a sidebar row with its drag start and (while dragging) its drop candidate and indicator.
pub(crate) fn wrap_sidebar_dnd(
    row_dnd: SidebarRowDnd,
    element: AnyElement,
    dnd: &DndState,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> AnyElement {
    if row_dnd.drop.is_none() && row_dnd.source.is_none() {
        return element;
    }
    let mut wrapper = div().w_full().flex_shrink(0.0).child(element);
    if let Some((zone, expand)) = row_dnd.drop {
        let edge = dnd
            .session
            .as_ref()
            .and_then(|session| session.target.as_ref())
            .filter(|target| target.zone == zone)
            .map(|target| target.edge);
        let edge = edge.filter(|_| zone != DropZone::Favorites);
        let hits = dnd.hits.clone();
        wrapper = wrapper.child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    hits.push(bounds, window.content_mask().bounds, zone, expand);
                },
            )
            .absolute()
            .top_0()
            .bottom(px(0.0))
            .left(px(0.0))
            .right(px(0.0)),
        );
        if let Some(edge) = edge {
            let indicator = div()
                .absolute()
                .left(px(4.0))
                .right(px(4.0))
                .rounded(px(3.0));
            wrapper = wrapper.child(match edge {
                Edge::Before => indicator.top_0().h(px(2.0)).bg(palette.accent),
                Edge::After => indicator.bottom(px(0.0)).h(px(2.0)).bg(palette.accent),
                Edge::Inside => indicator
                    .top_0()
                    .bottom(px(0.0))
                    .border(px(1.0))
                    .border_color(palette.accent),
            });
        }
    }
    if let Some(source) = row_dnd.source {
        wrapper = wrapper.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |shell, event: &ui::MouseDownEvent, window, _| {
                shell.begin_drag(source.clone(), event.position, window);
            }),
        );
    }
    wrapper.into_any_element()
}

/// Record the pane even before a shell drag starts so its edge can take an editor drag.
pub(crate) fn pane_drop_zone(dnd: &DndState, pane: PaneId) -> impl IntoElement + use<> {
    let hits = dnd.hits.clone();
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            hits.push(
                bounds,
                window.content_mask().bounds,
                DropZone::Pane(pane),
                None,
            );
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use ui::point;

    use super::*;
    use crate::dnd::tests::Ui;

    #[test]
    fn idle_sidebar_frame_registers_no_drop_hits() {
        let ui = Ui::new();
        ui.snapshot_frame();
        let tag_bounds = ui.bounds("desktop.sidebar.tag.release");
        assert!(tag_bounds.size.width > px(0.0) && tag_bounds.size.height > px(0.0));
        ui.shell(|shell, _, _| {
            assert!(!shell.dnd.is_dragging());
            let hits = shell.dnd.hits.0.borrow();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].zone, DropZone::Pane(shell.state.split.active().id));
        });
    }

    #[test]
    fn tab_drag_activation_notifies_shell_once_and_drops_on_sidebar() {
        let ui = Ui::new();
        let tag = ui.bounds("desktop.sidebar.tag.release").center();
        ui.shell(|shell, _, cx| {
            shell
                .state
                .open_app_tab(crate::split_view::DocViewMode::Page);
            shell
                .state
                .navigate_active_pane(crate::split_view::DesktopRoute::Doc("doc-board".into()));
            cx.notify();
        });
        ui.frame();
        let tab = ui.bounds("desktop.app_tabs.tab.1").center();
        let shell_notes = Rc::new(Cell::new(0usize));
        let _subscription = ui.app.update(|cx| {
            let entity = ui.handle.entity(cx).expect("desktop shell entity");
            let notes = shell_notes.clone();
            cx.observe(&entity, move |_, _| notes.set(notes.get() + 1))
        });

        let pane_center = ui.bounds("desktop.pane.0").center();
        ui.down(tab);
        ui.mv(point(tab.x, tag.y));
        assert!(shell_notes.get() >= 1);
        ui.shell(|shell, _, _| {
            assert!(shell.dnd.is_dragging());
            assert!(!shell.dnd.hits.0.borrow().is_empty());
        });

        shell_notes.set(0);
        for step in 1..=60 {
            ui.mv(point(pane_center.x + px(step as f32), pane_center.y));
        }
        assert_eq!(shell_notes.get(), 0);

        ui.mv(tag);
        ui.up(tag);
        assert_eq!(ui.writes(), 1);
        ui.shell(|shell, _, _| {
            let tags = &shell
                .state
                .store
                .get_doc("doc-board")
                .expect("doc")
                .meta
                .tags;
            assert!(tags.iter().any(|tag| tag == "release"));
        });
    }
}
