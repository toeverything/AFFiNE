//! Edgeless canvas clipboard copy/cut (`Mod+C` / `Mod+X`) and `Alt+Drag` cloning.

use std::collections::{BTreeSet, HashMap};

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, BlockNode, PageSnapshot, RichText, SurfaceElement},
    session::{PageDocSession, PasteParent, PasteRoot, PastedBlockNode, any_to_normalized_json},
};
use serde_json::{Map, Value, json};
use ui::{ClipboardItem, Context};
use y_octo::{Any, SessionValue, TextDeltaOp, TextInsert};

use crate::PlaygroundView;

use super::{
    DragItemInitial, SpatialItemKind, SurfaceCardRegistry, find_block, find_surface_element,
    is_registered_surface_card, max_spatial_index_with, paste, paste_convert,
};

/// Cloned Edgeless items ready for [`blocksuite_playground_doc::session::PageDocSession::paste_edgeless_batch_with_parents`].
pub(super) struct EdgelessBatch {
    pub(super) elements: Vec<(String, Vec<(String, SessionValue)>)>,
    pub(super) blocks: Vec<PasteRoot>,
    pub(super) id_map: HashMap<String, String>,
}

struct SerializedEdgelessIds {
    surface_vals: Vec<Value>,
    block_vals: Vec<Value>,
    surface_block_ids: BTreeSet<String>,
    serialized_ids: BTreeSet<String>,
    plain_lines: Vec<String>,
    failed_any: bool,
}

impl PlaygroundView {
    /// Copy (or cut) selected Edgeless elements and spatial blocks (`affine:note`,
    /// `affine:frame`, `affine:edgeless-text`, built-in surface blocks, and registered
    /// `affine:surface`-direct surface cards) into the clipboard using structured snapshot
    /// metadata plus a clean plain-text summary.
    pub(crate) fn edgeless_copy_selection(&mut self, cut: bool, cx: &mut Context<Self>) -> bool {
        if self.edgeless.authoring.selection.is_empty() {
            return false;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        let ids = self.expand_selection_with_containers(&self.edgeless.authoring.selection);
        let Some(page) = self.page() else {
            return false;
        };
        let serialized =
            serialize_edgeless_ids(page, &snapshot, &ids, &self.edgeless_runtime.surface_cards);
        if cut && serialized.failed_any {
            return false;
        }
        if serialized.surface_vals.is_empty() && serialized.block_vals.is_empty() {
            return false;
        }
        let mut envelope = Map::new();
        if !serialized.surface_vals.is_empty() {
            envelope.insert(
                "blocksuite/surface".to_string(),
                Value::Array(serialized.surface_vals),
            );
        }
        if !serialized.block_vals.is_empty() {
            envelope.insert("blocks".to_string(), Value::Array(serialized.block_vals));
        }
        if !serialized.surface_block_ids.is_empty() {
            envelope.insert(
                "surfaceBlockIds".to_string(),
                Value::Array(
                    serialized
                        .surface_block_ids
                        .into_iter()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        let envelope_val = Value::Object(envelope);
        let meta = json!({
            crate::clipboard::SNAPSHOT_MIME: envelope_val,
            "blocksuite/surface": envelope_val,
        });
        let plain_summary = serialized.plain_lines.join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(
            plain_summary,
            meta,
        ));
        if cut {
            self.edgeless_delete_ids(&serialized.serialized_ids, cx);
        }
        true
    }

    /// Clone dragged items offset by `(dx, dy)` (`Alt/Option+Drag` / Duplicate) in one atomic
    /// undo step with remapped IDs, leaving originals untouched and selecting the new clones.
    pub(super) fn edgeless_clone_items_by_delta(
        &mut self,
        initial: &[DragItemInitial],
        dx: f64,
        dy: f64,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        let Some(page_id) = self.page_id.clone() else {
            return false;
        };
        let locked_ids: BTreeSet<&str> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| i.locked)
            .map(|i| i.id.as_str())
            .collect();
        let base_ids: BTreeSet<String> = initial
            .iter()
            .filter(|i| !locked_ids.contains(i.id.as_str()))
            .map(|i| i.id.clone())
            .collect();
        if base_ids.is_empty() {
            return false;
        }
        let ids = self.expand_selection_with_containers(&base_ids);
        let prev_index = max_spatial_index_with(&snapshot, &self.edgeless_runtime.surface_cards);
        let Some(batch) = self.edgeless_batch_for_ids(&snapshot, &ids, (dx, dy), prev_index) else {
            return false;
        };
        let now_ms = self.now_ms(cx) as u64;
        let new_surface_id = Some(self.fresh_block_id());
        let Some(page) = self.state.workspace.page_mut(&page_id) else {
            return false;
        };
        let Ok(commit) = page.paste_edgeless_batch_with_parents(
            batch.elements,
            new_surface_id,
            batch.blocks,
            now_ms,
        ) else {
            return false;
        };
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            let mut next_sel = BTreeSet::new();
            for old_id in &self.edgeless.authoring.selection {
                if let Some(new_id) = batch.id_map.get(old_id) {
                    next_sel.insert(new_id.clone());
                }
            }
            if !next_sel.is_empty() {
                self.edgeless.authoring.selection = next_sel;
            }
            return true;
        }
        false
    }

    /// Clone the surface elements and spatial blocks in `ids` with fresh IDs, moved by
    /// `offset`, with fractional indices after `prev_index`. Connectors, groups, frames, and
    /// mind maps that point at cloned items point at their clones.
    pub(super) fn edgeless_batch_for_ids(
        &mut self,
        snapshot: &PageSnapshot,
        ids: &BTreeSet<String>,
        (dx, dy): (f64, f64),
        prev_index: Option<String>,
    ) -> Option<EdgelessBatch> {
        let serialized = serialize_edgeless_ids(
            self.page()?,
            snapshot,
            ids,
            &self.edgeless_runtime.surface_cards,
        );
        if serialized.failed_any {
            return None;
        }
        let objects = |vals: Vec<Value>| -> Vec<Map<String, Value>> {
            vals.into_iter()
                .filter_map(|v| match v {
                    Value::Object(m) => Some(m),
                    _ => None,
                })
                .collect()
        };
        let surface_elems = objects(serialized.surface_vals);
        let note_blocks = objects(serialized.block_vals);
        if surface_elems.is_empty() && note_blocks.is_empty() {
            return None;
        }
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
        let mut preallocated_notes = Vec::with_capacity(note_blocks.len());
        let mut block_parents = Vec::with_capacity(note_blocks.len());
        for note in &note_blocks {
            let is_surface_card = note
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| serialized.surface_block_ids.contains(id));
            block_parents.push(if is_surface_card {
                PasteParent::Surface
            } else {
                PasteParent::AutoBySchema
            });
            preallocated_notes.push(paste::preallocate_block_tree(
                note,
                &mut id_map,
                &mut || self.fresh_block_id(),
            ));
        }
        let (block_indices, elem_indices) =
            paste::assign_mixed_edgeless_indices(&note_blocks, &surface_elems, prev_index)?;
        let mut blocks: Vec<PasteRoot> = Vec::with_capacity(preallocated_notes.len());
        for ((preallocated, parent), next_idx) in preallocated_notes
            .iter()
            .zip(block_parents)
            .zip(block_indices)
        {
            let mut node = paste::materialize_pasted_block_tree_with_options(
                preallocated,
                true,
                parent == PasteParent::Surface,
                dx,
                dy,
                &id_map,
            );
            paste::set_block_entry(
                &mut node.entries,
                "prop:index",
                SessionValue::Any(Any::String(next_idx)),
            );
            blocks.push(PasteRoot { node, parent });
        }
        let mut elements = Vec::with_capacity(surface_elems.len());
        for ((elem, new_id), next_idx) in surface_elems
            .iter()
            .zip(assigned_elem_ids)
            .zip(elem_indices)
        {
            let entries = paste_convert::remap_surface_element_with_offset(
                elem, &new_id, &next_idx, dx, dy, &id_map,
            );
            elements.push((new_id, entries));
        }
        Some(EdgelessBatch {
            elements,
            blocks,
            id_map,
        })
    }

    /// Copies of the block trees `ids` with every property and fresh IDs, and the map from
    /// each copied ID to its fresh ID. References between the copied blocks point at the
    /// copies.
    pub(crate) fn copied_block_trees(
        &mut self,
        ids: &[String],
    ) -> DocResult<(Vec<PastedBlockNode>, HashMap<String, String>)> {
        let page = self.page_mut()?;
        let values = ids
            .iter()
            .map(|id| page.export_block_tree(id))
            .collect::<DocResult<Vec<_>>>()?;
        let mut id_map = HashMap::new();
        let trees: Vec<_> = values
            .iter()
            .filter_map(Value::as_object)
            .map(|block| {
                paste::preallocate_block_tree(block, &mut id_map, &mut || self.fresh_block_id())
            })
            .collect();
        let copies = trees
            .iter()
            .map(|tree| {
                paste::materialize_pasted_block_tree_with_offset(tree, false, 0.0, 0.0, &id_map)
            })
            .collect();
        Ok((copies, id_map))
    }

    /// Expand a set of item IDs to include descendant members of selected Groups and Frames.
    pub(super) fn expand_selection_with_containers(
        &self,
        selected: &BTreeSet<String>,
    ) -> BTreeSet<String> {
        let mut ids = selected.clone();
        let mut changed = true;
        while changed {
            changed = false;
            for item in self.edgeless.authoring.painted_items.iter() {
                if !ids.contains(&item.id) {
                    continue;
                }
                if item.kind == SpatialItemKind::Frame {
                    for cid in &item.frame_children {
                        if ids.insert(cid.clone()) {
                            changed = true;
                        }
                    }
                }
                if item.kind == SpatialItemKind::Group {
                    for cid in &item.group_children {
                        if ids.insert(cid.clone()) {
                            changed = true;
                        }
                    }
                }
            }
        }
        ids
    }
}

fn find_registered_surface_card<'a>(
    snapshot: &'a PageSnapshot,
    id: &str,
    surface_cards: &SurfaceCardRegistry,
) -> Option<&'a BlockNode> {
    let root = snapshot.root.as_ref()?;
    for child in &root.children {
        if matches!(child.content, BlockContent::Surface { .. })
            && let Some(sub) = child.children.iter().find(|c| c.id == id)
            && is_registered_surface_card(sub, surface_cards)
        {
            return Some(sub);
        }
    }
    None
}

fn serialize_edgeless_ids(
    page: &PageDocSession,
    snapshot: &PageSnapshot,
    ids: &BTreeSet<String>,
    surface_cards: &SurfaceCardRegistry,
) -> SerializedEdgelessIds {
    let mut surface_vals = Vec::new();
    let mut block_vals = Vec::new();
    let mut surface_block_ids = BTreeSet::new();
    let mut serialized_ids = BTreeSet::new();
    let mut plain_lines = Vec::new();
    let mut failed_any = false;
    for id in ids {
        if let Some((_, el)) = find_surface_element(snapshot, id) {
            serialized_ids.insert(el.id.clone());
            if let Some(line) = surface_element_plain(el)
                && !line.is_empty()
            {
                plain_lines.push(line);
            }
            surface_vals.push(surface_element_to_json(el));
        } else if let Some(card) = find_registered_surface_card(snapshot, id, surface_cards) {
            match page.export_block_tree(&card.id) {
                Ok(tree) => {
                    serialized_ids.insert(card.id.clone());
                    surface_block_ids.insert(card.id.clone());
                    block_vals.push(tree);
                }
                Err(_) => {
                    failed_any = true;
                }
            }
        } else if let Some(node) = find_block(snapshot, id)
            && matches!(
                node.flavour.as_str(),
                "affine:note"
                    | "affine:frame"
                    | "affine:edgeless-text"
                    | "affine:image"
                    | "affine:attachment"
                    | "affine:bookmark"
                    | "affine:embed-linked-doc"
                    | "affine:embed-synced-doc"
                    | "affine:embed-youtube"
                    | "affine:embed-figma"
                    | "affine:embed-github"
                    | "affine:embed-loom"
                    | "affine:embed-iframe"
                    | "affine:embed-html"
                    | "affine:embed-web"
            )
        {
            match page.export_block_tree(&node.id) {
                Ok(tree) => {
                    serialized_ids.insert(node.id.clone());
                    collect_block_plain_lines(node, &mut plain_lines);
                    block_vals.push(tree);
                }
                Err(_) => {
                    failed_any = true;
                }
            }
        }
    }
    SerializedEdgelessIds {
        surface_vals,
        block_vals,
        surface_block_ids,
        serialized_ids,
        plain_lines,
        failed_any,
    }
}

fn surface_element_plain(el: &SurfaceElement) -> Option<String> {
    match &el.kind {
        blocksuite_playground_doc::read::SurfaceElementKind::Shape(s) => Some(s.text.plain.clone()),
        blocksuite_playground_doc::read::SurfaceElementKind::Connector(c) => {
            Some(c.text.plain.clone())
        }
        blocksuite_playground_doc::read::SurfaceElementKind::Text(t) => Some(t.text.plain.clone()),
        _ => None,
    }
}

fn collect_block_plain_lines(node: &BlockNode, out: &mut Vec<String>) {
    match &node.content {
        BlockContent::Paragraph { text, .. }
        | BlockContent::List { text, .. }
        | BlockContent::Callout { text, .. } => {
            if !text.plain.is_empty() {
                out.push(text.plain.clone());
            }
        }
        BlockContent::Frame { title, .. } => {
            if !title.plain.is_empty() {
                out.push(title.plain.clone());
            }
        }
        BlockContent::Code { text, .. } => {
            if !text.is_empty() {
                out.push(text.clone());
            }
        }
        _ => {}
    }
    for child in &node.children {
        collect_block_plain_lines(child, out);
    }
}

fn rich_text_to_delta_json(rt: &RichText) -> Value {
    let mut ops = Vec::with_capacity(rt.delta.len());
    for op in &rt.delta {
        if let TextDeltaOp::Insert {
            insert: TextInsert::Text(s),
            format,
        } = op
        {
            let mut item = Map::new();
            item.insert("insert".to_string(), Value::String(s.clone()));
            if let Some(attrs) = format
                && !attrs.is_empty()
            {
                let mut attr_map = Map::new();
                for (k, v) in attrs {
                    attr_map.insert(k.clone(), any_to_normalized_json(v));
                }
                item.insert("attributes".to_string(), Value::Object(attr_map));
            }
            ops.push(Value::Object(item));
        }
    }
    json!({ "delta": ops })
}

fn surface_element_to_json(el: &SurfaceElement) -> Value {
    let mut map: Map<String, Value> = el
        .props
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    map.insert("id".to_string(), Value::String(el.id.clone()));
    map.insert("index".to_string(), Value::String(el.index.clone()));
    // Preserve full rich-text delta (including marks and inline references) on labels.
    match &el.kind {
        blocksuite_playground_doc::read::SurfaceElementKind::Shape(s)
            if !s.text.delta.is_empty() =>
        {
            map.insert("text".to_string(), rich_text_to_delta_json(&s.text));
        }
        blocksuite_playground_doc::read::SurfaceElementKind::Connector(c)
            if !c.text.delta.is_empty() =>
        {
            map.insert("text".to_string(), rich_text_to_delta_json(&c.text));
        }
        blocksuite_playground_doc::read::SurfaceElementKind::Text(t) => {
            map.insert("text".to_string(), rich_text_to_delta_json(&t.text));
        }
        _ => {}
    }
    Value::Object(map)
}
