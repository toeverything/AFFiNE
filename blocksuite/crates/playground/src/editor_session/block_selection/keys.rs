use blocksuite_playground_doc::{
    DocResult,
    schema::{ListType, ParagraphType},
};
use ui::{Context, KeyDownEvent, Window};

use super::*;
use crate::overlays::SlashCommand;

pub(in crate::editor_session) fn conversion_shortcut(
    key: &str,
    alt: bool,
    shift: bool,
) -> Option<SlashCommand> {
    if alt && !shift {
        return match key {
            "0" => Some(SlashCommand::Paragraph(ParagraphType::Text)),
            "1" => Some(SlashCommand::Paragraph(ParagraphType::H1)),
            "2" => Some(SlashCommand::Paragraph(ParagraphType::H2)),
            "3" => Some(SlashCommand::Paragraph(ParagraphType::H3)),
            "4" => Some(SlashCommand::Paragraph(ParagraphType::H4)),
            "5" => Some(SlashCommand::Paragraph(ParagraphType::H5)),
            "6" => Some(SlashCommand::Paragraph(ParagraphType::H6)),
            "8" => Some(SlashCommand::List(ListType::Bulleted)),
            "9" => Some(SlashCommand::List(ListType::Numbered)),
            "c" => Some(SlashCommand::Code),
            "d" => Some(SlashCommand::Divider),
            _ => None,
        };
    }
    if shift && !alt {
        return match key {
            "0" | ")" => Some(SlashCommand::Paragraph(ParagraphType::Text)),
            "1" | "!" => Some(SlashCommand::Paragraph(ParagraphType::H1)),
            "2" | "@" => Some(SlashCommand::Paragraph(ParagraphType::H2)),
            "3" | "#" => Some(SlashCommand::Paragraph(ParagraphType::H3)),
            "4" | "$" => Some(SlashCommand::Paragraph(ParagraphType::H4)),
            "5" | "%" => Some(SlashCommand::Paragraph(ParagraphType::H5)),
            "6" | "^" => Some(SlashCommand::Paragraph(ParagraphType::H6)),
            "8" | "*" => Some(SlashCommand::List(ListType::Bulleted)),
            "9" | "(" => Some(SlashCommand::List(ListType::Numbered)),
            "d" => Some(SlashCommand::Divider),
            _ => None,
        };
    }
    None
}

impl PlaygroundView {
    pub(in crate::editor_session) fn handle_block_selection_key(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.editor.block_selection.is_empty() {
            return Ok(false);
        }
        let m = e.keystroke.modifiers;
        let cmd = m.secondary(cx);
        let key = e.keystroke.key.as_str();
        if cmd && let Some(command) = conversion_shortcut(key, m.alt, m.shift) {
            self.convert_selected_blocks(command, w, cx)?;
            return Ok(true);
        }
        match key {
            "up" | "down" if !cmd && !m.alt => {
                self.navigate_block_selection(key == "up", m.shift, w, cx);
                Ok(true)
            }
            "tab" if !cmd && !m.alt => {
                let ids = self.editor.block_selection.clone();
                self.indent_or_outdent_blocks(&ids, m.shift, None, w, cx)?;
                Ok(true)
            }
            "escape" => {
                self.clear_block_selection_fields();
                self.announce_selection(cx);
                w.notify_text_selection_changed(&self.editor_focus);
                cx.notify();
                Ok(true)
            }
            "backspace" | "delete" if m.number_of_modifiers() == 0 => {
                self.delete_selected_blocks(w, cx)?;
                Ok(true)
            }
            "backspace" | "delete" => Ok(true),
            "enter" => {
                if self.editor.block_selection.len() == 1
                    && let Some(single_id) = self.editor.block_selection.first().cloned()
                    && let Some(snapshot) = self.snapshot.as_ref()
                    && let Some(node) = snapshot.block(&single_id)
                    && !matches!(node.content, BlockContent::Page { .. })
                    && let Some(text) = text_content(node)
                {
                    let len = text.encode_utf16().count() as u64;
                    self.change_selection(
                        DocumentSelection::caret(DocPoint::new(single_id, len)),
                        w,
                        cx,
                    );
                    return Ok(true);
                }
                if self.active_mode_readonly() {
                    return Ok(true);
                }
                let last_id = self.editor.block_selection.last().cloned();
                if let Some(last_id) = last_id
                    && let Some(snapshot) = self.snapshot.clone()
                    && let Some((parent, slot)) = parent_of(&snapshot, &last_id)
                {
                    let (parent, insert_slot) = paragraph_slot(
                        &snapshot,
                        parent,
                        blocksuite_playground_doc::read::slot_after_collapsed_heading(parent, slot),
                    );
                    let new_id = self.fresh_block_id();
                    let now = self.now_ms(cx) as u64;
                    let page = self.page_mut()?;
                    page.stop_capturing()?;
                    let commit = page.add_block(
                        &new_id,
                        paragraph(),
                        Some(&parent.id),
                        Some(insert_slot as u64),
                        now,
                    )?;
                    self.clear_block_selection_fields();
                    self.editor.selection =
                        Some(DocumentSelection::caret(DocPoint::new(new_id, 0)));
                    self.editor.last_typing = None;
                    self.did_edit(commit, None, w, cx);
                }
                Ok(true)
            }
            "c" | "x" if cmd => {
                if let Some(slice) = self.block_selection_slice() {
                    self.write_clipboard_slice(&slice, cx);
                    if key == "x" {
                        self.delete_selected_blocks(w, cx)?;
                    }
                }
                Ok(true)
            }
            "a" if cmd => {
                self.select_all_blocks(w, cx);
                Ok(true)
            }
            "z" if cmd => {
                if !self.active_mode_readonly() {
                    self.clear_block_selection_fields();
                    self.history(m.shift, w, cx)?;
                }
                Ok(true)
            }
            "y" if cmd => {
                if !self.active_mode_readonly() {
                    self.clear_block_selection_fields();
                    self.history(true, w, cx)?;
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn navigate_block_selection(
        &mut self,
        up: bool,
        shift: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layout = if self.mode == crate::PlaygroundMode::Page {
            let width = self
                .current_page_geometry(f32::from(self.canvas_rect(w).1.width))
                .column_width;
            self.ensure_layout(width, w)
        } else {
            self.flow_layout()
        };
        let Some(layout) = layout else {
            return;
        };
        let body: Vec<&crate::block_flow::FlowBlock> = layout
            .blocks
            .iter()
            .filter(|b| !matches!(b.body.kind, block_flow::FlowKind::Title))
            .collect();
        if body.is_empty() {
            return;
        }
        if shift {
            let anchor_id = self
                .editor
                .block_selection_anchor
                .clone()
                .or_else(|| {
                    if up {
                        self.editor.block_selection.first().cloned()
                    } else {
                        self.editor.block_selection.last().cloned()
                    }
                })
                .unwrap_or_else(|| body[0].block_id.clone());
            let focus_id = self
                .editor
                .block_selection_focus
                .clone()
                .unwrap_or_else(|| anchor_id.clone());
            let Some(anchor_idx) = body.iter().position(|b| b.block_id == anchor_id) else {
                return;
            };
            let focus_idx = body
                .iter()
                .position(|b| b.block_id == focus_id)
                .unwrap_or(anchor_idx);
            let next_idx = if up {
                focus_idx.saturating_sub(1)
            } else {
                (focus_idx + 1).min(body.len() - 1)
            };
            let lo = anchor_idx.min(next_idx);
            let hi = anchor_idx.max(next_idx);
            self.editor.block_selection =
                body[lo..=hi].iter().map(|b| b.block_id.clone()).collect();
            self.editor.block_selection_anchor = Some(anchor_id);
            self.editor.block_selection_focus = Some(body[next_idx].block_id.clone());
            self.announce_selection(cx);
            w.notify_text_selection_changed(&self.editor_focus);
            cx.notify();
            return;
        }
        let edge_id = if up {
            self.editor.block_selection.first()
        } else {
            self.editor.block_selection.last()
        };
        let Some(cur_idx) = edge_id.and_then(|id| body.iter().position(|b| b.block_id == *id))
        else {
            return;
        };
        let target_idx = if up {
            let Some(prev) = cur_idx.checked_sub(1) else {
                return;
            };
            prev
        } else if cur_idx + 1 < body.len() {
            cur_idx + 1
        } else {
            return;
        };
        let target = body[target_idx];
        if target.editable() {
            let offset = if up {
                target.body.plain.encode_utf16().count() as u64
            } else {
                0
            };
            self.change_selection(
                DocumentSelection::caret(DocPoint::new(&target.block_id, offset)),
                w,
                cx,
            );
        } else {
            self.editor.block_selection = vec![target.block_id.clone()];
            self.editor.block_selection_anchor = Some(target.block_id.clone());
            self.editor.block_selection_focus = Some(target.block_id.clone());
            self.announce_selection(cx);
            w.notify_text_selection_changed(&self.editor_focus);
            cx.notify();
        }
    }

    pub(crate) fn run_selection_copy(
        &mut self,
        target: Option<crate::overlays::ContextTargetSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = target.or_else(|| self.capture_context_target()) {
            self.execute_copy_or_cut_on_target(&target, false, window, cx);
        }
    }

    pub(crate) fn run_selection_cut(
        &mut self,
        target: Option<crate::overlays::ContextTargetSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = target.or_else(|| self.capture_context_target()) {
            self.execute_copy_or_cut_on_target(&target, true, window, cx);
        }
    }

    pub(crate) fn run_selection_paste(
        &mut self,
        target: Option<crate::overlays::ContextTargetSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = target.or_else(|| self.capture_context_target()) else {
            return;
        };
        if !self.can_execute_paste_on_target(&target) {
            return;
        }
        if let Some(item) = cx.read_from_clipboard()
            && Self::clipboard_item_has_pasteable_content(&item)
        {
            self.execute_paste_on_target(&target, item, window, cx);
            return;
        }
        let read_task = cx.read_from_clipboard_async();
        self.spawn_context_paste_task(read_task, target, window, cx);
    }

    pub(crate) fn run_selection_select_all(
        &mut self,
        target: Option<crate::overlays::ContextTargetSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = target.or_else(|| self.capture_context_target()) else {
            return;
        };
        match target.kind {
            crate::overlays::ContextTargetKind::TableCell { .. } => {
                let _ = self.table_cell_input(window, cx, |c| {
                    let end = blocksuite_editor::inline_input::utf16_len(&c.input.text);
                    c.input.select(0..end);
                });
            }
            crate::overlays::ContextTargetKind::EdgelessLabel { .. } => {
                let _ = self.edgeless_label_input(window, cx, |ed| {
                    let end = blocksuite_editor::inline_input::utf16_len(&ed.input.text);
                    ed.select(0..end);
                });
            }
            crate::overlays::ContextTargetKind::BlockSelection { .. } => {
                self.select_all_blocks(window, cx);
            }
            crate::overlays::ContextTargetKind::BodySelection { .. } => {
                self.select_all_progressive(window, cx);
            }
            crate::overlays::ContextTargetKind::NonEditableSurface => {}
        }
    }

    /// `Mod+A` on a text selection, as BlockSuite's `textCommonKeymap`: the whole text of the
    /// block where the selection starts, then that block, then every block (the block
    /// selection's own `Mod+A`). The page title is an editing host of its own, so it keeps its
    /// whole text, and a block without text selects every block at once.
    pub(crate) fn select_all_progressive(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let layout = if self.mode == PlaygroundMode::Page {
            let width = self
                .current_page_geometry(f32::from(self.canvas_rect(w).1.width))
                .column_width;
            self.ensure_layout(width, w)
        } else {
            self.flow_layout()
        };
        let (Some(sel), Some(layout)) = (self.editor.selection.clone(), layout) else {
            return;
        };
        let Some((start, end, ..)) = sel.ordered(&layout) else {
            return;
        };
        let id = start.block_id.clone();
        let node = self.snapshot.as_ref().and_then(|s| s.block(&id));
        let Some(text) = node.and_then(text_content) else {
            return self.select_all_blocks(w, cx);
        };
        let full_len = text.encode_utf16().count() as u64;
        let is_title = matches!(node.map(|n| &n.content), Some(BlockContent::Page { .. }));
        let whole = start.offset() == 0 && (end.block_id != id || end.offset() == full_len);
        if whole && !is_title {
            self.set_block_selection(vec![id], false, w, cx);
        } else {
            let anchor = DocPoint::new(&id, 0);
            let focus = DocPoint::new(&id, full_len);
            self.change_selection(DocumentSelection { anchor, focus }, w, cx);
        }
    }

    pub(crate) fn select_all_blocks(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let ids = self.all_scope_block_ids();
        if !ids.is_empty() {
            self.editor.selection = None;
            self.editor.block_selection_anchor = ids.first().cloned();
            self.editor.block_selection_focus = ids.last().cloned();
            self.editor.block_selection = ids;
            self.editor.pending_marks.clear();
            self.announce_selection(cx);
            w.notify_text_selection_changed(&self.editor_focus);
            cx.notify();
        }
    }

    pub(crate) fn open_link_bar_shortcut(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let width = self
            .current_page_geometry(f32::from(self.canvas_rect(w).1.width))
            .column_width;
        let Some(layout) = self.ensure_layout(width, w) else {
            return;
        };
        let Some(selection_format) = self.selection_format(&layout) else {
            return;
        };
        let now_ms = self.now_ms(cx);
        let before = self.link_input_state();
        self.overlays.open_link_field(&selection_format, now_ms);
        self.sync_link_input(before, w, cx);
    }

    /// Append viewport-culled whole-block selection highlight elements using the cached
    /// world-space selection rectangles when layout, revision, and selection ids are unchanged.
    pub(in crate::editor_session) fn block_selection_elements(
        &mut self,
        layout: &std::rc::Rc<crate::block_flow::FlowLayout>,
        v: crate::block_flow::PageViewport,
        palette: &crate::theme::Palette,
        el: &mut Vec<ui::AnyElement>,
    ) {
        if self.editor.block_selection.is_empty() {
            return;
        }
        let cache_hit = self
            .overlays
            .block_selection_rects_cache
            .as_ref()
            .is_some_and(|c| {
                c.key.matches(self.doc_rev, layout)
                    && c.selected_ids.as_slice() == self.editor.block_selection.as_slice()
            });
        if !cache_hit {
            let items = overlays::block_selection_visual_items(
                self.snapshot.as_deref(),
                layout,
                &self.editor.block_selection,
            );
            let (rects, is_surface_ref) = items
                .into_iter()
                .map(|i| (i.rect, i.is_surface_ref))
                .unzip();
            self.overlays.block_selection_rects_cache = Some(overlays::BlockSelectionRectsCache {
                key: overlays::LayoutCacheKey::new(self.doc_rev, layout),
                selected_ids: self.editor.block_selection.clone(),
                rects,
                is_surface_ref,
            });
        }
        let Some(cache) = self.overlays.block_selection_rects_cache.as_ref() else {
            return;
        };
        let frame_border_active = self
            .theme
            .css_var("--affine-v2-edgeless-frame-border-active")
            .unwrap_or(palette.brand);
        let mut first_block = true;
        for (&r, &is_surface_ref) in cache.rects.iter().zip(&cache.is_surface_ref) {
            if r.bottom() < v.scroll_y || r.y > v.scroll_y + v.height {
                continue;
            }
            let base = ui::div()
                .absolute()
                .left(px(v.column_x + r.x))
                .top(px(r.y - v.scroll_y))
                .w(px(r.w.max(1.0)))
                .h(px(r.h));
            let mut d = if is_surface_ref {
                base.rounded(px(8.0))
                    .border_1()
                    .border_color(frame_border_active)
            } else {
                base.rounded(px(4.0)).bg(palette.brand.opacity(0.14))
            };
            if r.y >= v.scroll_y
                && r.bottom() <= v.scroll_y + v.height
                && std::mem::take(&mut first_block)
            {
                d = d.snapshot(
                    ui::snap_id!("page.block_selection"),
                    Some(ui::snap_id!("{}", crate::block_flow::PAGE_SURFACE_ID)),
                );
            }
            el.push(d.into_any_element());
        }
    }
}
