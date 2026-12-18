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
mod input_geometry;
mod input_handler;
mod markdown;
mod marks;
mod navigation;
mod page_edit;
mod page_ops;
mod paste_markdown;
mod preedit_display;
#[cfg(test)]
mod tests_preedit_block;

pub(crate) use awareness::EmbeddedAwareness;
pub use blocksuite_editor::editor_session::*;
pub(crate) use caret_blink::CaretFocus;
#[cfg(test)]
pub(crate) use commands::{
    HistoryRejectFault, set_history_reject_fault, take_history_reject_fallback_hits,
};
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
        commit: Option<Commit>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.did_edit_inner(commit, None, Some(w), true, cx);
    }

    pub(crate) fn did_edit_in(
        &mut self,
        commit: Option<Commit>,
        dirty: Option<&str>,
        w: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.did_edit_inner(commit, dirty, w, false, cx);
    }

    fn did_edit_inner(
        &mut self,
        commit: Option<Commit>,
        dirty: Option<&str>,
        w: Option<&mut Window>,
        label_history: bool,
        cx: &mut Context<Self>,
    ) {
        if let (Some(commit), Some(id)) = (commit, self.page_id.clone()) {
            self.send_page_update(&id, commit.update);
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
        if !dirty.is_some_and(|id| self.refresh_text_block(id)) {
            let label_history_window = label_history.then(|| w.as_deref()).flatten();
            self.refresh_document_with_label_history(label_history_window);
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
            return false;
        };
        let new_has_math = node_has_math(new_node);
        self.snapshot = Some(next);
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

    /// After a remote update: move the selection, and the typed slash menu with its `/`,
    /// to where their text went.
    pub(super) fn resolve_remote_selection(&mut self, cx: &Context<Self>) {
        self.resolve_relative_selection(cx);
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
}
