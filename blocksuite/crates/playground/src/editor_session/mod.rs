//! PlaygroundView glue for `blocksuite_editor::editor_session`.

mod awareness;
mod block_selection;
mod caret_blink;
mod clipboard_ops;
mod commands;
mod composition;
mod composition_reveal;
mod edit_ops;
mod escape;
mod history_fast;
mod indent;
mod input_geometry;
mod input_handler;
mod lock_guard;
mod markdown;
mod marks;
mod navigation;
mod page_edit;
mod page_ops;
mod paste_direct;
mod paste_markdown;
mod preedit_display;
mod selection_guard;
mod split_collapse;
#[cfg(test)]
mod tests_document_range;
#[cfg(test)]
mod tests_preedit_block;

pub(crate) use awareness::EmbeddedAwareness;
pub use blocksuite_editor::editor_session::*;
pub(crate) use caret_blink::CaretFocus;
#[cfg(test)]
pub(crate) use commands::{
    HistoryRejectFault, set_history_reject_fault, take_history_reject_fallback_hits,
};
pub(crate) use lock_guard::{
    SnapshotLockIndex, any_locked_in_subtree, cross_block_selection_touches_locked,
};
pub(crate) use marks::single_format_block;
pub use page_edit::{EditRejected, PageEdit};
pub(crate) use paste_markdown::plain_text_paste_slice;
pub(crate) use preedit_display::{CachedPreeditSnapshot, ShownPreedit};

use input_handler::{list, paragraph};

use blocksuite_playground_doc::{
    DocError, DocResult,
    session::PageDocSession,
    wire::{DocMessage, RoomBinaryFrame},
};
use ui::{MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point};

use super::*;
use crate::block_flow::{FlowBlock, FlowRect, node_has_math};

impl PlaygroundView {
    pub(crate) fn page(&self) -> Option<&PageDocSession> {
        self.state.workspace.page(self.page_id.as_deref()?)
    }
    pub(crate) fn page_mut(&mut self) -> DocResult<&mut PageDocSession> {
        self.page_id
            .as_deref()
            .and_then(|id| self.state.workspace.page_mut(id))
            .ok_or_else(|| DocError::InvalidState("no active page".into()))
    }
    pub(crate) fn block_text(&self, id: &str) -> Option<&str> {
        text_content(self.page_snapshot()?.block(id)?)
    }
    pub(crate) fn active_content_scope(&self) -> ContentScope<'_> {
        if self.mode == PlaygroundMode::Edgeless {
            if let Some((block_id, _)) = self.edgeless.authoring.editing_spatial_block() {
                return ContentScope::SpatialBlock(block_id);
            }
            if let Some((block_id, _)) = self.edgeless_readonly_selection_target.as_ref() {
                return ContentScope::SpatialBlock(block_id.as_str());
            }
        }
        ContentScope::Page
    }
    pub(super) fn input_point(&self, pos: Point<Pixels>, window: &Window) -> Option<DocPoint> {
        let (_, canvas_size) = self.canvas_rect(window);
        let geometry = self.current_page_geometry(f32::from(canvas_size.width));
        let layout = self.flow_layout()?;
        let (x, y) = self.window_to_page_world(pos, geometry.column_x);
        let (block_id, mut caret) = layout.hit_document(x, y)?;
        // Lines of a sideways-scrolled code block sit left of where they were laid out.
        let scroll = self.overlays.code_scroll_x(&block_id);
        if scroll > 0.0
            && let Some(scrolled) = layout
                .block(&block_id)
                .and_then(|block| block.hit_text(x + scroll, y))
        {
            caret = scrolled;
        }
        caret.utf16_offset = caret
            .utf16_offset
            .min(self.block_text(&block_id)?.encode_utf16().count() as u64);
        Some(DocPoint { block_id, caret })
    }

    pub(crate) fn editor_mouse_down_with_keyboard(
        &mut self,
        e: &MouseDownEvent,
        w: &mut Window,
        request_keyboard: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.input_point(e.position, w) else {
            return;
        };
        self.editor_focus.focus(w, cx);
        self.editor.dragging = true;
        self.editor.drag_moved = false;
        let mut sel = DocumentSelection::caret(p.clone());
        if e.click_count >= 2 {
            let (range, drag_mode) = {
                let s = self.block_text(&p.block_id).unwrap_or("");
                if e.click_count == 2 {
                    let r = word_range(s, p.offset());
                    let mode = DragSelectionMode::Word {
                        block_id: p.block_id.clone(),
                        start: r.start,
                        end: r.end,
                    };
                    (r, mode)
                } else {
                    let len = s.encode_utf16().count() as u64;
                    (
                        0..len,
                        DragSelectionMode::Paragraph {
                            block_id: p.block_id.clone(),
                        },
                    )
                }
            };
            self.editor.drag_mode = drag_mode;
            sel.anchor = DocPoint::new(&p.block_id, range.start);
            sel.focus = DocPoint::new(&p.block_id, range.end);
        } else {
            self.editor.drag_mode = DragSelectionMode::Character;
            if e.modifiers.shift
                && let Some(old) = &self.editor.selection
            {
                let same_domain = self.flow_layout().is_none_or(|layout| {
                    let is_title = |id: &str| {
                        layout
                            .block(id)
                            .is_some_and(|b| matches!(b.body.kind, block_flow::FlowKind::Title))
                    };
                    is_title(&old.anchor.block_id) == is_title(&p.block_id)
                });
                if same_domain {
                    sel.anchor = old.anchor.clone();
                }
            }
        }
        self.change_selection(sel, w, cx);
        if request_keyboard {
            self.restore_software_keyboard(w);
        }
        if e.click_count >= 2 && self.editor.selection.as_ref().is_some_and(|s| !s.empty()) {
            self.bump_selection_menu_request_seq();
        }
    }
    pub(crate) fn editor_mouse_move(
        &mut self,
        e: &MouseMoveEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if e.pressed_button != Some(MouseButton::Left) {
            self.editor.dragging = false;
            self.editor.drag_moved = false;
            self.editor.drag_mode = DragSelectionMode::Character;
            return;
        }
        if self.editor.dragging
            && let Some(mut focus) = self.input_point(e.position, w)
            && let Some(sel) = &self.editor.selection
        {
            self.editor.drag_moved = true;
            let layout = self.flow_layout();
            if let Some(layout) = layout.as_ref() {
                let anchor_title = layout
                    .block(&sel.anchor.block_id)
                    .is_some_and(|b| matches!(b.body.kind, block_flow::FlowKind::Title));
                let focus_title = layout
                    .block(&focus.block_id)
                    .is_some_and(|b| matches!(b.body.kind, block_flow::FlowKind::Title));
                if anchor_title && !focus_title {
                    let len = self
                        .block_text(&sel.anchor.block_id)
                        .map_or(0, |s| s.encode_utf16().count() as u64);
                    focus = DocPoint::new(&sel.anchor.block_id, len);
                } else if !anchor_title && focus_title {
                    if let Some(first_body) = layout.blocks.iter().find(|b| {
                        b.editable() && !matches!(b.body.kind, block_flow::FlowKind::Title)
                    }) {
                        focus = DocPoint::new(&first_body.block_id, 0);
                    } else {
                        return;
                    }
                }
            }
            let next_sel = self.extend_drag_selection(sel, focus, layout.as_deref());
            self.change_selection(next_sel, w, cx);
        }
    }

    pub fn document_selection(&self) -> Option<&DocumentSelection> {
        self.editor.selection.as_ref()
    }
    pub fn block_selection(&self) -> &[String] {
        &self.editor.block_selection
    }
    pub fn goal_x(&self) -> Option<f32> {
        self.editor.goal_x
    }
    /// Focus a document range supplied by another page control.
    pub fn select_document_range(
        &mut self,
        selection: DocumentSelection,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_all_database_authoring(None, cx);
        self.editor_focus.focus(w, cx);
        self.change_selection(selection, w, cx);
    }

    /// Commit any active body IME composition in place at its replacement range (`unmark`
    /// semantics) so clicking away or moving focus never drops composed text.
    pub(crate) fn commit_active_preedit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(pre) = self.editor.preedit.as_ref() {
            let text = pre.text.clone();
            if let Some(rep) = self.composition_selection() {
                self.editor.preedit = None;
                let _ = self.replace_selection(rep, &text, w, cx);
            } else {
                self.editor.preedit = None;
                self.dirty_text = None;
                self.doc_rev += 1;
            }
        }
    }

    pub(crate) fn change_selection(
        &mut self,
        sel: DocumentSelection,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.as_ref().is_some_and(|snap| {
            !self.is_block_addressable_in_current_mode(snap, &sel.anchor.block_id)
                || !self.is_block_addressable_in_current_mode(snap, &sel.focus.block_id)
        }) {
            self.clear_body_selection(w, cx);
            return;
        }
        self.commit_active_preedit(w, cx);
        self.clear_keyboard_dismissed_state();
        self.editor.selection = Some(sel);
        self.clear_block_selection_fields();
        self.pending_media_pick = None;
        self.editor.pending_marks.clear();
        self.editor.last_typing = None;
        self.editor.goal_x = None;
        self.editor.reveal = true;
        if let Ok(page) = self.page_mut() {
            let _ = page.stop_capturing();
        }
        self.announce_selection(cx);
        self.sync_slash_trigger(cx);
        self.sync_linked_doc_trigger(cx);
        self.reset_caret_blink(cx);
        w.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
    }

    /// Clear body document selection (committing any in-flight body IME composition in place)
    /// when focus moves to an inline cell/label editor, overlay text field, or non-editable block.
    pub(crate) fn clear_body_selection(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.commit_active_preedit(w, cx);
        self.editor.selection = None;
        self.clear_block_selection_fields();
        self.pending_media_pick = None;
        self.editor.pending_marks.clear();
        self.editor.last_typing = None;
        self.editor.goal_x = None;
        self.editor.dragging = false;
        self.editor.slash_trigger = None;
        self.announce_selection(cx);
        self.sync_slash_trigger(cx);
        self.sync_linked_doc_trigger(cx);
        self.reset_caret_blink(cx);
        w.notify_text_input_changed(&self.editor_focus);
        w.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
    }
    pub(crate) fn announce_selection(&mut self, cx: &Context<Self>) {
        self.editor.relative_selection = self
            .editor
            .selection
            .as_ref()
            .and_then(|s| s.snapshot(self.page()?).ok());
        let Some(page_id) = self.page_id.clone() else {
            return;
        };
        let key = format!("{page_id}:native");
        let Some(state) = self.awareness_text_selection() else {
            // Nothing is selected any more: peers stop showing this caret, and keep the
            // name and color it had.
            let local = self.state.awareness.local_client_id();
            if let Some(mut payload) = self.state.awareness.get_payload(local)
                && payload
                    .selection_v2
                    .get(&key)
                    .is_some_and(|selection| !selection.is_empty())
            {
                payload.set_selection(key, Vec::new());
                self.publish_awareness(&payload, cx);
            }
            return;
        };
        let mut payload = self
            .state
            .awareness
            .get_payload(self.state.awareness.local_client_id())
            .unwrap_or_else(|| {
                AwarenessPayload::new(
                    room_client::LOCAL_AWARENESS_NAME,
                    room_client::LOCAL_AWARENESS_COLOR,
                )
            });
        if payload.set_text_selection(key, state).is_ok() {
            self.publish_awareness(&payload, cx);
        }
    }

    fn awareness_text_selection(&self) -> Option<TextSelectionState> {
        let sel = self.editor.selection.as_ref()?;
        Some(if sel.empty() {
            TextSelectionState::caret(&sel.focus.block_id, sel.focus.offset())
        } else {
            let layout = self.flow_layout()?;
            let (start, end, _, _, reverse) = sel.ordered(&layout)?;
            let single = start.block_id == end.block_id;
            let limit = if single {
                end.offset()
            } else {
                self.block_text(&start.block_id)
                    .map_or(0, |s| s.encode_utf16().count() as u64)
            };
            let from = TextRangePoint {
                block_id: start.block_id.clone(),
                index: start.offset(),
                length: limit.saturating_sub(start.offset()),
            };
            let to = (!single).then(|| TextRangePoint {
                block_id: end.block_id.clone(),
                index: 0,
                length: end.offset(),
            });
            TextSelectionState::range(from, to, reverse)
        })
    }

    /// Make `payload` the local awareness state and send it to the room.
    pub(super) fn publish_awareness(&mut self, payload: &AwarenessPayload, cx: &Context<Self>) {
        let now = self.now_ms(cx) as u64;
        if let Ok(bytes) = self.state.awareness.set_local_payload(payload, now)
            && let Some(room) = &self.room
        {
            room.link.send_binary(RoomBinaryFrame::Awareness(bytes));
        }
    }

    /// Pre-flight check before mutating `PageDocSession` on any forward edit that changes
    /// the root page's `prop:title`.
    ///
    /// Returns `true` when the edit may proceed (unchanged title or accepted by the
    /// authoritative `WorkspaceDocDirectory`), or `false` when rejected — callers MUST
    /// return early without mutating `PageDocSession`, guaranteeing zero CRDT clock gap,
    /// zero undo-stack pollution, and zero room broadcast.
    pub(crate) fn preflight_title_change(&mut self, next_title: &str) -> bool {
        let Some(page_id) = self.page_id.clone() else {
            return true;
        };
        let current_title = self
            .snapshot
            .as_ref()
            .and_then(|s| s.root.as_ref())
            .and_then(text_content)
            .unwrap_or("");
        if next_title == current_title {
            return true;
        }
        match self
            .doc_directory_mut()
            .rename_doc_title(&crate::directory::EditorDocId::new(&page_id), next_title)
        {
            Ok(summary) => {
                self.preflight_renamed_title = Some((page_id, summary.title));
                true
            }
            Err(_) => false,
        }
    }

    /// Run `f` after pre-flighting a root title change; restores the previous directory title if
    /// `f` returns an error or reports that the document did not commit the change.
    pub(crate) fn with_title_preflight<T>(
        &mut self,
        next_title: Option<&str>,
        f: impl FnOnce(&mut Self) -> DocResult<(T, bool)>,
    ) -> DocResult<Option<T>> {
        if let Some(title) = next_title
            && !self.preflight_title_change(title)
        {
            return Ok(None);
        }
        let result = f(self);
        if !matches!(result, Ok((_, true))) {
            self.restore_listed_title();
        }
        result.map(|(value, _)| Some(value))
    }

    /// Give the directory its old title back after a title edit that the document did not take.
    pub(super) fn restore_listed_title(&mut self) {
        if let Some((page_id, _)) = self.preflight_renamed_title.take()
            && let Some(root) = self.snapshot.as_ref().and_then(|s| s.root.as_ref())
            && let Some(title) = text_content(root).map(str::to_owned)
        {
            let _ = self
                .doc_directory_mut()
                .rename_doc_title(&crate::directory::EditorDocId::new(&page_id), &title);
        }
    }

    /// Single outbound choke point for page V1 updates. When a deferred diff checkpoint is
    /// recorded for `doc_id`, encodes a gapless diff from that state vector and only consumes
    /// the checkpoint after the diff succeeds and is handed to the room.
    pub(crate) fn send_page_update(&mut self, doc_id: &str, update: Vec<u8>) {
        if let Some(sv) = self.pending_sync_since_sv.get(doc_id) {
            let Some(room) = &self.room else {
                return;
            };
            let Ok(diff) = self
                .state
                .workspace
                .page(doc_id)
                .ok_or_else(|| DocError::InvalidState("missing page".into()))
                .and_then(|page| page.encode_diff_v1(sv))
            else {
                return;
            };
            if !diff.is_empty() {
                room.link.send_binary(RoomBinaryFrame::Doc {
                    doc_id: doc_id.to_string(),
                    message: DocMessage::Update(diff),
                });
            }
            self.pending_sync_since_sv.remove(doc_id);
        } else if let Some(room) = &self.room
            && !update.is_empty()
        {
            room.link.send_binary(RoomBinaryFrame::Doc {
                doc_id: doc_id.to_string(),
                message: DocMessage::Update(update),
            });
        }
    }

    pub(crate) fn did_edit(
        &mut self,
        commit: Option<Commit>,
        dirty: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.did_edit_in(commit, dirty, Some(w), cx);
    }

    pub(crate) fn did_history_edit(
        &mut self,
        mut commit: Option<Commit>,
        redo: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let update = commit.as_mut().map(|c| std::mem::take(&mut c.update));
        let dirty = self.single_body_text_history_block(commit.as_ref());
        let splice_pre = dirty
            .is_none()
            .then(|| self.prepare_history_flow_splice())
            .flatten();
        self.did_edit_inner(update, dirty, Some(w), true, Some(redo), cx);
        self.finish_history_flow_splice(splice_pre);
    }

    pub(crate) fn did_edit_in(
        &mut self,
        commit: Option<Commit>,
        dirty: Option<&str>,
        w: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.did_edit_inner(commit.map(|c| c.update), dirty, w, false, None, cx);
    }

    fn did_edit_inner(
        &mut self,
        update: Option<Vec<u8>>,
        dirty: Option<&str>,
        w: Option<&mut Window>,
        label_history: bool,
        history_redo: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        if let (Some(update), Some(id)) = (update, self.page_id.clone()) {
            self.send_page_update(&id, update);
        }
        let previous_title = self
            .snapshot
            .as_ref()
            .and_then(|s| s.root.as_ref())
            .and_then(|r| {
                (dirty.is_none() || dirty == Some(r.id.as_str()))
                    .then(|| text_content(r).map(str::to_owned))
                    .flatten()
            });
        if dirty.is_some_and(|id| self.refresh_text_block(id)) {
            if label_history {
                self.clear_database_hover_fields();
                self.sync_active_page_directory_preview();
            }
        } else {
            let prev_split_to_present =
                history_redo.and_then(|_| self.snapshot_split_link_presence());
            let label_history_window = label_history.then(|| w.as_deref()).flatten();
            self.refresh_document_with_label_history(label_history_window);
            if let (Some(redo), Some(prev_to_present)) = (history_redo, prev_split_to_present) {
                self.sync_split_local_collapse_on_history(redo, &prev_to_present);
            }
            self.prune_local_collapsed();
        }
        let current_title = self
            .snapshot
            .as_ref()
            .and_then(|s| s.root.as_ref())
            .filter(|root| dirty.is_none() || dirty == Some(root.id.as_str()))
            .and_then(|root| match &root.content {
                BlockContent::Page { title } => Some(title.plain.clone()),
                _ => None,
            });
        if let Some(page_id) = self.page_id.clone()
            && let Some(current_title) = current_title
            && let Some(previous) = previous_title.as_ref()
            && previous != &current_title
        {
            let accepted_title = match self
                .preflight_renamed_title
                .take()
                .filter(|(id, _)| id == &page_id)
            {
                Some((_, accepted)) => Some(accepted),
                None => self
                    .doc_directory_mut()
                    .rename_doc_title(
                        &crate::directory::EditorDocId::new(&page_id),
                        &current_title,
                    )
                    .ok()
                    .map(|summary| summary.title),
            };
            if let Some(accepted_title) = accepted_title
                && let Ok(Some(root_commit)) = self
                    .state
                    .workspace
                    .set_page_title(&page_id, &accepted_title)
            {
                self.page_titles.insert(page_id, accepted_title);
                self.env_rev += 1;
                if let Some(room) = &self.room {
                    room.link.send_binary(RoomBinaryFrame::Doc {
                        doc_id: self.state.workspace.room().into(),
                        message: DocMessage::Update(root_commit.update),
                    });
                }
            }
        } else {
            self.preflight_renamed_title = None;
        }
        self.editor.reveal = true;
        self.editor.goal_x = None;
        self.announce_selection(cx);
        self.sync_slash_trigger(cx);
        self.sync_linked_doc_trigger(cx);
        self.reset_caret_blink(cx);
        if let Some(w) = w {
            w.notify_text_input_changed(&self.editor_focus);
        }
        cx.notify();
    }

    pub(super) fn refresh_text_block(&mut self, id: &str) -> bool {
        if self.page().is_none() {
            return false;
        }
        let Some(old_node) = self.snapshot.as_ref().and_then(|s| s.block(id)) else {
            return false;
        };
        let key = match &old_node.content {
            BlockContent::Page { .. } => "prop:title",
            BlockContent::Paragraph { .. }
            | BlockContent::List { .. }
            | BlockContent::Code { .. } => "prop:text",
            _ => return false,
        };
        let old_has_math = node_has_math(old_node);
        // Release all internal snapshot holders before reading so SnapshotReadCache patches
        // the single dirty block in place without cloning the page tree.
        self.drop_snapshot_holders_before_refresh();
        let Some(next) = self
            .page()
            .and_then(|page| page.read_page_snapshot_arc().ok())
            .filter(|snapshot| snapshot.root.is_some())
        else {
            return false;
        };
        let Some(new_node) = next.block(id) else {
            self.snapshot = Some(next);
            self.pending_flow_splice = None;
            return false;
        };
        let new_has_math = node_has_math(new_node);
        self.snapshot = Some(next);
        self.pending_flow_splice = None;
        if let Some(changed) = &mut self.dirty_text {
            changed.insert(if key == "prop:title" {
                "\0title".to_owned()
            } else {
                id.to_owned()
            });
        }
        self.doc_rev += 1;
        self.advance_math_cache(self.doc_rev - 1, old_has_math, new_has_math);
        true
    }

    /// After a remote update: move the selection, prune any dangling endpoint, and move the
    /// typed slash menu with its `/` to where their text went.
    pub(super) fn resolve_remote_selection(&mut self, cx: &mut Context<Self>) {
        self.resolve_relative_selection(cx);
        self.prune_dangling_selection(None, cx);
        self.sync_slash_trigger(cx);
        self.sync_linked_doc_trigger(cx);
        self.sync_equation_target();
    }

    pub(super) fn resolve_relative_selection(&mut self, cx: &Context<Self>) {
        if !self.editor.block_selection.is_empty() {
            self.editor.relative_selection = None;
            if let Some(snapshot) = self.snapshot.as_ref() {
                self.editor
                    .block_selection
                    .retain(|id| snapshot.block(id).is_some());
            }
            return;
        }
        if self.editor.relative_selection.is_none() {
            return;
        }
        let restored = self
            .editor
            .relative_selection
            .as_ref()
            .and_then(|s| self.page()?.resolve_selection_snapshot(s).ok().flatten());
        if let (Some(r), Some(sel)) = (restored, self.editor.selection.as_mut()) {
            if sel.anchor.offset() == r.anchor.1 && sel.focus.offset() == r.focus.1 {
                return;
            }
            sel.anchor.caret.utf16_offset = r.anchor.1;
            sel.focus.caret.utf16_offset = r.focus.1;
            self.announce_selection(cx);
        } else if self.editor.preedit.is_some() {
            // Let `prune_dangling_selection` rescue the surviving end of a composed range.
        } else {
            // The selected text is gone: so is the selection, here and for the peers.
            self.editor = EditorSession::default();
            self.announce_selection(cx);
        }
    }

    pub(super) fn geometry(&self, p: &DocPoint) -> Option<FlowRect> {
        self.flow_layout()?.block(&p.block_id)?.caret_rect(p.caret)
    }

    pub(crate) fn indent_code_block(
        &mut self,
        sel: DocumentSelection,
        outdent: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        let id = sel.focus.block_id.clone();
        let Some(text) = self.block_text(&id).map(str::to_string) else {
            return Ok(());
        };
        let backward = sel.focus.offset() < sel.anchor.offset();
        let sel_start = sel.anchor.offset().min(sel.focus.offset());
        let sel_end = sel.anchor.offset().max(sel.focus.offset());
        let (splices, new_start, new_end) =
            blocksuite_editor::editor_session::code_block_indent_plan(
                &text, sel_start, sel_end, outdent,
            );
        if splices.is_empty() {
            return Ok(());
        }
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        let before = sel.snapshot(page)?;
        page.stop_capturing()?;
        let commit = page.structural_edit(now, |page| {
            for (offset, del_len, insert) in &splices {
                if *del_len > 0 {
                    page.remove_text(&id, "prop:text", *offset, *del_len, now)?;
                }
                if !insert.is_empty() {
                    page.insert_text(&id, "prop:text", *offset, insert, now)?;
                }
            }
            Ok(())
        })?;
        if commit.is_some() {
            page.set_undo_selection_snapshot(before)?;
        }
        let next_sel = if backward {
            DocumentSelection {
                anchor: DocPoint::new(&id, new_end),
                focus: DocPoint::new(&id, new_start),
            }
        } else {
            DocumentSelection {
                anchor: DocPoint::new(&id, new_start),
                focus: DocPoint::new(&id, new_end),
            }
        };
        self.editor.selection = Some(next_sel);
        self.editor.last_typing = None;
        self.did_edit(commit, Some(&id), w, cx);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
    };
    use ui::{
        AppContext as _, Application, EntityInputHandler as _, HeadlessPlatform, WindowOptions,
    };

    use crate::{
        DocState, HOME_PAGE_ID, PlaygroundView,
        editor_session::{DocPoint, DocumentSelection, text_content},
    };

    #[test]
    fn refresh_text_block_500_blocks_ime_commit_reuses_snapshot_in_place() {
        let mut state = DocState::new("ime-commit-500", 77).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "IME 500", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "IME 500".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        for i in 0..500 {
            page.add_block(
                &format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("paragraph {i} hello world"),
                },
                Some("note"),
                None,
                (i + 3) as u64,
            )
            .unwrap();
        }

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(state, cx);
                let width = view.current_page_geometry(f32::from(w.viewport_size().width));
                assert!(view.ensure_layout(width.column_width, w).is_some());
                let target_id = "p250";
                let mut reused_count = 0usize;
                for iter in 0..100 {
                    view.editor.selection =
                        Some(DocumentSelection::caret(DocPoint::new(target_id, 10)));
                    view.replace_and_mark_text_in_range(None, "你", None, w, cx);
                    // A leaf paragraph shows its preedit without a copy of the page.
                    assert!(view.preedit_snapshot_rc().is_none());
                    assert!(view.body_text_preedit().is_some());
                    let before_ptr = std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap());
                    view.replace_text_in_range(None, "好", w, cx);
                    let after_ptr = std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap());
                    if before_ptr == after_ptr {
                        reused_count += 1;
                    }
                    if iter == 0 {
                        let snap = view.page_snapshot().unwrap();
                        assert!(
                            text_content(snap.block(target_id).unwrap())
                                .unwrap()
                                .contains('好')
                        );
                    }
                }
                assert_eq!(
                    reused_count, 100,
                    "all 100 CJK commits must reuse PageSnapshot in place without CoW clone"
                );
                assert_eq!(view.doc_rev, 302);
            })
            .unwrap();
        });
    }

    #[test]
    fn snapshot_arc_in_place_reuse_drop_holders_and_external_isolation() {
        let mut state = DocState::new("snap-arc-reuse", 78).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Arc Reuse", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Arc Reuse".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "hello".into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "c1",
            BlockSpec::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into(),
                caption: "cap".into(),
            },
            Some("note"),
            None,
            4,
        )
        .unwrap();
        page.add_block(
            "t1",
            BlockSpec::Table {
                rows: vec![vec!["a".into(), "".into()], vec!["".into(), "".into()]],
            },
            Some("note"),
            None,
            5,
        )
        .unwrap();

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(state, cx);
                let width = view.current_page_geometry(f32::from(w.viewport_size().width));
                assert!(view.ensure_layout(width.column_width, w).is_some());

                // 1. Warm external_drop_gaps cache, then commit: must still release strong Arc and patch in place.
                let _ =
                    view.external_doc_drop("doc:other", ui::point(ui::px(400.0), ui::px(220.0)));
                let ptr0 = std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap());
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p1", 5)));
                view.replace_text_in_range(None, "!", w, cx);
                assert_eq!(
                    std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap()),
                    ptr0,
                    "first keystroke after warm external_drop_gaps must reuse Arc in place"
                );
                view.replace_text_in_range(None, "?", w, cx);
                assert_eq!(
                    std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap()),
                    ptr0,
                    "consecutive keystrokes must reuse Arc in place"
                );

                // 2. Caption edit reuses Arc in place.
                view.focus_caption("c1".into(), None, 1, false, w, cx);
                view.replace_text_in_range(None, "2", w, cx);
                assert_eq!(
                    std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap()),
                    ptr0,
                    "caption edit must reuse Arc in place"
                );
                let _ = view.finish_caption_editor(
                    crate::overlays::InlineTargetEnd::CommitPreedit,
                    Some(cx),
                );

                // 3. Table cell edit reuses Arc in place.
                let (row_id, col_id) =
                    match &view.snapshot.as_ref().unwrap().block("t1").unwrap().content {
                        BlockContent::Table(t) => {
                            (t.rows[0].row_id.clone(), t.columns[0].column_id.clone())
                        }
                        _ => panic!("expected table"),
                    };
                let commit = view
                    .page_mut()
                    .unwrap()
                    .splice_table_cell_text("t1", &row_id, &col_id, 1, 0, "b", 100)
                    .unwrap()
                    .unwrap();
                view.did_table_cell_commit("t1", commit);
                assert_eq!(
                    std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap()),
                    ptr0,
                    "table cell edit must reuse Arc in place"
                );

                // 4. Same doc_rev with distinct preedit snapshot invalidates NoteHeaderIndexCache.
                let snap_base = view.shared_page_snapshot().unwrap();
                view.edgeless.note_headers.sync(
                    view.doc_epoch,
                    HOME_PAGE_ID,
                    view.doc_rev,
                    &snap_base,
                );
                let snap_other = std::sync::Arc::new((*snap_base).clone());
                assert!(!std::sync::Arc::ptr_eq(&snap_base, &snap_other));
                view.edgeless.note_headers.sync(
                    view.doc_epoch,
                    HOME_PAGE_ID,
                    view.doc_rev,
                    &snap_other,
                );

                // 5. External Arc holder keeps its snapshot immutable while edits rebuild a fresh Arc.
                let held = view.shared_page_snapshot().unwrap();
                drop(snap_base);
                drop(snap_other);
                assert_eq!(text_content(held.block("p1").unwrap()), Some("hello!?"));
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p1", 7)));
                view.replace_text_in_range(None, "X", w, cx);
                let updated = view.shared_page_snapshot().unwrap();
                assert!(!std::sync::Arc::ptr_eq(&held, &updated));
                assert_eq!(text_content(held.block("p1").unwrap()), Some("hello!?"));
                assert_eq!(text_content(updated.block("p1").unwrap()), Some("hello!?X"));
            })
            .unwrap();
        });
    }

    #[test]
    fn history_text_fast_path_reuses_snapshot_and_layout_and_updates_directory_snippet() {
        use blocksuite_editor::WorkspaceDocDirectory as _;
        use std::rc::Rc;

        let mut state = DocState::new("undo-fast-path", 79).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Undo Fast Path", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Undo Fast Path".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        for i in 0..500 {
            page.add_block(
                &format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("paragraph {i} body"),
                },
                Some("note"),
                None,
                (i + 3) as u64,
            )
            .unwrap();
        }

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(state, cx);
                let width = view.current_page_geometry(f32::from(w.viewport_size().width));
                assert!(view.ensure_layout(width.column_width, w).is_some());
                let doc_id = crate::directory::EditorDocId::new(HOME_PAGE_ID);

                // 1. Plain text edits on p0, p250, p499: undo & redo reuse Arc and lay out 1 block.
                for target_id in ["p0", "p250", "p499"] {
                    let orig =
                        text_content(view.snapshot.as_ref().unwrap().block(target_id).unwrap())
                            .unwrap()
                            .to_owned();
                    view.page_mut().unwrap().stop_capturing().unwrap();
                    view.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
                        target_id,
                        orig.encode_utf16().count() as u64,
                    )));
                    view.replace_text_in_range(None, "!", w, cx);
                    assert!(view.ensure_layout(width.column_width, w).is_some());

                    let ptr_before_undo = std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap());
                    let rev_before = view
                        .default_doc_directory
                        .doc_preview(&doc_id)
                        .unwrap()
                        .revision;
                    view.history(false, w, cx).unwrap();
                    assert!(
                        view.dirty_text
                            .as_ref()
                            .is_some_and(|s| s.contains(target_id)),
                        "undo on {target_id} must mark dirty_text for in-place relayout"
                    );
                    assert_eq!(
                        std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap()),
                        ptr_before_undo,
                        "undo on {target_id} must reuse PageSnapshot Arc in place"
                    );
                    let layout = view.ensure_layout(width.column_width, w).unwrap();
                    assert_eq!(
                        layout.stats.laid_out, 1,
                        "undo on {target_id} must lay out only 1 block"
                    );
                    drop(layout);
                    assert_eq!(
                        text_content(view.snapshot.as_ref().unwrap().block(target_id).unwrap()),
                        Some(orig.as_str())
                    );
                    let preview_after_undo =
                        view.default_doc_directory.doc_preview(&doc_id).unwrap();
                    assert_eq!(preview_after_undo.revision, rev_before.wrapping_add(1));
                    if target_id == "p0" {
                        assert!(preview_after_undo.snippet.starts_with("paragraph 0 body "));
                    }

                    let ptr_before_redo = std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap());
                    view.history(true, w, cx).unwrap();
                    assert!(
                        view.dirty_text
                            .as_ref()
                            .is_some_and(|s| s.contains(target_id)),
                        "redo on {target_id} must mark dirty_text for in-place relayout"
                    );
                    assert_eq!(
                        std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap()),
                        ptr_before_redo,
                        "redo on {target_id} must reuse PageSnapshot Arc in place"
                    );
                    let layout = view.ensure_layout(width.column_width, w).unwrap();
                    assert_eq!(
                        layout.stats.laid_out, 1,
                        "redo on {target_id} must lay out only 1 block"
                    );
                    drop(layout);
                    let edited = format!("{orig}!");
                    assert_eq!(
                        text_content(view.snapshot.as_ref().unwrap().block(target_id).unwrap()),
                        Some(edited.as_str())
                    );
                    if target_id == "p0" {
                        let preview_after_redo =
                            view.default_doc_directory.doc_preview(&doc_id).unwrap();
                        assert!(preview_after_redo.snippet.starts_with("paragraph 0 body! "));
                    }
                }

                // 2. Marks and inline equation edits keep the single-block history fast path.
                view.page_mut().unwrap().stop_capturing().unwrap();
                let bold_attrs: y_octo::TextAttributes = [("bold".to_string(), y_octo::Any::True)]
                    .into_iter()
                    .collect();
                let commit = view
                    .page_mut()
                    .unwrap()
                    .format_text("p1", "prop:text", 0, 9, bold_attrs, 2000)
                    .unwrap();
                view.did_edit(commit, Some("p1"), w, cx);
                assert!(view.ensure_layout(width.column_width, w).is_some());
                let ptr = std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap());
                view.history(false, w, cx).unwrap();
                assert_eq!(std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap()), ptr);
                assert_eq!(
                    view.ensure_layout(width.column_width, w)
                        .unwrap()
                        .stats
                        .laid_out,
                    1
                );

                view.page_mut().unwrap().stop_capturing().unwrap();
                let latex_attrs: y_octo::TextAttributes =
                    [("latex".to_string(), y_octo::Any::String("x^2".into()))]
                        .into_iter()
                        .collect();
                let eq_commit = view
                    .page_mut()
                    .unwrap()
                    .apply_text_delta(
                        "p2",
                        "prop:text",
                        &[y_octo::TextDeltaOp::Insert {
                            insert: y_octo::TextInsert::Text(" ".into()),
                            format: Some(latex_attrs),
                        }],
                        2100,
                    )
                    .unwrap();
                view.did_edit(eq_commit, Some("p2"), w, cx);
                assert!(view.ensure_layout(width.column_width, w).is_some());
                let ptr = std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap());
                view.history(false, w, cx).unwrap();
                assert_eq!(std::sync::Arc::as_ptr(view.snapshot.as_ref().unwrap()), ptr);
                assert_eq!(
                    view.ensure_layout(width.column_width, w)
                        .unwrap()
                        .stats
                        .laid_out,
                    1
                );

                // 3. Two consecutive unrendered text undos on distinct paragraphs lay out 2 blocks.
                view.page_mut().unwrap().stop_capturing().unwrap();
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p10", 0)));
                view.replace_text_in_range(None, "A", w, cx);
                view.page_mut().unwrap().stop_capturing().unwrap();
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p11", 0)));
                view.replace_text_in_range(None, "B", w, cx);
                assert!(view.ensure_layout(width.column_width, w).is_some());

                view.history(false, w, cx).unwrap();
                view.history(false, w, cx).unwrap();
                let layout = view.ensure_layout(width.column_width, w).unwrap();
                assert_eq!(layout.stats.laid_out, 2);

                // 4. External Rc<FlowLayout> holder causes clean fallback without panics or stale text.
                view.page_mut().unwrap().stop_capturing().unwrap();
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p12", 0)));
                view.replace_text_in_range(None, "Z", w, cx);
                let held_layout = view.ensure_layout(width.column_width, w).unwrap();
                assert!(Rc::strong_count(&held_layout) >= 2);
                view.history(false, w, cx).unwrap();
                let next_layout = view.ensure_layout(width.column_width, w).unwrap();
                assert!(!Rc::ptr_eq(&held_layout, &next_layout));
                assert_eq!(
                    text_content(view.snapshot.as_ref().unwrap().block("p12").unwrap()),
                    Some("paragraph 12 body")
                );

                // 5. Snapshot and directory snippet match a full refresh_document().
                let fast_snap = view.snapshot.clone().unwrap();
                let fast_snippet = view
                    .default_doc_directory
                    .doc_preview(&doc_id)
                    .unwrap()
                    .snippet;
                view.refresh_document();
                assert_eq!(*fast_snap, **view.snapshot.as_ref().unwrap());
                assert_eq!(
                    fast_snippet,
                    view.default_doc_directory
                        .doc_preview(&doc_id)
                        .unwrap()
                        .snippet
                );
            })
            .unwrap();
        });
    }

    #[test]
    fn history_fast_path_excludes_database_row_title_page_title_edgeless_map_replace_and_splits() {
        use blocksuite_playground_doc::schema::DatabaseSpec;

        let mut state = DocState::new("undo-exclusions", 80).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Orig Title", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Orig Title".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "alpha beta".into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "db1",
            BlockSpec::Database(DatabaseSpec::default()),
            Some("note"),
            None,
            4,
        )
        .unwrap();
        let _ = page
            .add_database_row_with_cells("db1", "row1", "Row One", Vec::new(), 5)
            .unwrap();
        page.add_block("surf", BlockSpec::Surface, Some("root"), None, 6)
            .unwrap();
        page.add_block(
            "frame1",
            BlockSpec::Frame {
                title: "Frame A".into(),
                xywh: Some("[0,0,400,300]".into()),
                presentation_index: Some("a0".into()),
            },
            Some("surf"),
            None,
            7,
        )
        .unwrap();

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(PlaygroundView::new)
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();

        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                view.set_document(state, cx);
                let width = view.current_page_geometry(f32::from(w.viewport_size().width));
                assert!(view.ensure_layout(width.column_width, w).is_some());

                // 1. Database row title Paragraph.prop:text undo must fall back and refresh db1 row title and layout.
                view.page_mut().unwrap().stop_capturing().unwrap();
                let commit = view
                    .page_mut()
                    .unwrap()
                    .insert_text("row1", "prop:text", 7, " Edited", 100)
                    .unwrap();
                view.did_edit(commit, None, w, cx);
                assert!(view.ensure_layout(width.column_width, w).is_some());
                view.history(false, w, cx).unwrap();
                assert!(view.dirty_text.is_none());
                let db_layout = view.ensure_layout(width.column_width, w).unwrap();
                assert!(db_layout.block("db1").is_some());
                assert!(db_layout.stats.laid_out >= 1);
                drop(db_layout);
                let db_row_title = match &view.snapshot.as_ref().unwrap().block("db1").unwrap().content
                {
                    BlockContent::Database(db) => db.rows[0].title.plain.clone(),
                    _ => panic!("expected database"),
                };
                assert_eq!(db_row_title, "Row One");

                // 2. Page title undo (accepted and rejected rollback) stays on the full path.
                view.page_mut().unwrap().stop_capturing().unwrap();
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("root", 10)));
                view.replace_text_in_range(None, "!", w, cx);
                assert!(view.ensure_layout(width.column_width, w).is_some());
                view.history(false, w, cx).unwrap();
                assert_eq!(
                    text_content(view.snapshot.as_ref().unwrap().block("root").unwrap()),
                    Some("Orig Title")
                );

                // Rejected title undo rolls back to the edited title.
                struct RejectOrigTitle(crate::directory::InMemoryDocDirectory);
                impl crate::directory::WorkspaceDocDirectory for RejectOrigTitle {
                    fn query_linked_docs(
                        &self,
                        req: &crate::directory::DocQueryRequest,
                    ) -> Result<
                        crate::directory::DocQueryPage,
                        crate::directory::DirectoryError,
                    > {
                        self.0.query_linked_docs(req)
                    }

                    fn rename_doc_title(
                        &mut self,
                        id: &crate::directory::EditorDocId,
                        title: &str,
                    ) -> Result<
                        crate::directory::EditorDocSummary,
                        crate::directory::DirectoryError,
                    > {
                        if title == "Orig Title" {
                            return Err(crate::directory::DirectoryError::Other(
                                "rejected".into(),
                            ));
                        }
                        self.0.rename_doc_title(id, title)
                    }

                    fn create_linked_doc(
                        &mut self,
                        title: &str,
                        mode: crate::directory::EditorDocMode,
                        intent_id: Option<&str>,
                    ) -> Result<
                        crate::directory::EditorDocSummary,
                        crate::directory::DirectoryError,
                    > {
                        self.0.create_linked_doc(title, mode, intent_id)
                    }

                    fn has_create_intent(&self, intent_id: &str) -> bool {
                        self.0.has_create_intent(intent_id)
                    }

                    fn is_create_intent_linked(&self, intent_id: &str) -> bool {
                        self.0.is_create_intent_linked(intent_id)
                    }

                    fn mark_create_intent_linked(&mut self, intent_id: &str) {
                        self.0.mark_create_intent_linked(intent_id);
                    }

                    fn mark_doc_root_registered(&mut self, id: &crate::directory::EditorDocId) {
                        self.0.mark_doc_root_registered(id);
                    }
                }
                view.history(true, w, cx).unwrap();
                assert_eq!(
                    text_content(view.snapshot.as_ref().unwrap().block("root").unwrap()),
                    Some("Orig Title!")
                );
                let inner_dir = crate::directory::InMemoryDocDirectory::with_docs([
                    crate::directory::EditorDocSummary {
                        id: crate::directory::EditorDocId::new(HOME_PAGE_ID),
                        title: "Orig Title!".into(),
                        mode: crate::directory::EditorDocMode::Page,
                        updated_at_ms: 1,
                    },
                ]);
                view.set_doc_directory(Box::new(RejectOrigTitle(inner_dir)));
                assert!(view.ensure_layout(width.column_width, w).is_some());
                view.history(false, w, cx).unwrap();
                assert_eq!(
                    text_content(view.snapshot.as_ref().unwrap().block("root").unwrap()),
                    Some("Orig Title!")
                );
                view.custom_doc_directory = None;
                assert!(view.ensure_layout(width.column_width, w).is_some());

                // 3. Map replacement of prop:text (change at [Key(id)] with keys=["prop:text"]) is rejected.
                let map_replace_commit = y_octo::SessionCommit {
                    revision: 1,
                    is_local: true,
                    can_undo: true,
                    can_redo: false,
                    origin_kind: y_octo::SessionOriginKind::Undo { stack_id: 0 },
                    update: Vec::new(),
                    selection_meta: None,
                    changed: vec![y_octo::SessionChangedType {
                        identity: y_octo::TypeIdentity::Root("blocks".into()),
                        path: Some(y_octo::TypePath::root("blocks").key("p1")),
                        keys: vec!["prop:text".into()],
                    }],
                    subdocs_added: Vec::new(),
                    subdocs_removed: Vec::new(),
                };
                assert!(
                    view.single_body_text_history_block(Some(&map_replace_commit))
                        .is_none()
                );

                // 4. Multi-block edit and split paragraph undo/redo fall back cleanly.
                view.page_mut().unwrap().stop_capturing().unwrap();
                let multi_commit = view
                    .page_mut()
                    .unwrap()
                    .structural_edit(200, |p| {
                        p.insert_text("p1", "prop:text", 0, "X", 200)?;
                        p.insert_text("row1", "prop:text", 0, "Y", 200)?;
                        Ok(())
                    })
                    .unwrap();
                view.did_edit(multi_commit, None, w, cx);
                assert!(view.ensure_layout(width.column_width, w).is_some());
                view.history(false, w, cx).unwrap();
                assert_eq!(
                    text_content(view.snapshot.as_ref().unwrap().block("p1").unwrap()),
                    Some("alpha beta")
                );
                let db_row_after_multi =
                    match &view.snapshot.as_ref().unwrap().block("db1").unwrap().content {
                        BlockContent::Database(db) => db.rows[0].title.plain.clone(),
                        _ => panic!("expected database"),
                    };
                assert_eq!(db_row_after_multi, "Row One");

                view.page_mut().unwrap().stop_capturing().unwrap();
                view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p1", 5)));
                view.edit_key("enter", false, w, cx).unwrap();
                assert!(view.ensure_layout(width.column_width, w).is_some());
                let count_after_split = view
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .block("note")
                    .unwrap()
                    .children
                    .len();
                view.history(false, w, cx).unwrap();
                let count_after_undo = view
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .block("note")
                    .unwrap()
                    .children
                    .len();
                assert_eq!(count_after_undo + 1, count_after_split);
                assert_eq!(
                    text_content(view.snapshot.as_ref().unwrap().block("p1").unwrap()),
                    Some("alpha beta")
                );

                // 5. Edit body -> edit title A->B -> undo title -> undo body: authoritative preview matches full refresh.
                {
                    use blocksuite_editor::WorkspaceDocDirectory as _;
                    let doc_id = crate::directory::EditorDocId::new(HOME_PAGE_ID);
                    view.page_mut().unwrap().stop_capturing().unwrap();
                    view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p1", 10)));
                    view.replace_text_in_range(None, " gamma", w, cx);
                    assert!(view.ensure_layout(width.column_width, w).is_some());

                    view.page_mut().unwrap().stop_capturing().unwrap();
                    view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("root", 11)));
                    view.replace_text_in_range(None, " B", w, cx);
                    assert!(view.ensure_layout(width.column_width, w).is_some());

                    // Undo title change, then layout, then undo body change.
                    view.history(false, w, cx).unwrap();
                    assert!(view.ensure_layout(width.column_width, w).is_some());
                    view.history(false, w, cx).unwrap();
                    assert!(view.ensure_layout(width.column_width, w).is_some());
                    // Before refresh_document(), directory get/query/preview must already hold "Orig Title!".
                    assert_eq!(
                        view.default_doc_directory.get(&doc_id).unwrap().title,
                        "Orig Title!"
                    );
                    let queried = view
                        .default_doc_directory
                        .query_linked_docs(&crate::directory::DocQueryRequest::new("", 10))
                        .unwrap();
                    assert_eq!(
                        queried
                            .items
                            .iter()
                            .find(|item| item.doc.id == doc_id)
                            .unwrap()
                            .doc
                            .title,
                        "Orig Title!"
                    );
                    let fast_preview = view.default_doc_directory.doc_preview(&doc_id).unwrap();
                    assert_eq!(fast_preview.title, "Orig Title!");
                    view.refresh_document();
                    let full_preview = view.default_doc_directory.doc_preview(&doc_id).unwrap();
                    assert_eq!(fast_preview.title, full_preview.title);
                    assert_eq!(fast_preview.snippet, full_preview.snippet);
                    assert_eq!(fast_preview.updated_at_ms, full_preview.updated_at_ms);
                    assert_eq!(fast_preview.revision.wrapping_add(1), full_preview.revision);
                }

                // 6. Self-referential EmbedLinkedDoc: snippet change invalidates dirty_text, and
                // 3rd-paragraph undo after title undo refreshes directory + card layout without stale title B.
                {
                    use blocksuite_editor::WorkspaceDocDirectory as _;
                    let doc_id = crate::directory::EditorDocId::new(HOME_PAGE_ID);
                    view.page_mut().unwrap().stop_capturing().unwrap();
                    let c_p2 = view
                        .page_mut()
                        .unwrap()
                        .add_block(
                            "p2",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "second paragraph".into(),
                            },
                            Some("note"),
                            None,
                            398,
                        )
                        .unwrap();
                    view.did_edit(c_p2, None, w, cx);
                    let c_p3 = view
                        .page_mut()
                        .unwrap()
                        .add_block(
                            "p3",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "third paragraph".into(),
                            },
                            Some("note"),
                            None,
                            399,
                        )
                        .unwrap();
                    view.did_edit(c_p3, None, w, cx);
                    let commit = view
                        .page_mut()
                        .unwrap()
                        .add_block(
                            "self-card",
                            BlockSpec::EmbedLinkedDoc {
                                page_id: HOME_PAGE_ID.into(),
                                style: "horizontal".into(),
                                caption: String::new(),
                            },
                            Some("note"),
                            None,
                            400,
                        )
                        .unwrap();
                    view.did_edit(commit, None, w, cx);
                    assert!(view.ensure_layout(width.column_width, w).is_some());

                    // 6a. Editing p1 changes snippet -> Undo/Redo must clear dirty_text for self-card.
                    view.page_mut().unwrap().stop_capturing().unwrap();
                    view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p1", 10)));
                    view.replace_text_in_range(None, "!", w, cx);
                    view.refresh_document();
                    assert!(view.ensure_layout(width.column_width, w).is_some());

                    view.history(false, w, cx).unwrap();
                    assert!(
                        view.dirty_text.is_none(),
                        "snippet change with self-referential EmbedLinkedDoc must fall back from dirty_text"
                    );
                    assert!(view.ensure_layout(width.column_width, w).is_some());

                    view.history(true, w, cx).unwrap();
                    assert!(view.dirty_text.is_none());
                    assert!(view.ensure_layout(width.column_width, w).is_some());
                    view.history(false, w, cx).unwrap();
                    assert!(view.ensure_layout(width.column_width, w).is_some());

                    // 6b. Edit 3rd paragraph (snippet unchanged) -> edit title A->B -> undo title ->
                    // layout -> undo 3rd paragraph: directory get/query/preview and self-card layout
                    // must already reflect authoritative A ("Orig Title!") before refresh_document().
                    view.page_mut().unwrap().stop_capturing().unwrap();
                    view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("p3", 15)));
                    view.replace_text_in_range(None, " delta", w, cx);
                    assert!(view.ensure_layout(width.column_width, w).is_some());

                    view.page_mut().unwrap().stop_capturing().unwrap();
                    view.editor.selection = Some(DocumentSelection::caret(DocPoint::new("root", 11)));
                    view.replace_text_in_range(None, " B", w, cx);
                    assert!(view.ensure_layout(width.column_width, w).is_some());

                    view.history(false, w, cx).unwrap();
                    assert!(view.ensure_layout(width.column_width, w).is_some());
                    view.history(false, w, cx).unwrap();
                    let layout_before_refresh = view.ensure_layout(width.column_width, w).unwrap();
                    assert_eq!(
                        view.default_doc_directory.get(&doc_id).unwrap().title,
                        "Orig Title!"
                    );
                    let queried = view
                        .default_doc_directory
                        .query_linked_docs(&crate::directory::DocQueryRequest::new("", 10))
                        .unwrap();
                    assert_eq!(
                        queried
                            .items
                            .iter()
                            .find(|item| item.doc.id == doc_id)
                            .unwrap()
                            .doc
                            .title,
                        "Orig Title!"
                    );
                    assert_eq!(
                        view.default_doc_directory
                            .doc_preview(&doc_id)
                            .unwrap()
                            .title,
                        "Orig Title!"
                    );
                    let card_rect_before = layout_before_refresh.block("self-card").unwrap().rect();
                    drop(layout_before_refresh);
                    view.refresh_document();
                    let layout_after_refresh = view.ensure_layout(width.column_width, w).unwrap();
                    assert_eq!(
                        card_rect_before,
                        layout_after_refresh.block("self-card").unwrap().rect()
                    );
                    drop(layout_after_refresh);
                }

                // 7. Collapsed hidden child, dirty_text == None, pending_flow_splice, and active overlay fall back.
                {
                    let hidden_commit = y_octo::SessionCommit {
                        revision: 2,
                        is_local: true,
                        can_undo: true,
                        can_redo: false,
                        origin_kind: y_octo::SessionOriginKind::Undo { stack_id: 0 },
                        update: Vec::new(),
                        selection_meta: None,
                        changed: vec![y_octo::SessionChangedType {
                            identity: y_octo::TypeIdentity::Root("blocks".into()),
                            path: Some(y_octo::TypePath::root("blocks").key("p1").key("prop:text")),
                            keys: Vec::new(),
                        }],
                        subdocs_added: Vec::new(),
                        subdocs_removed: Vec::new(),
                    };
                    assert_eq!(
                        view.single_body_text_history_block(Some(&hidden_commit)),
                        Some("p1")
                    );

                    // dirty_text == None
                    let saved_dirty = view.dirty_text.take();
                    assert!(view.single_body_text_history_block(Some(&hidden_commit)).is_none());
                    view.dirty_text = saved_dirty;

                    // pending_flow_splice.is_some()
                    view.pending_flow_splice = Some(crate::layout_splice::FlowSpliceHint {
                        epoch: view.doc_epoch,
                        old_doc_rev: view.doc_rev,
                        new_doc_rev: view.doc_rev + 1,
                        parent_id: "note".into(),
                        slot: 0,
                        op: crate::layout_splice::FlowSpliceOp::Split {
                            edited_id: "p1".into(),
                            new_id: "p2".into(),
                        },
                    });
                    assert!(view.single_body_text_history_block(Some(&hidden_commit)).is_none());
                    view.pending_flow_splice = None;

                    // Active overlay (caption_editor)
                    view.focus_caption("self-card".into(), None, 0, false, w, cx);
                    assert!(view.caption_editor.is_some());
                    assert!(view.single_body_text_history_block(Some(&hidden_commit)).is_none());
                    let _ = view.finish_caption_editor(
                        crate::overlays::InlineTargetEnd::CommitPreedit,
                        Some(cx),
                    );

                    // Collapsed hidden child block is absent from hot layout.
                    view.page_mut().unwrap().stop_capturing().unwrap();
                    let c1 = view
                        .page_mut()
                        .unwrap()
                        .add_block(
                            "toggle1",
                            BlockSpec::List {
                                list_type: blocksuite_playground_doc::schema::ListType::Toggle,
                                text: "Toggle".into(),
                                checked: false,
                                order: None,
                            },
                            Some("note"),
                            None,
                            500,
                        )
                        .unwrap();
                    view.did_edit(c1, None, w, cx);
                    let c_col = view
                        .page_mut()
                        .unwrap()
                        .set_block_prop(
                            "toggle1",
                            "prop:collapsed",
                            y_octo::SessionValue::Any(y_octo::Any::True),
                            500,
                        )
                        .unwrap();
                    view.did_edit(c_col, None, w, cx);
                    let c2 = view
                        .page_mut()
                        .unwrap()
                        .add_block(
                            "hidden-child",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "secret".into(),
                            },
                            Some("toggle1"),
                            None,
                            501,
                        )
                        .unwrap();
                    view.did_edit(c2, None, w, cx);
                    assert!(view.ensure_layout(width.column_width, w).is_some());
                    let collapsed_commit = y_octo::SessionCommit {
                        revision: 3,
                        is_local: true,
                        can_undo: true,
                        can_redo: false,
                        origin_kind: y_octo::SessionOriginKind::Undo { stack_id: 0 },
                        update: Vec::new(),
                        selection_meta: None,
                        changed: vec![y_octo::SessionChangedType {
                            identity: y_octo::TypeIdentity::Root("blocks".into()),
                            path: Some(
                                y_octo::TypePath::root("blocks")
                                    .key("hidden-child")
                                    .key("prop:text"),
                            ),
                            keys: Vec::new(),
                        }],
                        subdocs_added: Vec::new(),
                        subdocs_removed: Vec::new(),
                    };
                    assert!(
                        view.single_body_text_history_block(Some(&collapsed_commit))
                            .is_none()
                    );
                }

                // 8. Edgeless Frame prop:title undo syncs EdgelessLabelEditor.
                view.set_mode(crate::PlaygroundMode::Edgeless, w, cx);
            })
            .unwrap();
        });
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, w, cx| {
                assert!(view.edgeless_begin_inline_edit("frame1", w, cx));
                view.replace_text_in_range(None, "Frame B", w, cx);
                view.edgeless_commit_inline_edit(w, cx);
                assert!(view.edgeless_begin_inline_edit("frame1", w, cx));
                view.history(false, w, cx).unwrap();
                assert_eq!(
                    view.edgeless
                        .authoring
                        .label_editor()
                        .unwrap()
                        .input
                        .text
                        .as_str(),
                    "Frame A"
                );
            })
            .unwrap();
        });
    }
}
