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

    pub(super) fn push(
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

/// The drop zone, the collapsed tree state, and the drag source of a sidebar row.
fn row_roles(
    row: &SidebarRow,
    store: &DesktopDocStore,
    views: &DocViews,
    sidebar: &SidebarState,
) -> (Option<DropZone>, Option<ExpandKey>, Option<DragSource>) {
    let doc_path = |path: DocPath| can_expand(sidebar, &path).then_some(ExpandKey::Doc(path));
    let favorite = |target: FavoriteRef, expand| {
        (
            Some(DropZone::Favorite(target.clone())),
            expand,
            Some(DragSource::favorite(target)),
        )
    };
    let listed = |entity| {
        Some(DragSource {
            entity,
            origin: DragOrigin::List,
        })
    };
    match row {
        SidebarRow::Folder { id, .. } => (
            Some(DropZone::Folder(id.clone())),
            Some(ExpandKey::Tree(Expand::Folder(id.clone()))),
            Some(DragSource {
                entity: DragEntity::Folder(id.clone()),
                origin: DragOrigin::TreeRow(id.clone()),
            }),
        ),
        SidebarRow::FolderDoc {
            link_id, doc_id, ..
        } => (
            Some(DropZone::DocLink {
                link: link_id.clone(),
                doc: doc_id.clone(),
            }),
            doc_path(DocPath::new(DocRoot::Folder(link_id.clone()), doc_id)),
            Some(DragSource::doc(
                doc_id,
                DragOrigin::TreeRow(link_id.clone()),
            )),
        ),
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
            (
                Some(DropZone::GroupLink(link_id.clone())),
                None,
                entity.map(|entity| DragSource {
                    entity,
                    origin: DragOrigin::TreeRow(link_id.clone()),
                }),
            )
        }
        SidebarRow::Section(SidebarSection::Folders) => (Some(DropZone::Root), None, None),
        SidebarRow::EmptySection(SidebarSection::Favorites) => {
            (Some(DropZone::EmptyFavorites), None, None)
        }
        SidebarRow::Trash => (Some(DropZone::Trash), None, None),
        SidebarRow::Tag(index) => match views.tags.get(*index) {
            Some(tag) => {
                let id = tag.definition.id.clone();
                (
                    Some(DropZone::Tag(id.clone())),
                    Some(ExpandKey::Tree(Expand::Group(TreeGroup::Tag(id.clone())))),
                    listed(DragEntity::Tag(id)),
                )
            }
            None => (None, None, None),
        },
        SidebarRow::Collection(index) => match store.collections.get(*index) {
            Some(collection) => {
                let id = collection.id.clone();
                (
                    Some(DropZone::Collection(id.clone())),
                    Some(ExpandKey::Tree(Expand::Group(TreeGroup::Collection(
                        id.clone(),
                    )))),
                    listed(DragEntity::Collection(id)),
                )
            }
            None => (None, None, None),
        },
        SidebarRow::Favorite(doc_id) => favorite(
            FavoriteRef::new(FavoriteKind::Doc, doc_id.as_str()),
            doc_path(DocPath::new(DocRoot::Favorites, doc_id)),
        ),
        SidebarRow::FavoriteFolder { id, depth: 0, .. } => favorite(
            FavoriteRef::new(FavoriteKind::Folder, id.as_str()),
            Some(ExpandKey::Tree(Expand::Favorite(
                FavoriteExpansion::Folder(vec![id.clone()]),
            ))),
        ),
        SidebarRow::FavoriteGroup(target) => favorite(
            target.clone(),
            Some(ExpandKey::Tree(Expand::Favorite(FavoriteExpansion::Group(
                target.clone(),
            )))),
        ),
        SidebarRow::GroupDoc { group, doc_id } => {
            let root = match group {
                TreeGroup::Collection(id) => DocRoot::Collection(id.clone()),
                TreeGroup::Tag(id) => DocRoot::Tag(id.clone()),
            };
            (
                Some(DropZone::Doc(doc_id.clone())),
                doc_path(DocPath::new(root, doc_id)),
                Some(DragSource::doc(doc_id, DragOrigin::List)),
            )
        }
        SidebarRow::FavoriteDoc { path, .. } | SidebarRow::LinkedDoc { path, .. } => (
            Some(DropZone::Doc(path.doc_id().to_owned())),
            doc_path(path.clone()),
            Some(DragSource::doc(path.doc_id(), DragOrigin::List)),
        ),
        _ => (None, None, None),
    }
}

/// Wrap a sidebar row with its drop candidate, its drag start, and its drop indicator.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sidebar_drop_row(
    row: &SidebarRow,
    element: AnyElement,
    dnd: &DndState,
    store: &DesktopDocStore,
    views: &DocViews,
    sidebar: &SidebarState,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> AnyElement {
    if store.is_readonly_sqlite() {
        return element;
    }
    let (zone, expand, source) = row_roles(row, store, views, sidebar);
    if zone.is_none() && source.is_none() {
        return element;
    }
    let edge = dnd
        .session
        .as_ref()
        .and_then(|session| session.target.as_ref())
        .filter(|target| Some(&target.zone) == zone.as_ref())
        .map(|target| target.edge);
    let top = if zone == Some(DropZone::Root) {
        4.0
    } else {
        0.0
    };
    let mut wrapper = div().w_full().flex_shrink(0.0).child(element);
    if let Some(zone) = zone {
        let hits = dnd.hits.clone();
        wrapper = wrapper.child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    hits.push(bounds, window.content_mask().bounds, zone, expand);
                },
            )
            .absolute()
            .top(px(top))
            .bottom(px(0.0))
            .left(px(0.0))
            .right(px(0.0)),
        );
    }
    if let Some(source) = source {
        wrapper = wrapper.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |shell, event: &ui::MouseDownEvent, window, _| {
                shell.begin_drag(source.clone(), event.position, window);
            }),
        );
    }
    if let Some(edge) = edge {
        let indicator = div()
            .absolute()
            .left(px(4.0))
            .right(px(4.0))
            .rounded(px(3.0));
        wrapper = wrapper.child(match edge {
            Edge::Before => indicator.top(px(top)).h(px(2.0)).bg(palette.accent),
            Edge::After => indicator.bottom(px(0.0)).h(px(2.0)).bg(palette.accent),
            Edge::Inside => indicator
                .top(px(top))
                .bottom(px(0.0))
                .border(px(1.0))
                .border_color(palette.accent),
        });
    }
    wrapper.into_any_element()
}

/// The drop candidate of the body of pane `pane`, while a drag runs.
pub(crate) fn pane_drop_zone(dnd: &DndState, pane: PaneId) -> Option<impl IntoElement + use<>> {
    if !dnd.is_dragging() {
        return None;
    }
    let hits = dnd.hits.clone();
    Some(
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
        .size_full(),
    )
}
