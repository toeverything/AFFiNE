//! Edgeless `note-slicer`: split a selected `affine:note` at a child block boundary
//! into two Notes in a single atomic undo step, preserving Page sibling reading order,
//! `{light, dark}` theme backgrounds, and `prop:edgeless` shadow/style properties.

use std::collections::HashMap;

use blocksuite_playground_doc::{
    read::{BlockContent, NoteDisplayMode},
    schema::BlockSpec,
    session::PageDocSession,
};
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::PlaygroundView;

use super::{
    NOTE_CARD_PADDING, SpatialItemKind, next_spatial_index,
    paste_convert::{block_json_to_session_value, json_to_any},
};

impl PlaygroundView {
    /// Split the currently selected Edgeless Note at child index `split_index` (`1..children.len()`),
    /// moving `children[split_index..]` into a new Note inserted immediately after the source Note
    /// in `page.children` in one atomic undo step.
    pub fn edgeless_slice_selected_note(
        &mut self,
        split_index: usize,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.is_edgeless_write_readonly() || self.is_page_write_readonly() {
            return None;
        }
        let single = self.edgeless.authoring.single_selected()?.clone();
        if single.kind != SpatialItemKind::Note || single.locked {
            return None;
        }
        let snapshot = self.snapshot.clone()?;
        let root = snapshot.root.as_ref()?;
        let root_id = root.id.clone();
        let source_note_index = root.children.iter().position(|c| c.id == single.id)?;
        let insert_index = (source_note_index + 1) as u64;
        let note_node = snapshot.block(&single.id)?;
        if split_index == 0 || split_index >= note_node.children.len() {
            return None;
        }
        let trailing_ids: Vec<String> = note_node.children[split_index..]
            .iter()
            .map(|c| c.id.clone())
            .collect();
        let display_mode = match &note_node.content {
            BlockContent::Note { display_mode, .. } => *display_mode,
            _ => NoteDisplayMode::Both,
        };
        let background = note_node.props.get("prop:background").cloned();
        let edgeless_props: Vec<(String, serde_json::Value)> = note_node
            .props
            .iter()
            .filter(|(k, _)| k.as_str() == "prop:edgeless" || k.starts_with("prop:edgeless."))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        let split_world_y = self
            .edgeless
            .cached_block_layout(&single.id, true)
            .and_then(|layout| layout.block(&trailing_ids[0]).map(|b| b.y))
            .map(|flow_y| single.rect.y + (NOTE_CARD_PADDING + flow_y) * single.scale)
            .unwrap_or(single.rect.y + single.rect.h * 0.5);
        let top_h = (split_world_y - single.rect.y + NOTE_CARD_PADDING * single.scale).max(80.0);
        let bot_h = (single.rect.h - (split_world_y - single.rect.y)
            + NOTE_CARD_PADDING * single.scale)
            .max(80.0);
        let top_xywh = [
            single.rect.x as f64,
            single.rect.y as f64,
            single.rect.w as f64,
            top_h as f64,
        ];
        let bot_xywh = [
            single.rect.x as f64,
            (single.rect.y + top_h + 28.0) as f64,
            single.rect.w as f64,
            bot_h as f64,
        ];
        let next_idx = next_spatial_index(&snapshot, &self.edgeless_runtime.surface_cards).ok()?;
        let cid = self.page()?.client_id();
        let new_note_id = self.edgeless.authoring.next_id("note", cid);
        let new_note_clone = new_note_id.clone();
        let old_note_id = single.id.clone();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.set_block_xywh(&old_note_id, top_xywh, now_ms)?;
                page.add_block(
                    &new_note_clone,
                    BlockSpec::Note {
                        xywh: Some(PageDocSession::format_xywh(bot_xywh)),
                    },
                    Some(&root_id),
                    Some(insert_index),
                    now_ms,
                )?;
                page.set_block_index(&new_note_clone, &next_idx, now_ms)?;
                page.set_block_prop(
                    &new_note_clone,
                    "prop:displayMode",
                    SessionValue::Any(Any::String(display_mode.as_str().into())),
                    now_ms,
                )?;
                let empty_map = HashMap::new();
                if let Some(bg) = background.as_ref() {
                    page.set_block_prop(
                        &new_note_clone,
                        "prop:background",
                        block_json_to_session_value(bg, &empty_map),
                        now_ms,
                    )?;
                }
                for (k, v) in &edgeless_props {
                    let val = if k == "prop:edgeless" {
                        block_json_to_session_value(v, &empty_map)
                    } else {
                        SessionValue::Any(json_to_any(v))
                    };
                    page.set_block_prop(&new_note_clone, k, val, now_ms)?;
                }
                for (dst_idx, child_id) in trailing_ids.iter().enumerate() {
                    page.reparent_block(
                        child_id,
                        &old_note_id,
                        &new_note_clone,
                        dst_idx as u64,
                        now_ms,
                    )?;
                }
                Ok(())
            })
            .map_err(|err| eprintln!("note slicer structural_edit: {err}"))
            .ok()
            .flatten()
        })?;
        self.did_edgeless_doc_commit(commit, cx);
        self.edgeless.authoring.hovered_note_slice = None;
        self.dismiss_edgeless_element_popovers();
        self.edgeless.authoring.selection.clear();
        self.edgeless
            .authoring
            .selection
            .insert(new_note_id.clone());
        Some(new_note_id)
    }
}
