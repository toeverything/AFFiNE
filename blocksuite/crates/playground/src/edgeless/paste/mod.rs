//! Edgeless canvas clipboard paste for BlockSuite surface snapshots (including Web
//! double-encoded LZ-String `data-blocksuite-snapshot` HTML with `blocksuite/surface`,
//! `mindmap` trees, child `shape`s, `group`s, `connector`s, and `note` blocks) in one
//! atomic undo step and one room sync update.

mod extract;
mod materialize;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use blocksuite_playground_doc::session::{PasteParent, PasteRoot};
use serde_json::{Map, Value};
use ui::{Context, Window};
use y_octo::{Any, SessionValue};

use self::extract::{
    collect_edgeless_items, extract_edgeless_fallback_blocks, extract_edgeless_payload_from_item,
    validate_note_block_tree, validate_registered_surface_card_block, validate_surface_element,
    wrap_blocks_in_note,
};
pub(super) use self::materialize::{
    PreallocatedBlock, materialize_pasted_block_tree_with_offset,
    materialize_pasted_block_tree_with_options, preallocate_block_tree, set_block_entry,
};
use super::{
    SurfaceCardRegistry, max_spatial_index_with, next_index_after, parse_xywh,
    paste_convert::{
        PASTE_OFFSET, block_json_to_session_value, offset_xywh_by, remap_database_cells,
        remap_group_children, remap_surface_element,
    },
    paste_url,
};
use crate::PlaygroundView;

/// Allocate monotonically increasing fractional indices after `prev_index` across top-level
/// blocks and surface elements sorted by their original `index` (blocks before surface elements
/// on ties, stable within each group).
pub(super) fn assign_mixed_edgeless_indices(
    block_objs: &[Map<String, Value>],
    surface_elems: &[Map<String, Value>],
    mut prev_index: Option<String>,
) -> Option<(Vec<String>, Vec<String>)> {
    let block_index_of = |block: &Map<String, Value>| {
        block
            .get("props")
            .and_then(Value::as_object)
            .and_then(|p| p.get("index").or_else(|| p.get("prop:index")))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let elem_index_of = |elem: &Map<String, Value>| {
        elem.get("index")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let mut order: Vec<(String, bool, usize)> = block_objs
        .iter()
        .enumerate()
        .map(|(i, block)| (block_index_of(block), false, i))
        .chain(
            surface_elems
                .iter()
                .enumerate()
                .map(|(i, elem)| (elem_index_of(elem), true, i)),
        )
        .collect();
    order.sort();
    let mut block_indices = vec![String::new(); block_objs.len()];
    let mut elem_indices = vec![String::new(); surface_elems.len()];
    for (_, is_elem, i) in order {
        let next_idx = next_index_after(prev_index.as_deref()).ok()?;
        prev_index = Some(next_idx.clone());
        let slot = if is_elem {
            &mut elem_indices[i]
        } else {
            &mut block_indices[i]
        };
        *slot = next_idx;
    }
    Some((block_indices, elem_indices))
}

impl PlaygroundView {
    /// Paste BlockSuite surface elements (`mindmap`, `shape`, `group`, `connector`, `text`),
    /// `note`/`frame`/`edgeless-text` block subtrees, or registered `affine:surface`-direct
    /// surface cards from the clipboard into the current Edgeless canvas in one atomic undo step,
    /// pre-allocating globally unique IDs across all items before remapping references,
    /// continuing fractional indices after the current canvas maximum, and offsetting coordinates
    /// by `(+24, +24)`.
    pub(crate) fn paste_edgeless_clipboard_item(
        &mut self,
        item: &ui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let surface_cards = self.edgeless_runtime.surface_cards.clone();
        let mut surface_elems = Vec::new();
        let mut note_blocks: Vec<(Map<String, Value>, PasteParent)> = Vec::new();
        let mut loose_blocks: Vec<Map<String, Value>> = Vec::new();
        if let Some(payload) = extract_edgeless_payload_from_item(item) {
            if !collect_edgeless_items(
                &payload,
                &surface_cards,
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
            note_blocks.push((
                wrap_blocks_in_note(
                    loose_blocks,
                    format!("[{nx:.1},{ny:.1},{note_w:.0},{note_h:.0}]"),
                ),
                PasteParent::AutoBySchema,
            ));
        }
        if surface_elems.is_empty() && note_blocks.is_empty() {
            return false;
        }
        if !surface_elems.iter().all(validate_surface_element) {
            return false;
        }
        if !note_blocks.iter().all(|(block, parent)| match parent {
            PasteParent::Surface => validate_registered_surface_card_block(block, &surface_cards),
            PasteParent::AutoBySchema | PasteParent::Page => {
                validate_note_block_tree(block, true, 0)
            }
        }) {
            return false;
        }

        let now_ms = self.now_ms(cx) as u64;
        let Some(page_id) = self.page_id.clone() else {
            return false;
        };
        let prev_index = self
            .snapshot
            .as_deref()
            .and_then(|snap| max_spatial_index_with(snap, &surface_cards));

        // Pass 1: allocate globally unique IDs for ALL surface elements AND ALL block subtrees
        // into the same `id_map` so Connectors/Groups/Frames remap cleanly.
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
        let block_objs: Vec<Map<String, Value>> =
            note_blocks.iter().map(|(b, _)| b.clone()).collect();
        let Some((block_indices, elem_indices)) =
            assign_mixed_edgeless_indices(&block_objs, &surface_elems, prev_index)
        else {
            return false;
        };
        let mut preallocated_notes: Vec<(PreallocatedBlock<'_>, PasteParent)> =
            Vec::with_capacity(note_blocks.len());
        for (note, parent) in &note_blocks {
            preallocated_notes.push((
                preallocate_block_tree(note, &mut id_map, &mut || self.fresh_block_id()),
                *parent,
            ));
        }
        let prepared_roots: Vec<PasteRoot> = preallocated_notes
            .iter()
            .zip(block_indices)
            .map(|((n, parent), next_idx)| {
                let mut node = materialize_pasted_block_tree_with_options(
                    n,
                    true,
                    *parent == PasteParent::Surface,
                    PASTE_OFFSET,
                    PASTE_OFFSET,
                    &id_map,
                );
                set_block_entry(
                    &mut node.entries,
                    "prop:index",
                    SessionValue::Any(Any::String(next_idx)),
                );
                PasteRoot {
                    node,
                    parent: *parent,
                }
            })
            .collect();

        let mut remapped_elems: Vec<(String, Vec<(String, SessionValue)>)> =
            Vec::with_capacity(surface_elems.len());
        for ((elem, new_id), next_idx) in surface_elems
            .iter()
            .zip(assigned_elem_ids)
            .zip(elem_indices)
        {
            let entries = remap_surface_element(elem, &new_id, &next_idx, &id_map);
            remapped_elems.push((new_id, entries));
        }

        let new_surface_id = (!remapped_elems.is_empty() || !prepared_roots.is_empty())
            .then(|| self.fresh_block_id());
        let Some(page) = self.state.workspace.page_mut(&page_id) else {
            return false;
        };
        let Ok(commit) = page.paste_edgeless_batch_with_parents(
            remapped_elems,
            new_surface_id,
            prepared_roots,
            now_ms,
        ) else {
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
