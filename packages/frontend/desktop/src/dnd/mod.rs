//! One drag session per window for drags between the sidebar tree, the document lists, the
//! app tabs, the split view, and the editors of the panes.
//!
//! Rows and panes only report drop candidates (`targets.rs`). The session picks one target
//! under the pointer, and `dispatch.rs` writes the drop once, on the release of the gesture.
//! Where no row or pane edge takes a document, the editor under the pointer takes it
//! (`editor_bridge.rs`).

use std::time::Duration;

use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::{
    AppContext, Bounds, Context, Entity, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    Task, Window,
};

use crate::{
    sidebar::SidebarState,
    sidebar_tree::{DocPath, Expand},
    split_view::{PaneId, SplitEdge},
    workbench::DesktopShellView,
};

mod dispatch;
mod editor_bridge;
#[cfg(test)]
mod editor_bridge_tests;
mod external;
#[cfg(test)]
mod external_tests;
#[cfg(test)]
mod guard_tests;
#[cfg(not(target_arch = "wasm32"))]
mod native_file_drop;
mod preview;
mod targets;
#[cfg(test)]
mod tests;
#[cfg(target_arch = "wasm32")]
pub(crate) mod wasm_external_drop;

pub(crate) use dispatch::app_tab_insert_index;
pub(crate) use preview::{DragPreview, render_split_indicator};
pub(crate) use targets::{HitRegistry, pane_drop_zone, prepare_sidebar_dnd, wrap_sidebar_dnd};

/// The pointer travel in pixels that starts a drag.
const DRAG_THRESHOLD: f32 = 4.0;
/// The hover time on a collapsed row that expands it.
pub(crate) const AUTO_EXPAND_DELAY: Duration = Duration::from_millis(1_000);

/// The workspace entity that a drag carries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DragEntity {
    Doc(String),
    Folder(String),
    Collection(String),
    Tag(String),
}

/// The place where a drag starts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DragOrigin {
    /// A folder row or a document link row of the Organize tree, by its row ID.
    TreeRow(String),
    /// A top-level row of the Favorites section.
    Favorite(FavoriteRef),
    /// A document, collection, or tag row of another sidebar section or of a document list.
    List,
    /// An app tab, by the pane that holds the tab strip and the tab ID inside that pane.
    AppTab { pane: PaneId, tab: u64 },
    /// A linked or synced card of a block drag that left the editor of pane `pane`, which
    /// shows `source_doc`.
    Editor {
        pane: PaneId,
        source_doc: String,
        block_id: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DragSource {
    pub(crate) entity: DragEntity,
    pub(crate) origin: DragOrigin,
}

impl DragSource {
    pub(crate) fn doc(id: impl Into<String>, origin: DragOrigin) -> Self {
        Self {
            entity: DragEntity::Doc(id.into()),
            origin,
        }
    }

    pub(crate) fn favorite(target: FavoriteRef) -> Self {
        let id = target.id.clone();
        let entity = match target.kind {
            FavoriteKind::Doc => DragEntity::Doc(id),
            FavoriteKind::Folder => DragEntity::Folder(id),
            FavoriteKind::Collection => DragEntity::Collection(id),
            FavoriteKind::Tag => DragEntity::Tag(id),
        };
        Self {
            entity,
            origin: DragOrigin::Favorite(target),
        }
    }

    pub(crate) fn doc_id(&self) -> Option<&str> {
        match &self.entity {
            DragEntity::Doc(id) => Some(id),
            _ => None,
        }
    }
}

/// The part of a row or a pane that takes a drop.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DropZone {
    Folder(String),
    /// An Organize tree row that links a document.
    DocLink {
        link: String,
        doc: String,
    },
    /// An Organize tree row that links a collection or a tag. It takes a drop before or after
    /// it only.
    GroupLink(String),
    Tag(String),
    Collection(String),
    /// A top-level row of the Favorites section.
    Favorite(FavoriteRef),
    /// The Favorites header or its empty section.
    Favorites,
    /// An app tab in the top strip. The pointer picks the left or right edge.
    AppTab(u64),
    /// The space after the app tabs.
    AppTabsSpacer,
    /// A document row that takes only a child link.
    Doc(String),
    Trash,
    /// The body of a pane. The pointer picks the edge.
    Pane(PaneId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Edge {
    Before,
    Inside,
    After,
}

/// The tree state that a long hover on a collapsed row opens.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ExpandKey {
    Tree(Expand),
    Doc(DocPath),
}

impl ExpandKey {
    fn is_open(&self, sidebar: &SidebarState) -> bool {
        match self {
            Self::Tree(expand) => expand.is_open(sidebar),
            Self::Doc(path) => sidebar.expanded_docs.contains(path),
        }
    }

    fn open(&self, sidebar: &mut SidebarState) {
        match self {
            Self::Tree(expand) if !expand.is_open(sidebar) => expand.toggle(sidebar),
            Self::Tree(_) => {}
            Self::Doc(path) => {
                sidebar.expanded_docs.insert(path.clone());
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DropTarget {
    pub(crate) zone: DropZone,
    pub(crate) edge: Edge,
    /// The side of the pane for [`DropZone::Pane`].
    pub(crate) split: Option<SplitEdge>,
    /// The collapsed row that a long hover on [`Edge::Inside`] expands.
    pub(crate) expand: Option<ExpandKey>,
}

/// The single drag of a window.
pub(crate) struct DesktopDragSession {
    generation: u64,
    pub(crate) source: DragSource,
    workspace: String,
    origin: Point<Pixels>,
    pointer: Point<Pixels>,
    pub(crate) active: bool,
    pub(crate) canceled: bool,
    pub(crate) target: Option<DropTarget>,
    /// The bounds of the pane of a split view target, as the last frame painted it.
    pub(crate) split_area: Option<Bounds<Pixels>>,
    /// The pane whose editor takes the drop when no shell target does.
    pub(crate) editor: Option<PaneId>,
    /// A block drag paused until its pointer leaves the split edge or is released there.
    suspended_editor: Option<Entity<playground::PlaygroundView>>,
    /// The tab strip drives a drag of an app tab with its own window listener.
    external: bool,
    /// The pointer of an app tab drag is inside the tab strip.
    in_strip: bool,
    hover: Option<(u64, ExpandKey)>,
    hover_task: Option<Task<()>>,
}

impl DesktopDragSession {
    fn new(generation: u64, source: DragSource, workspace: String, origin: Point<Pixels>) -> Self {
        Self {
            generation,
            source,
            workspace,
            origin,
            pointer: origin,
            active: false,
            canceled: false,
            target: None,
            split_area: None,
            editor: None,
            suspended_editor: None,
            external: false,
            in_strip: false,
            hover: None,
            hover_task: None,
        }
    }

    fn cross_threshold(&mut self) -> bool {
        let dx = f32::from(self.pointer.x - self.origin.x);
        let dy = f32::from(self.pointer.y - self.origin.y);
        self.active |= dx * dx + dy * dy > DRAG_THRESHOLD * DRAG_THRESHOLD;
        self.active
    }
}

/// The drag state of a window: the session, the drop candidates of the last frame, and the
/// floating preview.
pub(crate) struct DndState {
    pub(crate) session: Option<DesktopDragSession>,
    pub(crate) hits: HitRegistry,
    pub(crate) preview: Entity<DragPreview>,
    generation: u64,
    external_hover: Option<PaneId>,
    pending_external_drop: Option<external::PendingExternalDrop>,
    #[cfg(not(target_arch = "wasm32"))]
    native_drag_canceled: bool,
    #[cfg(not(target_arch = "wasm32"))]
    native_hover_was_active: bool,
    /// Store writes of drops, for tests and benchmarks.
    pub(crate) writes: u64,
}

impl DndState {
    pub(crate) fn new(cx: &mut Context<DesktopShellView>) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let shell = cx.weak_entity();
        Self {
            session: None,
            hits: HitRegistry::default(),
            preview: cx.new(|_| {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    DragPreview::with_shell(shell)
                }
                #[cfg(target_arch = "wasm32")]
                {
                    DragPreview::default()
                }
            }),
            generation: 0,
            external_hover: None,
            pending_external_drop: None,
            #[cfg(not(target_arch = "wasm32"))]
            native_drag_canceled: false,
            #[cfg(not(target_arch = "wasm32"))]
            native_hover_was_active: false,
            writes: 0,
        }
    }

    fn next_generation(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    /// Whether a drag shows its drop targets.
    pub(crate) fn is_dragging(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.active && !s.canceled)
    }
}

impl DesktopShellView {
    /// Start a possible drag of `source` at a left press. It becomes a drag when the pointer
    /// moves past the threshold.
    pub(crate) fn begin_drag(
        &mut self,
        source: DragSource,
        position: Point<Pixels>,
        window: &Window,
    ) {
        if window.last_input_was_touch()
            || self.state.store.is_readonly_sqlite()
            || self.dnd.external_hover.is_some()
        {
            return;
        }
        let generation = self.dnd.next_generation();
        let workspace = self.state.store.active_workspace().id.clone();
        self.dnd.session = Some(DesktopDragSession::new(
            generation, source, workspace, position,
        ));
    }

    /// Start a possible drag of an app tab at a left press. The tab strip listener drives it.
    /// The press fixes the pane, the tab, and the document that the tab shows. A tab without
    /// an openable document, a read-only workspace, and a touch start no drag here; the tab
    /// strip still reorders such a tab.
    pub(crate) fn begin_tab_drag(
        &mut self,
        pane: PaneId,
        tab: u64,
        position: Point<Pixels>,
        window: &Window,
    ) {
        self.dnd.session = None;
        if window.last_input_was_touch()
            || self.state.store.is_readonly_sqlite()
            || self.dnd.external_hover.is_some()
        {
            return;
        }
        let Some(doc) = self.app_tab_doc(pane, tab).map(str::to_owned) else {
            return;
        };
        if !self.state.is_openable_doc(&doc) {
            return;
        }
        let generation = self.dnd.next_generation();
        let workspace = self.state.store.active_workspace().id.clone();
        let source = DragSource::doc(doc, DragOrigin::AppTab { pane, tab });
        let mut session = DesktopDragSession::new(generation, source, workspace, position);
        session.external = true;
        self.dnd.session = Some(session);
    }

    /// The document that tab `tab` of the strip in pane `pane` shows.
    fn app_tab_doc(&self, pane: PaneId, tab: u64) -> Option<&str> {
        let strip = self
            .state
            .split
            .panes
            .first()
            .filter(|strip| strip.id == pane)?;
        strip
            .tabs
            .iter()
            .find(|item| item.id == tab)?
            .route
            .doc_id()
    }

    /// Cancel the drag: no later event of the gesture writes. Escape, a lost window focus, a
    /// lost pointer capture, a removed source or target, and a workspace switch all come here.
    /// Returns whether a drag was running.
    pub(crate) fn cancel_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let generation = self.dnd.next_generation();
        let Some(session) = self.dnd.session.as_mut().filter(|s| !s.canceled) else {
            return false;
        };
        session.generation = generation;
        session.canceled = true;
        session.target = None;
        session.editor = None;
        session.hover = None;
        session.hover_task = None;
        self.finish_suspended_editor_drag(cx);
        self.dnd.preview.update(cx, |preview, cx| preview.hide(cx));
        cx.notify();
        true
    }

    /// Escape cancels the drag here, except the drag of an app tab: the tab strip takes that
    /// key and cancels both its reorder and the drag.
    pub(crate) fn cancel_drag_on_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.cancel_external_drop(cx) {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.dnd.native_drag_canceled = cx.has_active_drag();
            }
            return true;
        }
        !self.dnd.session.as_ref().is_some_and(|s| s.external) && self.cancel_drag(cx)
    }

    /// Clear the drag at the end of the gesture.
    fn end_drag(&mut self, cx: &mut Context<Self>) {
        self.finish_suspended_editor_drag(cx);
        self.dnd.next_generation();
        if self.dnd.session.take().is_some_and(|s| s.active) {
            self.dnd.preview.update(cx, |preview, cx| preview.hide(cx));
            cx.notify();
        }
    }

    /// A pointer move of the window. Returns whether the drag took it.
    pub(crate) fn move_drag_pointer(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if cx.has_active_drag() {
            // An element drag, such as the right sidebar reorder, owns the pointer.
            self.end_drag(cx);
            return false;
        }
        if event.pressed_button == Some(MouseButton::Left) {
            if self.dnd.session.is_none() {
                return self.adopt_editor_drag(event.position, window, cx);
            }
            if self
                .return_editor_drag(event.position, window, cx)
                .is_some()
            {
                return false;
            }
        }
        let Some(session) = self.dnd.session.as_mut().filter(|s| !s.external) else {
            return false;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            let canceled = session.canceled;
            self.end_drag(cx);
            return canceled;
        }
        if session.canceled {
            return true;
        }
        session.pointer = event.position;
        let was_active = session.active;
        if !session.cross_threshold() {
            return false;
        }
        if !was_active {
            self.dnd.preview.update(cx, |preview, cx| {
                preview.show(&self.state, &session.source, event.position, cx);
            });
            cx.notify();
        }
        if self.check_drag(window.is_window_active(), cx) {
            self.dnd
                .preview
                .update(cx, |preview, cx| preview.move_to(event.position, cx));
            self.retarget_drag(cx);
        }
        true
    }

    /// The release of the gesture. Returns whether the drag took it.
    pub(crate) fn drop_drag_pointer(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.dnd.session.is_none() {
            if cx.has_active_drag() || !self.adopt_editor_drag(event.position, window, cx) {
                return false;
            }
        } else if let Some(editor) = self.return_editor_drag(event.position, window, cx) {
            // The editor's release uses the slot from its last pointer move.
            editor.update(cx, |view, cx| {
                view.resume_block_drag(event.position, window, cx);
            });
            return false;
        }
        let Some(session) = self.dnd.session.as_mut().filter(|s| !s.external) else {
            return false;
        };
        if !session.active && !session.canceled {
            self.dnd.session = None;
            return false;
        }
        session.pointer = event.position;
        self.commit_at_release(window, cx);
        self.end_drag(cx);
        true
    }

    /// Check the drag again after a frame: a lost window focus or a modal dialog cancels it,
    /// and rows that scrolled, expanded, or moved under a pointer that stands still take the
    /// drop. Window focus changes draw the window again, so they come here too.
    pub(crate) fn refresh_drag_target(&mut self, window_active: bool, cx: &mut Context<Self>) {
        self.refresh_external_drop(window_active, cx);
        if self.dnd.is_dragging() && self.check_drag(window_active, cx) {
            self.retarget_drag(cx);
        }
    }

    /// Move the drag of an app tab past its threshold. `escaped` tells that the pointer is
    /// outside the tab strip. Returns whether a target outside the strip takes the drop.
    pub(crate) fn move_tab_drag(
        &mut self,
        position: Point<Pixels>,
        escaped: bool,
        window_active: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(session) = self
            .dnd
            .session
            .as_mut()
            .filter(|s| s.external && !s.canceled)
        else {
            return false;
        };
        let was_active = session.active;
        (session.active, session.pointer, session.in_strip) = (true, position, !escaped);
        if !was_active {
            cx.notify();
        }
        if !self.check_drag(window_active, cx) {
            return false;
        }
        let Some(session) = self.dnd.session.as_ref() else {
            return false;
        };
        self.dnd.preview.update(cx, |preview, cx| {
            if !escaped {
                preview.hide(cx);
            } else if preview.visible {
                preview.move_to(position, cx);
            } else {
                preview.show(&self.state, &session.source, position, cx);
            }
        });
        self.retarget_drag(cx);
        self.dnd
            .session
            .as_ref()
            .is_some_and(|s| s.target.is_some())
    }

    /// Whether Escape or another cancel ended the drag of an app tab.
    pub(crate) fn tab_drag_canceled(&self) -> bool {
        self.dnd
            .session
            .as_ref()
            .is_some_and(|s| s.external && s.canceled)
    }

    /// End the drag of an app tab. With `drop`, the target outside the strip takes the drop.
    /// Returns whether it wrote the drop.
    pub(crate) fn end_tab_drag(
        &mut self,
        drop: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.dnd.session.as_ref().is_some_and(|s| s.external) {
            return false;
        }
        let mut written = false;
        if let Some(position) = drop
            && let Some(session) = self.dnd.session.as_mut()
        {
            (session.pointer, session.in_strip) = (position, false);
            written = self.commit_at_release(window, cx);
        }
        self.end_drag(cx);
        written
    }

    /// Check the drag at its release and write the drop of the target under the pointer.
    fn commit_at_release(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.dnd.is_dragging()
            || !self.check_drag(window.is_window_active(), cx)
            || ui_kit::DismissStack::has_blocking_modal(window, cx)
        {
            return false;
        }
        self.retarget_drag(cx);
        self.commit_drag(window, cx)
    }

    /// Cancel a running drag that lost its window focus, met a modal dialog, or lost its source
    /// or its target pane. Returns whether the drag goes on.
    fn check_drag(&mut self, window_active: bool, cx: &mut Context<Self>) -> bool {
        let live = window_active && !self.has_open_shell_overlay() && self.drag_source_is_live(cx);
        if !live {
            self.cancel_drag(cx);
        }
        live
    }

    /// Whether the dragged entity, its workspace, and a target pane still exist.
    fn drag_source_is_live(&self, cx: &ui::App) -> bool {
        let Some(session) = &self.dnd.session else {
            return false;
        };
        let store = &self.state.store;
        if session.workspace != store.active_workspace().id || store.is_readonly_sqlite() {
            return false;
        }
        let entity = match &session.source.entity {
            DragEntity::Doc(id) => self.state.is_openable_doc(id),
            DragEntity::Folder(id) => store.folder_rows.iter().any(|row| &row.id == id),
            DragEntity::Collection(id) => store.collections.iter().any(|c| &c.id == id),
            DragEntity::Tag(id) => store.views().tag(id).is_some(),
        };
        let origin = match &session.source.origin {
            DragOrigin::TreeRow(id) => store.folder_rows.iter().any(|row| &row.id == id),
            // The tab still shows the document that it showed at the press.
            DragOrigin::AppTab { pane, tab } => {
                self.app_tab_doc(*pane, *tab) == session.source.doc_id()
            }
            DragOrigin::Editor {
                pane,
                source_doc,
                block_id,
            } => session.source.doc_id().is_some_and(|doc| {
                self.editor_card_is_live((*pane, source_doc, block_id), doc, cx)
                    && session.suspended_editor.as_ref().is_none_or(|editor| {
                        self.editor_host.pane_entity(*pane).as_ref() == Some(editor)
                            && editor.read(cx).overlays().dragged_block().is_some()
                    })
            }),
            DragOrigin::Favorite(_) | DragOrigin::List => true,
        };
        // A pane that closes under the pointer ends the drag instead of passing the drop on.
        let target = match session.target.as_ref().map(|target| &target.zone) {
            Some(DropZone::Pane(pane)) => Some(pane),
            _ => session.editor.as_ref(),
        }
        .is_none_or(|pane| self.state.split.panes.iter().any(|p| p.id == *pane));
        entity && origin && target
    }

    /// Pick the target under the pointer that accepts the drop.
    fn retarget_drag(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self
            .dnd
            .session
            .as_ref()
            .filter(|s| s.active && !s.canceled)
        else {
            return;
        };
        // Inside the tab strip the strip reorders the tab.
        let target = (!session.in_strip)
            .then(|| self.dnd.hits.target_at(session.pointer))
            .flatten()
            .filter(|target| {
                (session.suspended_editor.is_none() || target.split.is_some())
                    && dispatch::plan(
                        &session.source,
                        target,
                        &self.state,
                        self.is_workspace_readonly(),
                        self.can_favorite_drop(),
                    )
                    .is_some()
            });
        self.set_drag_target(target, cx);
        self.hover_editor(cx);
    }

    fn set_drag_target(&mut self, target: Option<DropTarget>, cx: &mut Context<Self>) {
        let readonly = self.is_workspace_readonly();
        let can_favorite = self.can_favorite_drop();
        let Some(session) = self.dnd.session.as_mut() else {
            return;
        };
        // The pane can move or resize under a target that stays the same.
        let split_area = match target.as_ref().map(|target| &target.zone) {
            Some(DropZone::Pane(pane)) => self.dnd.hits.pane_bounds(*pane),
            _ => None,
        };
        if session.split_area != split_area {
            session.split_area = split_area;
            cx.notify();
        }
        if session.target == target {
            return;
        }
        let effect = target
            .as_ref()
            .and_then(|target| {
                dispatch::plan(&session.source, target, &self.state, readonly, can_favorite)
            })
            .and_then(|plan| plan.effect());
        let expand = target
            .as_ref()
            .filter(|target| target.edge == Edge::Inside)
            .and_then(|target| target.expand.clone())
            .filter(|key| !key.is_open(&self.state.sidebar));
        session.target = target;
        if session.hover.as_ref().map(|(_, key)| key) != expand.as_ref() {
            // A new row or zone starts the hover time again.
            self.dnd.generation += 1;
            let hover = self.dnd.generation;
            let session_generation = session.generation;
            session.hover_task = expand.is_some().then(|| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(AUTO_EXPAND_DELAY).await;
                    let _ = this.update(cx, |shell, cx| {
                        shell.expand_hovered_row(session_generation, hover, cx);
                    });
                })
            });
            session.hover = expand.map(|key| (hover, key));
        }
        self.dnd
            .preview
            .update(cx, |preview, cx| preview.set_effect(effect, cx));
        cx.notify();
    }

    /// Expand the row under a drag after the hover time, once, when the hover still holds.
    pub(crate) fn expand_hovered_row(
        &mut self,
        session_generation: u64,
        hover: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self
            .dnd
            .session
            .as_mut()
            .filter(|s| s.generation == session_generation && s.active && !s.canceled)
        else {
            return;
        };
        let Some((_, key)) = session.hover.as_ref().filter(|(id, _)| *id == hover) else {
            return;
        };
        let still_hovered = session
            .target
            .as_ref()
            .is_some_and(|t| t.edge == Edge::Inside && t.expand.as_ref() == Some(key));
        session.hover_task = None;
        if still_hovered && !key.is_open(&self.state.sidebar) {
            key.open(&mut self.state.sidebar);
            cx.notify();
        }
    }

    /// Write the drop of the current target. Returns whether the workspace or the layout
    /// changed, or a confirmation opened.
    fn commit_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(session) = self
            .dnd
            .session
            .as_mut()
            .filter(|s| s.active && !s.canceled)
        else {
            return false;
        };
        // One gesture writes at most once.
        let (target, editor) = (session.target.take(), session.editor.take());
        if target.is_none() && editor.is_none() {
            return false;
        }
        session.canceled = true;
        let (source, pointer) = (session.source.clone(), session.pointer);
        let Some(target) = target else {
            let written = editor
                .zip(source.doc_id())
                .is_some_and(|(pane, doc)| self.commit_editor_drop(pane, doc, pointer, window, cx));
            self.dnd.writes += u64::from(written);
            return written;
        };
        let Some(plan) = dispatch::plan(
            &source,
            &target,
            &self.state,
            self.is_workspace_readonly(),
            self.can_favorite_drop(),
        ) else {
            return false;
        };
        self.sync_editors(cx);
        let written = self.apply_drop(plan, window, cx);
        self.dnd.writes += u64::from(written);
        written
    }
}
