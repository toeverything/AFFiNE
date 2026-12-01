//! The bridge between the drag session and the editors of the panes.
//!
//! A document that the session drags over the editor of a pane, where no row or pane edge
//! takes it, goes to that editor. The editor names the drop, the preview draws its indicator,
//! and the release writes it as one card. An app tab keeps its sticky target in the tab strip
//! and goes to no editor. A block drag of an editor whose pointer leaves the
//! editor ends there. When it carries a linked or synced card, the session drags the document
//! of the card from that point on, while the pane still shows the card. Other blocks write
//! nothing.

use ui::{App, Context, Pixels, Point, Window};

use super::{DesktopDragSession, DragOrigin, DragSource, dispatch::DropEffect};
use crate::{split_view::PaneId, workbench::DesktopShellView};

impl DesktopShellView {
    /// Take over the block drag of the pane editor that the pointer left at `position`.
    /// Returns whether the session took the drag.
    pub(super) fn adopt_editor_drag(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let panes: Vec<PaneId> = self.state.split.panes.iter().map(|pane| pane.id).collect();
        // The editor gives up its drag before the session starts, so one owner takes the
        // release.
        let Some((pane, exit)) = panes.into_iter().find_map(|pane| {
            let editor = self.editor_host.pane_entity(pane)?;
            let exit =
                editor.update(cx, |view, cx| view.escape_block_drag(position, window, cx))?;
            Some((pane, exit))
        }) else {
            return false;
        };
        let Some((card, source_doc)) = exit
            .card
            .filter(|card| self.state.is_openable_doc(&card.doc))
            .zip(self.pane_doc(pane).map(str::to_owned))
        else {
            return false;
        };
        let generation = self.dnd.next_generation();
        let workspace = self.state.store.active_workspace().id.clone();
        let origin = DragOrigin::Editor {
            pane,
            source_doc,
            block_id: card.block_id,
        };
        let source = DragSource::doc(card.doc, origin);
        let mut session = DesktopDragSession::new(generation, source, workspace, position);
        session.active = true;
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
        let free = session.active && !session.canceled && !session.external;
        let shell_target = session.target.is_some();
        let doc = session.source.doc_id().map(str::to_owned);
        let pointer = session.pointer;
        let drop = doc.filter(|_| free && !shell_target).and_then(|doc| {
            let pane = self.dnd.hits.pane_at(pointer)?;
            let editor = self.editor_host.pane_entity(pane)?;
            let drop = editor.update(cx, |view, _| view.external_doc_drop(&doc, pointer))?;
            Some((pane, drop))
        });
        if let Some(session) = self.dnd.session.as_mut() {
            session.editor = drop.as_ref().map(|(pane, _)| *pane);
        }
        let effect = drop.as_ref().map(|_| DropEffect::Link);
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
