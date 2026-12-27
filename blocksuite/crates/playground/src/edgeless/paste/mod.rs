//! Edgeless canvas clipboard paste for BlockSuite surface snapshots (including Web
//! double-encoded LZ-String `data-blocksuite-snapshot` HTML with `blocksuite/surface`,
//! `mindmap` trees, child `shape`s, `group`s, `connector`s, and `note` blocks) in one
//! atomic undo step and one room sync update.

mod extract;
mod materialize;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use blocksuite_playground_doc::session::PastedBlockNode;
use serde_json::{Map, Value};
use ui::{Context, Window};
use y_octo::SessionValue;

use self::extract::{
    collect_edgeless_items, extract_edgeless_fallback_blocks, extract_edgeless_payload_from_item,
    validate_note_block_tree, validate_surface_element, wrap_blocks_in_note,
};
use self::materialize::materialize_pasted_block_tree;
pub(super) use self::materialize::{
    PreallocatedBlock, materialize_pasted_block_tree_with_offset, preallocate_block_tree,
};
use super::{
    max_spatial_index, next_index_after, parse_xywh,
    paste_convert::{
        PASTE_OFFSET, block_json_to_session_value, offset_xywh_by, remap_database_cells,
        remap_group_children, remap_surface_element,
    },
    paste_url,
};
use crate::PlaygroundView;

impl PlaygroundView {
    /// Paste BlockSuite surface elements (`mindmap`, `shape`, `group`, `connector`, `text`)
    /// or `note` block subtrees from the clipboard into the current Edgeless canvas in one
    /// atomic undo step, pre-allocating globally unique IDs across all surface elements and
    /// note blocks before remapping connectors/groups/mindmaps, continuing fractional indices
    /// after the current canvas maximum, and offsetting coordinates by `(+24, +24)`.
    pub(crate) fn paste_edgeless_clipboard_item(
        &mut self,
        item: &ui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut surface_elems = Vec::new();
        let mut note_blocks: Vec<Map<String, Value>> = Vec::new();
        let mut loose_blocks: Vec<Map<String, Value>> = Vec::new();
        if let Some(payload) = extract_edgeless_payload_from_item(item) {
            if !collect_edgeless_items(
                &payload,
                &mut surface_elems,
                &mut note_blocks,
                &mut loose_blocks,
            ) {
                return false;
            }
        } else if item.metadata().is_none()
            && let Some(raw) = item.text()
            && let Some(spec) = paste_url::canvas_url_card(
                &raw,
                self.block_link_origin.as_deref(),
                self.state.workspace.room(),
            )
        {
            return self.paste_canvas_url(spec, window, cx);
        } else if let Some(fallback) = extract_edgeless_fallback_blocks(item) {
            loose_blocks = fallback;
        } else {
            return false;
        }
        if !loose_blocks.is_empty() {
            if !loose_blocks
                .iter()
                .all(|block| validate_note_block_tree(block, false, 0))
            {
                return false;
            }
            let (_, canvas_size) = self.canvas_rect(window);
            let vp_size = ui::size(
                canvas_size.width.max(ui::px(1.0)),
                canvas_size.height.max(ui::px(1.0)),
            );
            let (cx_w, cy_w) = self.edgeless.camera.viewport_center_world(vp_size);
            let note_w = 448.0_f64;
            let note_h = 120.0_f64;
            let nx = f64::from(cx_w) - note_w * 0.5 - PASTE_OFFSET;
            let ny = f64::from(cy_w) - note_h * 0.5 - PASTE_OFFSET;
            note_blocks.push(wrap_blocks_in_note(
                loose_blocks,
                format!("[{nx:.1},{ny:.1},{note_w:.0},{note_h:.0}]"),
            ));
        }
        if surface_elems.is_empty() && note_blocks.is_empty() {
            return false;
        }
        if !surface_elems.iter().all(validate_surface_element) {
            return false;
        }
        if !note_blocks
            .iter()
            .all(|note| validate_note_block_tree(note, true, 0))
        {
            return false;
        }

        let now_ms = self.now_ms(cx) as u64;
        let Some(page_id) = self.page_id.clone() else {
            return false;
        };
        let mut prev_index = self.snapshot.as_deref().and_then(max_spatial_index);

        // Pass 1: allocate globally unique IDs for ALL surface elements AND ALL note subtrees
        // into the same `id_map` so Connectors/Groups pointing to pasted Notes remap cleanly.
        let mut id_map: HashMap<String, String> = HashMap::new();
        let mut assigned_elem_ids: Vec<String> = Vec::with_capacity(surface_elems.len());
        for elem in &surface_elems {
            let new_id = self.fresh_block_id();
            if let Some(old_id) = elem.get("id").and_then(Value::as_str)
                && !old_id.is_empty()
            {
                id_map.insert(old_id.to_string(), new_id.clone());
            }
            assigned_elem_ids.push(new_id);
        }
        let mut preallocated_notes: Vec<PreallocatedBlock> = Vec::with_capacity(note_blocks.len());
        for note in &note_blocks {
            preallocated_notes.push(preallocate_block_tree(note, &mut id_map, &mut || {
                self.fresh_block_id()
            }));
        }
        let prepared_notes: Vec<PastedBlockNode> = preallocated_notes
            .iter()
            .map(|n| materialize_pasted_block_tree(n, true, &id_map))
            .collect();

        let mut remapped_elems: Vec<(String, Vec<(String, SessionValue)>)> =
            Vec::with_capacity(surface_elems.len());
        for (elem, new_id) in surface_elems.iter().zip(assigned_elem_ids) {
            let Ok(next_idx) = next_index_after(prev_index.as_deref()) else {
                return false;
            };
            prev_index = Some(next_idx.clone());
            let entries = remap_surface_element(elem, &new_id, &next_idx, &id_map);
            remapped_elems.push((new_id, entries));
        }

        let new_surface_id = (!remapped_elems.is_empty() || !prepared_notes.is_empty())
            .then(|| self.fresh_block_id());
        let Some(page) = self.state.workspace.page_mut(&page_id) else {
            return false;
        };
        let Ok(commit) =
            page.paste_edgeless_batch(remapped_elems, new_surface_id, prepared_notes, now_ms)
        else {
            return false;
        };
        if let Some(commit) = commit {
            if let Some((slice, _, blobs, skipped)) = crate::clipboard::read_slice_with_blobs_within(
                item,
                crate::clipboard::MAX_CLIPBOARD_BLOB_BYTES,
                crate::clipboard::MAX_CLIPBOARD_TOTAL_BLOB_BYTES,
            ) {
                self.apply_clipboard_slice_blobs(&slice, blobs, skipped, cx);
            }
            self.send_page_update(&page_id, commit.update);
        }
        self.refresh_document();
        cx.notify();
        true
    }
}
