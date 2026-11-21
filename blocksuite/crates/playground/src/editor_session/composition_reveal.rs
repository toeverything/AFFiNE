use super::*;
use crate::block_flow::{FlowLayout, FlowRect};
use crate::overlays::{BookmarkPromptKind, EquationTarget};

impl PlaygroundView {
    pub(crate) fn reveal_caret(&mut self, layout: &FlowLayout, height: f32, bottom_margin: f32) {
        if !std::mem::take(&mut self.editor.reveal) {
            return;
        }
        let margin = bottom_margin.max(0.0);
        if self.ime_insets.last_keyboard > 0.0
            && let Some(rect) = self.database_input_page_rect(layout)
        {
            self.reveal_page_rect(rect, height, margin);
        } else if let Some(caption) = self.caption_editor.as_ref() {
            if let Some(layout) = self.flow_layout()
                && let Some(block) = layout.block(&caption.block_id)
                && let Some(slot) = block.body.caption_slot.as_ref()
            {
                self.reveal_page_rect(slot.rect.translated(block.x, block.y), height, margin);
            }
        } else if let Some(equation) = self.overlays.equation_editor() {
            let rect = match &equation.target {
                EquationTarget::Block { block_id } => self
                    .flow_layout()
                    .and_then(|layout| layout.block(block_id).map(|block| block.rect())),
                EquationTarget::Inline {
                    block_id,
                    utf16_offset,
                } => self.geometry(&DocPoint::new(block_id, *utf16_offset)),
            };
            if let Some(rect) = rect {
                // The popover fits itself to the visible viewport once its anchor is visible.
                self.reveal_page_rect(rect, height, margin);
            }
        } else if let Some(prompt) = self.overlays.bookmark_prompt()
            && matches!(prompt.kind, BookmarkPromptKind::IframeUrl)
            && let Some(layout) = self.flow_layout()
            && let Some(block) = layout.block(&prompt.block_id)
        {
            self.reveal_page_rect(block.rect(), height, margin);
        } else if let Some(focus) = self.visual_focus()
            && let Some(rect) = self.geometry(&focus)
        {
            if self.overlays.keyboard_toolbar_active_panel().is_some()
                && let Some(block_rect) = self
                    .flow_layout()
                    .and_then(|layout| layout.block(&focus.block_id).map(|b| b.rect()))
                && block_rect.h + margin <= height
            {
                self.reveal_page_rect(block_rect, height, margin);
            }
            self.reveal_page_rect(rect, height, margin);
            self.reveal_code_caret(&focus.block_id, rect.x);
        } else if let Some(cell) = self.table_cell.as_ref()
            && let Some(layout) = self.flow_layout()
            && let Some(block) = layout.block(&cell.block_id)
            && let Some(hit) = block
                .body
                .table_cells
                .iter()
                .find(|c| c.row_id == cell.row_id && c.column_id == cell.column_id)
        {
            self.reveal_page_rect(hit.rect.translated(block.x, block.y), height, margin);
            self.reveal_table_cell_horizontal();
        }
    }

    fn reveal_page_rect(&mut self, rect: FlowRect, height: f32, margin: f32) {
        let bottom = rect.bottom().min(rect.y + (height - margin).max(0.0));
        if rect.y < self.scroll_y {
            self.scroll_y = rect.y.round();
        } else if bottom + margin > self.scroll_y + height {
            self.scroll_y = (bottom + margin - height).round();
        }
    }
}
