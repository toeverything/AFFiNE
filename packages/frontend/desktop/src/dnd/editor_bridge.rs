//! The bridge between the drag session and the editors of the panes.
//!
//! A document that the session drags over the editor of a pane, where no row or pane edge
//! takes it, goes to that editor. The editor names the drop, the preview draws its indicator,
//! and the release writes it as one card. An app tab keeps its sticky target in the tab strip
//! and goes to no editor. The shell can take a linked or synced card at a split edge and give
//! the drag back when the pointer returns to the canvas. When a block drag leaves the canvas,
//! other shell targets can take the card's document. The editor keeps the original card.

use playground::{PlaygroundView, overlays::DocCard};
use ui::{App, Bounds, Context, Entity, Pixels, Point, Window};

use super::{DesktopDragSession, DragOrigin, DragSource, DropTarget, dispatch};
use crate::{split_view::PaneId, workbench::DesktopShellView};

impl DesktopShellView {
    /// Take a card drag at a split edge or after the pointer leaves its editor.
    pub(super) fn adopt_editor_drag(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let split = (window.is_window_active()
            && !self.workbench_input_blocked(window, cx)
            && !self.state.store.is_readonly_sqlite())
        .then(|| self.editor_split_target(position))
        .flatten();
        let Some((source, suspended_editor)) = self.state.split.panes.iter().find_map(|pane| {
            let pane = pane.id;
            let editor = self.editor_host.pane_entity(pane)?;
            editor.read(cx).overlays().dragged_block()?;
            let source = |card: &DocCard| {
                if !self.state.is_openable_doc(&card.doc) {
                    return None;
                }
                Some(DragSource::doc(
                    &card.doc,
                    DragOrigin::Editor {
                        pane,
                        source_doc: self.pane_doc(pane)?.to_owned(),
                        block_id: card.block_id.clone(),
                    },
                ))
            };
            let claim = |card: &DocCard| {
                source(card).is_some_and(|source| {
                    split.as_ref().is_some_and(|target| {
                        dispatch::plan(
                            &source,
                            target,
                            &self.state,
                            self.is_workspace_readonly(),
                            self.can_favorite_drop(),
                        )
                        .is_some()
                    })
                })
            };
            let exit = editor.update(cx, |view, cx| {
                let claim = split
                    .is_some()
                    .then_some(&claim as &dyn Fn(&DocCard) -> bool);
                view.escape_block_drag(position, claim, window, cx)
            })?;
            let card = exit.card?;
            Some((source(&card)?, exit.suspended.then_some(editor)))
        }) else {
            return false;
        };
        let generation = self.dnd.next_generation();
        let workspace = self.state.store.active_workspace().id.clone();
        let mut session = DesktopDragSession::new(generation, source, workspace, position);
        session.active = true;
        session.suspended_editor = suspended_editor;
        self.dnd.preview.update(cx, |preview, cx| {
            preview.show(&self.state, &session.source, position, cx);
        });
        self.dnd.session = Some(session);
        if self.check_drag(window.is_window_active(), cx) {
            self.retarget_drag(cx);
        }
        cx.notify();
        true
    }

    fn editor_split_target(&self, position: Point<Pixels>) -> Option<DropTarget> {
        if self.state.web_chrome {
            return None;
        }
        self.dnd
            .hits
            .target_at(position)
            .filter(|target| target.split.is_some())
    }

    /// Keep the shell's claim at a split edge, turn it into a regular card drag outside the
    /// canvas, or return the editor that takes the drag back inside the canvas.
    pub(super) fn return_editor_drag(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<PlaygroundView>> {
        self.dnd.session.as_ref()?.suspended_editor.as_ref()?;
        if !self.check_drag(window.is_window_active(), cx) {
            return None;
        }
        let session = self.dnd.session.as_ref()?;
        if self.editor_split_target(position).is_some_and(|target| {
            dispatch::plan(
                &session.source,
                &target,
                &self.state,
                self.is_workspace_readonly(),
                self.can_favorite_drop(),
            )
            .is_some()
        }) {
            return None;
        }
        let editor = session.suspended_editor.as_ref()?;
        let (origin, size) = editor.read(cx).canvas_rect(window);
        if Bounds::new(origin, size).contains(&position) {
            let editor = self.dnd.session.as_mut()?.suspended_editor.take();
            self.end_drag(cx);
            return editor;
        }
        self.finish_suspended_editor_drag(cx);
        None
    }

    pub(super) fn finish_suspended_editor_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = self
            .dnd
            .session
            .as_mut()
            .and_then(|s| s.suspended_editor.take())
        {
            editor.update(cx, |view, cx| view.cancel_block_drag(cx));
        }
    }

    /// The document that pane `pane` shows.
    fn pane_doc(&self, pane: PaneId) -> Option<&str> {
        let pane = self.state.split.panes.iter().find(|p| p.id == pane)?;
        pane.active_route().doc_id()
    }

    /// Whether the card that a block drag took out of an editor is still there: its pane
    /// shows the same document, and the editor still holds the card of the dragged document.
    pub(super) fn editor_card_is_live(
        &self,
        (pane, source_doc, block_id): (PaneId, &str, &str),
        doc: &str,
        cx: &App,
    ) -> bool {
        self.pane_doc(pane) == Some(source_doc)
            && self
                .editor_host
                .pane_entity(pane)
                .is_some_and(|editor| editor.read(cx).shows_doc_card(block_id, doc))
    }

    /// Give the drop to the editor under the pointer when no shell target takes the drag,
    /// else clear the indicator of the editor.
    pub(super) fn hover_editor(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.dnd.session.as_ref() else {
            return;
        };
        // An app tab keeps its sticky tab target in the window body, so editors take no app tab.
        let free = session.active
            && !session.canceled
            && !session.external
            && session.suspended_editor.is_none();
        let shell_target = session.target.is_some();
        let doc = session.source.doc_id().map(str::to_owned);
        let pointer = session.pointer;
        let drop = doc.filter(|_| free && !shell_target).and_then(|doc| {
            let pane = self.dnd.hits.pane_at(pointer)?;
            let pane_state = self.state.split.panes.iter().find(|p| p.id == pane)?;
            let target_doc = pane_state.active_route().doc_id()?;
            if self.is_pane_readonly(pane, pane_state.active_tab().id, target_doc) {
                return None;
            }
            let editor = self.editor_host.pane_entity(pane)?;
            let drop = editor.update(cx, |view, _| view.external_doc_drop(&doc, pointer))?;
            Some((pane, drop))
        });
        if let Some(session) = self.dnd.session.as_mut() {
            session.editor = drop.as_ref().map(|(pane, _)| *pane);
        }
        let effect = drop.as_ref().map(|_| dispatch::DropEffect::Link);
        self.dnd.preview.update(cx, |preview, cx| {
            preview.set_editor_drop(drop.map(|(_, drop)| drop), cx);
            if !shell_target {
                preview.set_effect(effect, cx);
            }
        });
    }

    /// Write the drop of document `doc` into the editor of pane `pane` at `pointer`. Returns
    /// whether the document changed.
    pub(super) fn commit_editor_drop(
        &mut self,
        pane: PaneId,
        doc: &str,
        pointer: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pane_state) = self.state.split.panes.iter().find(|p| p.id == pane) else {
            return false;
        };
        let Some(target_doc) = pane_state.active_route().doc_id() else {
            return false;
        };
        if self.is_pane_readonly(pane, pane_state.active_tab().id, target_doc) {
            return false;
        }
        let Some(editor) = self.editor_host.pane_entity(pane) else {
            return false;
        };
        let written = editor.update(cx, |view, cx| {
            view.drop_external_doc(doc, pointer, window, cx)
        });
        if written {
            self.sync_editors(cx);
        }
        written
    }
}
