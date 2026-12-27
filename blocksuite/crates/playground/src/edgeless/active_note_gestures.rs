//! Pointer down/hover dispatch inside an Edgeless Active Note (or EdgelessText):
//! Database authoring & popovers, Simple Table cell focus & split-brain prevention,
//! non-editable media/embed block selection, inline link/`@ref` clicks, and text carets.

use blocksuite_editor::{
    block_flow::FlowKind,
    overlays::{LinkPopupTarget, OverlayEvent},
};
use ui::{Context, MouseDownEvent, Window};

use crate::{
    PlaygroundView,
    editor_session::{DocPoint, DocumentSelection},
    overlays::InlineTargetEnd,
};

use super::{NOTE_CARD_PADDING, point_in_rotated_rect, rotate_point_around};

impl PlaygroundView {
    /// Dismiss every Active Note overlay state (table cell and table hover drags, database
    /// authoring and record peek, block selection, image resize, text drag, menus, link
    /// popup, hover) when the Note stops being edited.
    pub(super) fn clear_active_note_overlays(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.clear_active_note_overlays_with_end(InlineTargetEnd::CommitPreedit, window, cx);
    }

    pub(super) fn clear_active_note_overlays_with_end(
        &mut self,
        end: InlineTargetEnd,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.finish_inline_targets(end, window, Some(cx));
        self.clear_block_selection_fields();
        self.dismiss_all_database_authoring(None, cx);
        self.cancel_image_resize_drag();
        self.editor.selection = None;
        self.editor.dragging = false;
        self.editor.slash_trigger = None;
        self.editor.linked_doc_trigger = None;
        self.last_link_popup_caret = None;
        self.database_record_sheet = None;
        self.overlays.table_hover = Default::default();
        let now_ms = self.now_ms(cx);
        self.overlays.pointer_pressed(now_ms);
        self.overlays.hide_hover();
    }

    /// Route a primary pointer down when an Edgeless Note or EdgelessText is actively being
    /// edited. Returns `true` when the press was consumed inside the Active Note (or an open
    /// Database popover extending outside the Note card) so the caller stays in Active Note mode.
    pub(super) fn handle_active_note_left_down(
        &mut self,
        event: &MouseDownEvent,
        wx: f32,
        wy: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let sx = f32::from(event.position.x);
        let sy = f32::from(event.position.y);
        if self.try_click_database_popover(sx, sy, window, cx) {
            return true;
        }
        let authoring = &self.edgeless.authoring;
        let Some((editing_id, is_note)) = authoring.editing_spatial_block() else {
            return false;
        };
        let Some(slot) = authoring
            .painted_items
            .iter()
            .position(|i| i.id == editing_id)
        else {
            return false;
        };
        let info = &authoring.painted_items[slot];
        let in_body = point_in_rotated_rect(wx, wy, info.rect, info.rotate_deg);
        if !in_body
            && !(is_note
                && point_in_rotated_rect(
                    wx,
                    wy,
                    info.rect
                        .dilate(Self::ACTIVE_NOTE_EXTRA_PADDING * info.scale),
                    info.rotate_deg,
                ))
        {
            return false;
        }
        let occluded = if is_note {
            authoring.is_occluded_above(slot, wx, wy, self.edgeless.camera.zoom)
        } else {
            authoring.hit_test_frame_title_pill(wx, wy).is_some()
        };
        if occluded {
            return false;
        }
        let now_ms = self.now_ms(cx);
        if !in_body {
            self.overlays.pointer_pressed(now_ms);
            cx.notify();
            return true;
        }

        let (cx_w, cy_w) = info.rect.center();
        let (lx, ly) = rotate_point_around(wx, wy, cx_w, cy_w, -info.rotate_deg);
        let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
        let flow_x = (lx - info.rect.x) / info.scale - pad;
        let flow_y = (ly - info.rect.y) / info.scale - pad;

        let editing_id = editing_id.to_owned();
        if is_note {
            self.sync_active_note_flow(&editing_id, window);
        }
        let Some(layout) = self.edgeless.cached_block_layout(&editing_id, is_note) else {
            if is_note {
                self.overlays.pointer_pressed(now_ms);
                cx.notify();
            }
            return is_note;
        };

        // 1. Database block inside Active Note: dispatch authoring/view clicks without exiting Note.
        if is_note
            && let Some((block_id, local_x, local_y)) = layout.blocks.iter().find_map(|block| {
                let r = block.rect();
                (block.body.kind == FlowKind::Database
                    && flow_y >= r.y
                    && flow_y <= r.bottom()
                    && flow_x >= r.x - 20.0
                    && flow_x <= r.right())
                .then(|| (block.block_id.clone(), flow_x - r.x, flow_y - r.y))
            })
        {
            self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
            self.clear_block_selection_fields();
            self.dismiss_all_database_authoring(Some(&block_id), cx);
            let consumed = self.dispatch_database_page_mouse_down(
                &block_id,
                local_x,
                local_y,
                event.click_count,
                false,
                window,
                cx,
            );
            self.refresh_database_hover(window, cx);
            self.show_database_readonly_toast_once(cx);
            if self.database_input.is_none() {
                self.editor.selection = None;
                self.editor_focus.focus(window, cx);
                if !consumed && self.database_readonly {
                    self.set_block_selection(vec![block_id], false, window, cx);
                }
            } else {
                self.editor_focus.focus(window, cx);
            }
            self.editor.dragging = false;
            cx.notify();
            return true;
        }

        self.dismiss_all_database_authoring(None, cx);

        // 2. Simple Table cell inside Active Note: route directly to `focus_table_cell_pointer`.
        if is_note
            && let Some((bid, rid, cid)) = layout.blocks.iter().find_map(|block| {
                if block.body.kind != FlowKind::Table {
                    return None;
                }
                let r = block.rect();
                if flow_y < r.y || flow_y > r.bottom() {
                    return None;
                }
                let scroll_x = self.overlays.code_scroll_x(&block.block_id);
                let tx = flow_x - r.x + scroll_x;
                let ty = flow_y - r.y;
                block
                    .body
                    .table_cells
                    .iter()
                    .find(|c| c.rect.contains(tx, ty))
                    .map(|c| {
                        (
                            block.block_id.clone(),
                            c.row_id.clone(),
                            c.column_id.clone(),
                        )
                    })
            })
        {
            self.clear_block_selection_fields();
            self.focus_table_cell_pointer(
                bid,
                rid,
                cid,
                Some((sx, sy)),
                event.click_count,
                event.modifiers.shift,
                window,
                cx,
            );
            return true;
        }

        // 3. Any click outside a Simple Table cell clears `table_cell` (prevents cursor/input split-brain).
        self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
        self.overlays.pointer_pressed(now_ms);
        self.cancel_image_resize_drag();
        self.editor.slash_trigger = None;
        self.editor.linked_doc_trigger = None;
        self.clear_block_selection_fields();

        // 4. Non-editable blocks (Image, Bookmark, Attachment, Embed, Divider, Callout, Latex).
        if is_note
            && let Some((block_id, kind, can_lightbox)) = layout.blocks.iter().find_map(|block| {
                (!block.editable()
                    && (block.rect().contains(flow_x, flow_y)
                        || (flow_y >= block.rect().y && flow_y <= block.rect().bottom())))
                .then(|| {
                    (
                        block.block_id.clone(),
                        block.body.kind,
                        block.body.is_resizable_image(),
                    )
                })
            })
        {
            self.editor_focus.focus(window, cx);
            if matches!(kind, FlowKind::Callout)
                && self.focus_or_create_callout_child(&block_id, window, cx)
            {
                return true;
            }
            if matches!(kind, FlowKind::Image) && event.click_count >= 2 && can_lightbox {
                self.dispatch_overlay(OverlayEvent::OpenImageLightbox(block_id), window, cx);
                return true;
            }
            self.set_block_selection(vec![block_id], false, window, cx);
            return true;
        }

        // 5. Inline link / `@reference` hit inside Active Note text blocks.
        let clicked_popup = if is_note && event.click_count == 1 && !event.modifiers.shift {
            self.hit_active_note_link_or_ref(&layout, flow_x, flow_y)
        } else {
            None
        };
        if let Some((LinkPopupTarget::Reference { page_id, .. }, _)) = &clicked_popup
            && event.modifiers.secondary(cx)
        {
            self.open_linked_doc(page_id, Some(window), cx);
            return true;
        }
        if !self.is_touch_host()
            && !event.modifiers.alt
            && let Some((LinkPopupTarget::Link { url, .. }, _)) = &clicked_popup
            && let Some(clean) = blocksuite_editor::clipboard::sanitize::sanitize_url(url)
                .filter(|u| !u.starts_with('#'))
        {
            self.overlays.close_link_popup(now_ms);
            self.open_editor_url(clean, cx);
            cx.notify();
            return true;
        }

        // 6. Standard text caret / word / line / shift selection inside the Note/EdgelessText.
        if let Some(pt) = self.hit_edgeless_text(&layout, flow_x, flow_y) {
            let mut sel = DocumentSelection::caret(pt.clone());
            if event.click_count >= 2 {
                let s = self.block_text(&pt.block_id).unwrap_or("");
                let range = if event.click_count == 2 {
                    crate::editor_session::word_range(s, pt.offset())
                } else {
                    0..s.encode_utf16().count() as u64
                };
                sel.anchor = DocPoint::new(&pt.block_id, range.start);
                sel.focus = DocPoint::new(&pt.block_id, range.end);
                self.editor.dragging = false;
            } else if event.modifiers.shift
                && let Some(old) = &self.editor.selection
                && layout
                    .block(&old.anchor.block_id)
                    .map(|block| block.is_title_block)
                    == layout.block(&pt.block_id).map(|block| block.is_title_block)
            {
                sel.anchor = old.anchor.clone();
                self.editor.dragging = true;
            } else {
                self.editor.dragging = true;
            }
            self.change_selection(sel, window, cx);
            if self.is_touch_host() {
                self.restore_software_keyboard(window);
            }
            if let Some((target, anchor_utf16)) = clicked_popup {
                self.open_link_popup(target, anchor_utf16, false, now_ms);
                let rev = self.page().map_or(0, |p| p.revision());
                self.last_link_popup_caret = self
                    .editor
                    .selection
                    .as_ref()
                    .map(|s| (s.focus.clone(), rev));
                cx.notify();
            }
            return true;
        }

        // Click landed in Note padding: keep Active Note open without jumping out.
        true
    }

    fn hit_active_note_link_or_ref(
        &self,
        layout: &blocksuite_editor::block_flow::FlowLayout,
        flow_x: f32,
        flow_y: f32,
    ) -> Option<(LinkPopupTarget, Option<usize>)> {
        let block = layout
            .blocks
            .iter()
            .find(|b| b.rect().contains(flow_x, flow_y))?;
        let (target, anchor_utf16, _) = self.link_or_ref_in_block(block, flow_x, flow_y, None)?;
        Some((self.map_target_for_preedit_commit(target)?, anchor_utf16))
    }
}
