//! Link hits, target capture, and the Copy, Cut, Paste, and link actions of the context menu.

use std::time::Duration;

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::read::BlockContent;
use ui::{ClipboardItem, ClipboardReadError, Context, Task, Window, point, px};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowBlock, FlowKind, FlowLayout, FlowTextLayout},
    rich_text::DecorationKind,
};

use super::{
    CONTEXT_TOAST_MS, ContextMenuAction, ContextTargetKind, ContextTargetSnapshot, OverlayEvent,
    sanitize_external_link_url,
};

impl PlaygroundView {
    /// Detect whether window coordinates `(x, y)` hit an inline link mark or a Bookmark block,
    /// returning only allowlisted external URLs.
    pub(crate) fn edgeless_context_link_at(
        &self,
        x: f32,
        y: f32,
        window: &Window,
    ) -> Option<String> {
        if self.edgeless.authoring.inline_edit.is_none() {
            let snapshot = self.page_snapshot()?;
            let (origin, _) = self.canvas_rect(window);
            let pos = self
                .edgeless
                .camera
                .screen_to_world(point(px(x), px(y)), origin);
            let hit = self.edgeless.authoring.hit_test_world(
                pos.x.into(),
                pos.y.into(),
                self.edgeless.camera.zoom,
            )?;
            let block = snapshot.block(&hit.id)?;
            return match &block.content {
                BlockContent::Bookmark { url, .. } | BlockContent::ExternalEmbed { url, .. } => {
                    sanitize_external_link_url(url)
                }
                BlockContent::EmbedLinkedDoc { page_id, .. } if !page_id.is_empty() => {
                    Some(self.canvas_linked_card_url(page_id, block.props.get("prop:params")))
                }
                _ => None,
            };
        }
        self.hit_link_url_at(x, y, window)
    }

    pub(crate) fn hit_link_url_at(&self, x: f32, y: f32, window: &Window) -> Option<String> {
        let snapshot = self.page_snapshot()?;
        if self.mode == PlaygroundMode::Page {
            let layout = self.flow_layout()?;
            let (_, canvas_size) = self.canvas_rect(window);
            let geom = self.current_page_geometry(f32::from(canvas_size.width));
            let (wx, wy) = self.window_to_page_world(point(px(x), px(y)), geom.column_x);
            return self.hit_link_in_layout(&layout, wx, wy, &snapshot);
        }
        // In Edgeless inline Note/EdgelessText editing, resolve strictly at right-click coords.
        let (editing_id, is_note) = self.edgeless.authoring.editing_spatial_block()?;
        let (flow_x, flow_y) = self.edgeless_screen_to_spatial_flow(x, y, editing_id, is_note)?;
        let layout = self.edgeless.cached_block_layout(editing_id, is_note)?;
        self.hit_link_in_layout(&layout, flow_x, flow_y, &snapshot)
    }

    pub(crate) fn hit_link_in_layout(
        &self,
        layout: &FlowLayout,
        wx: f32,
        wy: f32,
        snapshot: &blocksuite_playground_doc::read::PageSnapshot,
    ) -> Option<String> {
        for block in &layout.blocks {
            if !block.rect().contains(wx, wy) {
                continue;
            }
            if matches!(block.body.kind, FlowKind::Bookmark)
                && let Some(node) = snapshot.block(&block.block_id)
                && let BlockContent::Bookmark { url, .. } = &node.content
            {
                return sanitize_external_link_url(url);
            }
            if let Some(url) = self.inline_link_at_point(block, wx, wy) {
                return sanitize_external_link_url(&url);
            }
        }
        None
    }

    fn inline_link_at_point(&self, block: &FlowBlock, wx: f32, wy: f32) -> Option<String> {
        let text = block.body.text.as_ref()?;
        let FlowTextLayout::Rich(rich) = &text.layout else {
            return None;
        };
        let pt = point(px(wx - block.x - text.x), px(wy - block.y - text.y));
        rich.inline_decorations()
            .iter()
            .find_map(|deco| match &deco.kind {
                DecorationKind::Link(url) if !url.is_empty() && deco.bounds.contains(&pt) => {
                    Some(url.clone())
                }
                _ => None,
            })
    }

    pub(crate) fn capture_context_target(&self) -> Option<ContextTargetSnapshot> {
        if self.overlays.active_text_field().is_some() {
            return None;
        }
        let kind = if let Some(cell) = self.table_cell.as_ref() {
            ContextTargetKind::TableCell {
                block_id: cell.block_id.clone(),
                row_id: cell.row_id.clone(),
                column_id: cell.column_id.clone(),
                text: cell.input.text.clone(),
                selection: cell.input.selection.clone(),
            }
        } else if let Some(ed) = self.edgeless.authoring.label_editor() {
            ContextTargetKind::EdgelessLabel {
                target: ed.target.clone(),
                text: ed.input.text.clone(),
                selection: ed.input.selection.clone(),
            }
        } else if !self.editor.block_selection.is_empty() {
            ContextTargetKind::BlockSelection {
                block_ids: self.editor.block_selection.iter().cloned().collect(),
            }
        } else if let Some(selection) = self.editor.selection.as_ref() {
            let edgeless_spatial = match self.mode {
                PlaygroundMode::Page => None,
                PlaygroundMode::Edgeless => Some(
                    self.edgeless
                        .authoring
                        .editing_spatial_block()
                        .map(|(id, n)| (id.to_string(), n))
                        .or_else(|| self.edgeless_readonly_selection_target.clone())?,
                ),
            };
            ContextTargetKind::BodySelection {
                edgeless_spatial,
                anchor_block_id: selection.anchor.block_id.clone(),
                focus_block_id: selection.focus.block_id.clone(),
                relative: self.editor.relative_selection.clone(),
            }
        } else {
            return None;
        };
        Some(ContextTargetSnapshot {
            doc_epoch: self.doc_epoch,
            page_id: self.page_id.clone(),
            mode: self.mode,
            kind,
        })
    }

    pub(in crate::overlays) fn handle_context_menu_event(
        &mut self,
        event: &OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            OverlayEvent::OpenContextMenu { x, y } => {
                self.open_context_menu_at(*x, *y, window, cx);
                true
            }
            OverlayEvent::CloseContextMenu => {
                self.context_menu_target = None;
                let now_ms = self.now_ms(cx);
                if self.overlays.close_context_menu(now_ms) {
                    if self.context_menu_focus.contains_focused(window, cx) {
                        self.editor_focus.focus(window, cx);
                    }
                    cx.notify();
                }
                true
            }
            OverlayEvent::ContextMenuAction(action) => {
                let menu_target = self.context_menu_target.take();
                let now_ms = self.now_ms(cx);
                self.overlays.close_context_menu(now_ms);
                if self.context_menu_focus.contains_focused(window, cx) {
                    self.editor_focus.focus(window, cx);
                }
                self.execute_context_menu_action(action.clone(), menu_target, window, cx);
                cx.notify();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn clipboard_item_has_pasteable_content(item: &ClipboardItem) -> bool {
        item.entries()
            .iter()
            .any(|entry| matches!(entry, ui::ClipboardEntry::Image(_)))
            || item.text().is_some_and(|t| !t.is_empty())
            || crate::clipboard::read_slice(item).is_some()
    }

    fn show_paste_fallback_toast(&mut self, cx: &mut Context<Self>) {
        let generation = self
            .overlays
            .show_context_toast(Key::EditorContextMenuPasteFallback.t(self.locale));
        self.context_toast_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(CONTEXT_TOAST_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.overlays.context_toast_expired(generation) {
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(crate) fn execute_context_menu_action(
        &mut self,
        action: ContextMenuAction,
        menu_target: Option<ContextTargetSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ContextMenuAction::Copy => self.run_selection_copy(menu_target, window, cx),
            ContextMenuAction::Cut => self.run_selection_cut(menu_target, window, cx),
            ContextMenuAction::Paste => self.run_selection_paste(menu_target, window, cx),
            ContextMenuAction::OpenLink(url) => {
                self.open_editor_url(url, cx);
            }
            ContextMenuAction::CopyLink(url) => {
                if let Some(clean) = sanitize_external_link_url(&url) {
                    cx.write_to_clipboard(ClipboardItem::new_string(clean));
                }
            }
        }
    }

    pub(super) fn is_context_target_write_blocked(&self, target: &ContextTargetSnapshot) -> bool {
        if self.active_mode_readonly() {
            return true;
        }
        match &target.kind {
            ContextTargetKind::NonEditableSurface => true,
            ContextTargetKind::TableCell { block_id, .. } => self.is_table_block_readonly(block_id),
            ContextTargetKind::EdgelessLabel { target, .. } => {
                !self.is_edgeless_label_writable(target)
            }
            ContextTargetKind::BlockSelection { block_ids } => {
                let Some(snap) = self.snapshot.as_deref() else {
                    return false;
                };
                let index = crate::editor_session::SnapshotLockIndex::new(snap);
                block_ids.iter().any(|id| {
                    index.is_block_locked(id)
                        || snap.block(id).is_some_and(|node| {
                            crate::editor_session::any_locked_in_subtree(node, &index)
                        })
                })
            }
            ContextTargetKind::BodySelection {
                anchor_block_id,
                focus_block_id,
                ..
            } => {
                let Some(snap) = self.snapshot.as_deref() else {
                    return false;
                };
                let index = crate::editor_session::SnapshotLockIndex::new(snap);
                index.is_block_locked(anchor_block_id)
                    || index.is_block_locked(focus_block_id)
                    || (anchor_block_id != focus_block_id
                        && crate::editor_session::cross_block_selection_touches_locked(
                            snap,
                            &index,
                            anchor_block_id,
                            focus_block_id,
                        ))
            }
        }
    }

    pub(crate) fn can_execute_paste_on_target(&self, target: &ContextTargetSnapshot) -> bool {
        !self.is_context_target_write_blocked(target)
            && self.overlays.active_text_field().is_none()
            && self.capture_context_target().as_ref() == Some(target)
    }

    pub(crate) fn spawn_context_paste_task(
        &mut self,
        read_task: Task<Result<Option<ClipboardItem>, ClipboardReadError>>,
        expected: ContextTargetSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().downgrade();
        self.context_paste_task = Some(window.spawn(cx, async move |wcx| {
            let res = read_task.await;
            let _ = wcx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.context_paste_task = None;
                    if !this.can_execute_paste_on_target(&expected) {
                        return;
                    }
                    if let Ok(Some(item)) = res
                        && Self::clipboard_item_has_pasteable_content(&item)
                    {
                        this.execute_paste_on_target(&expected, item, window, cx);
                    } else {
                        this.show_paste_fallback_toast(cx);
                    }
                });
            });
        }));
    }

    pub(crate) fn execute_paste_on_target(
        &mut self,
        target: &ContextTargetSnapshot,
        item: ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_execute_paste_on_target(target) {
            return;
        }
        match &target.kind {
            ContextTargetKind::NonEditableSurface => {}
            ContextTargetKind::TableCell { .. } => {
                if let Some(text) = item.text() {
                    let _ =
                        self.table_cell_edit(window, cx, |cell| cell.input.replace(None, &text));
                }
            }
            ContextTargetKind::EdgelessLabel { .. } => {
                if let Some(text) = item.text() {
                    let _ = self.edgeless_label_edit(window, cx, |ed| ed.replace(None, &text));
                }
            }
            ContextTargetKind::BlockSelection { .. } => {
                let _ = self.paste_into_block_selection(&item, window, cx);
            }
            ContextTargetKind::BodySelection { .. } => {
                if self.mode == PlaygroundMode::Edgeless
                    && self.edgeless.authoring.editing_spatial_block().is_none()
                {
                    return;
                }
                self.paste_body_clipboard_item(&item, window, cx);
            }
        }
    }

    pub(crate) fn execute_copy_or_cut_on_target(
        &mut self,
        target: &ContextTargetSnapshot,
        cut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (cut && self.is_context_target_write_blocked(target))
            || self.overlays.active_text_field().is_some()
            || self.capture_context_target().as_ref() != Some(target)
        {
            return;
        }
        match &target.kind {
            ContextTargetKind::NonEditableSurface => {}
            ContextTargetKind::TableCell { .. } => {
                if let Some(cell) = self.table_cell.as_ref()
                    && !cell.input.selection.is_empty()
                {
                    let s = cell.input.selected_text().to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(s));
                    if cut {
                        let _ =
                            self.table_cell_edit(window, cx, |cell| cell.input.replace(None, ""));
                    }
                }
            }
            ContextTargetKind::EdgelessLabel { .. } => {
                if let Some(ed) = self.edgeless.authoring.label_editor()
                    && !ed.input.selection.is_empty()
                {
                    let s = ed.selected_text().to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(s));
                    if cut {
                        let _ = self.edgeless_label_edit(window, cx, |ed| ed.replace(None, ""));
                    }
                }
            }
            ContextTargetKind::BlockSelection { .. } => {
                if let Some(slice) = self.block_selection_slice() {
                    self.write_clipboard_slice(&slice, cx);
                    if cut {
                        let _ = self.delete_selected_blocks(window, cx);
                    }
                }
            }
            ContextTargetKind::BodySelection { .. } => {
                if let Some(slice) = self.clipboard_slice() {
                    self.write_clipboard_slice(&slice, cx);
                    if cut {
                        let _ = self.edit_key("backspace", false, window, cx);
                    }
                }
            }
        }
    }
}
