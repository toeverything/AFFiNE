use serde_json::{Map as JsonMap, Value as JsonValue};
use y_octo::{
    Any, PathSegment, RelativePosition, SessionCommit, SessionOriginKind, SessionReadValue,
    SessionValue, TextDeltaOp, TextInsert, TypePath, TypeTarget,
};

use crate::{
    DocError, DocResult,
    read::{DirectTopologyHint, DirectTopologyPatch},
    schema::UnknownBlock,
};

use super::{
    PageDocSession, ResolvedSelection, SelectionSnapshot, block_target, children_target,
    history_origin::{DirectHistoryOp, HistorySpliceOrigin},
};

impl PageDocSession {
    /// The key that marks an embed op in the text deltas of a block snapshot
    /// ([`Self::export_block_tree`]). A snapshot reader writes the `insert` of such an op back
    /// as one embed, also when it is a string.
    pub const EMBED_OP_KEY: &str = "$blocksuite:internal:embed$";

    /// Update `prop:size` on an existing `affine:image` or `affine:attachment` block so imported
    /// blobs persist exact byte lengths (`0.27.5` `import.ts:322`) instead of `-1`.
    pub fn set_block_size_bytes(
        &mut self,
        block_id: &str,
        size_bytes: i64,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let target = block_target(block_id);
        if self
            .session
            .get_map_value(&self.blocks_target, block_id)
            .ok()
            .flatten()
            .is_none()
        {
            return Err(DocError::BlockNotFound(block_id.to_string()));
        }
        self.advance_time(now_ms)?;
        let val = if let Ok(v) = i32::try_from(size_bytes) {
            Any::Integer(v)
        } else {
            Any::Float64((size_bytes as f64).into())
        };
        let commit =
            self.session
                .map_set(&target, "prop:size".to_string(), SessionValue::Any(val))?;
        Ok(self.record_commit(commit))
    }
    /// Capture a relative-position selection snapshot on a text property and attach
    /// it to the top undo item of this page's `blocks` undo stack.
    pub fn capture_selection_snapshot(
        &self,
        anchor_block_id: &str,
        anchor_offset: u64,
        focus_block_id: &str,
        focus_offset: u64,
    ) -> DocResult<SelectionSnapshot> {
        let anchor_target = self.editable_text_target(anchor_block_id)?;
        let focus_target = self.editable_text_target(focus_block_id)?;
        let anchor = self
            .session
            .create_relative_position(&anchor_target, anchor_offset, 0)?;
        let focus = self
            .session
            .create_relative_position(&focus_target, focus_offset, 0)?;
        Ok(SelectionSnapshot {
            anchor_block_id: anchor_block_id.to_string(),
            anchor,
            focus_block_id: focus_block_id.to_string(),
            focus,
        })
    }

    /// Read only the edited Y.Text delta and plain text without exporting JSON.
    pub fn read_editable_rich_text(&self, id: &str) -> DocResult<crate::read::RichText> {
        let target = self.editable_text_target(id)?;
        let delta = self.session.read_text_delta(&target)?;
        let mut plain = String::new();
        for op in &delta {
            if let TextDeltaOp::Insert {
                insert: TextInsert::Text(text),
                ..
            } = op
            {
                plain.push_str(text);
            }
        }
        Ok(crate::read::RichText { plain, delta })
    }

    /// Read only the edited Y.Text for incremental layout, together with its snapshot property.
    pub fn read_editable_text(&self, id: &str) -> DocResult<(crate::read::RichText, JsonValue)> {
        let rich = self.read_editable_rich_text(id)?;
        let value = Self::export_delta_ops_to_json(&rich.delta, false);
        Ok((rich, value))
    }

    pub(super) fn editable_text_key_and_target(
        &self,
        block_id: &str,
    ) -> DocResult<(&'static str, TypeTarget)> {
        let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let title = matches!(self.session.get_map_value(&block, "sys:flavour")?,
            Some(SessionReadValue::Any(Any::String(name))) if name == "affine:page");
        let key = if title { "prop:title" } else { "prop:text" };
        match self.session.get_map_value(&block, key)? {
            Some(SessionReadValue::Text(identity)) => Ok((key, TypeTarget::Identity(identity))),
            _ => Err(DocError::InvalidState(format!("missing {block_id}.{key}"))),
        }
    }

    pub(super) fn editable_text_target(&self, block_id: &str) -> DocResult<TypeTarget> {
        Ok(self.editable_text_key_and_target(block_id)?.1)
    }

    pub fn resolve_selection_snapshot(
        &self,
        snapshot: &SelectionSnapshot,
    ) -> DocResult<Option<ResolvedSelection>> {
        let resolve = |id: &str, position: &RelativePosition| {
            let absolute = self.session.resolve_relative_position(position, true)?;
            let target = self.editable_text_target(id).ok()?;
            (target == TypeTarget::Identity(absolute.r#type))
                .then(|| (id.to_owned(), absolute.index))
        };
        Ok(resolve(&snapshot.anchor_block_id, &snapshot.anchor)
            .zip(resolve(&snapshot.focus_block_id, &snapshot.focus))
            .map(|(anchor, focus)| ResolvedSelection { anchor, focus }))
    }

    /// Encode a V1 update that replaces every block of this document with the blocks of
    /// `seed_update_v1`, the complete state of the same document written by another replica.
    /// A host that already wrote its own initial blocks applies the result to keep the blocks
    /// of the seed only. Blocks with an ID that the seed also uses stay. `client_id` writes
    /// the deletions and must be new to this document.
    pub fn replace_blocks_update_v1(
        &self,
        seed_update_v1: &[u8],
        client_id: u64,
    ) -> DocResult<Vec<u8>> {
        let block_ids = |page: &PageDocSession| -> DocResult<Vec<String>> {
            Ok(page
                .session
                .read_map(&page.blocks_target)?
                .into_iter()
                .map(|(id, _)| id)
                .collect())
        };
        let mut seed = PageDocSession::new(self.guid(), client_id)?;
        seed.apply_remote_update_v1(seed_update_v1)?;
        let seed_ids = block_ids(&seed)?;
        let mut replica = PageDocSession::new(self.guid(), client_id)?;
        replica.apply_remote_update_v1(&self.encode_update_v1()?)?;
        let blocks = replica.blocks_target.clone();
        for id in block_ids(&replica)? {
            if !seed_ids.contains(&id) {
                replica.session.map_remove(&blocks, &id)?;
            }
        }
        replica.apply_remote_update_v1(seed_update_v1)?;
        replica.encode_diff_v1(&self.encode_state_vector_v1()?)
    }

    pub fn set_undo_selection_snapshot(&self, snapshot: SelectionSnapshot) -> DocResult<bool> {
        Ok(self.session.set_stack_selection_meta(
            self.undo_stack_id,
            y_octo::UndoStack::Undo,
            snapshot,
        )?)
    }

    pub fn undo(&mut self) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.run_history_step(false)
    }

    pub fn redo(&mut self) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.run_history_step(true)
    }

    fn classify_history_topology_patch(
        &self,
        commit: &SessionCommit<SelectionSnapshot>,
        origin: &HistorySpliceOrigin,
        redo: bool,
    ) -> Option<DirectTopologyPatch> {
        let expected_kind = match commit.origin_kind {
            SessionOriginKind::Undo { .. } => !redo,
            SessionOriginKind::Redo { .. } => redo,
            _ => false,
        };
        if !expected_kind
            || !commit.subdocs_added.is_empty()
            || !commit.subdocs_removed.is_empty()
            || commit.changed.is_empty()
        {
            return None;
        }
        let (origin_transient_id, origin_parent_id, survivor_id, expected_op) = match origin {
            HistorySpliceOrigin::SplitMerge {
                transient_id,
                parent_id,
                survivor_id,
                expected_op,
            } => (transient_id, parent_id, survivor_id, *expected_op),
            HistorySpliceOrigin::Reorder {
                parent_id,
                block_id,
                before_slot,
                after_slot,
            } => {
                let (old_slot, new_slot) = if redo {
                    (*before_slot, *after_slot)
                } else {
                    (*after_slot, *before_slot)
                };
                return self
                    .snapshot_cache
                    .borrow()
                    .matches_history_reorder(
                        self,
                        commit,
                        parent_id,
                        block_id,
                        (old_slot, new_slot),
                    )
                    .then(|| DirectTopologyPatch::Reorder {
                        parent_id: parent_id.clone(),
                        old_slot,
                        new_slot,
                    });
            }
            HistorySpliceOrigin::BatchInsert { .. } | HistorySpliceOrigin::BatchDelete { .. } => {
                return origin.classify_batch(&self.snapshot_cache.borrow(), self, commit, redo);
            }
        };
        let mut transient_id: Option<&str> = None;
        let mut parent_id: Option<&str> = None;
        let mut text_id: Option<&str> = None;
        for change in &commit.changed {
            let path = change.path.as_ref().filter(|p| p.root == "blocks")?;
            match path.segments.as_slice() {
                [] => {
                    let [key] = change.keys.as_slice() else {
                        return None;
                    };
                    if transient_id.replace(key.as_str()).is_some() {
                        return None;
                    }
                }
                [PathSegment::Key(id), PathSegment::Key(field)]
                    if field == "sys:children" && change.keys.is_empty() =>
                {
                    if parent_id.replace(id.as_str()).is_some() {
                        return None;
                    }
                }
                [PathSegment::Key(id), PathSegment::Key(field)]
                    if field == "prop:text" && change.keys.is_empty() =>
                {
                    if text_id.replace(id.as_str()).is_some() {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        let (Some(transient_id), Some(parent_id)) = (transient_id, parent_id) else {
            return None;
        };
        if origin_transient_id != transient_id
            || origin_parent_id != parent_id
            || text_id.is_some_and(|id| id != survivor_id)
            || transient_id == parent_id
            || survivor_id == parent_id
            || transient_id == survivor_id
        {
            return None;
        }
        let cache = self.snapshot_cache.borrow();
        let (old_children, slot) = cache.history_splice_parent_context(parent_id, survivor_id)?;
        let old_len = old_children.len();
        let transient_val = self
            .session
            .get_map_value(&self.blocks_target, transient_id)
            .ok()?;
        let Some(SessionReadValue::Array(arr_id)) = self
            .session
            .get_map_value(&block_target(parent_id), "sys:children")
            .ok()?
        else {
            return None;
        };
        let arr_target = TypeTarget::Identity(arr_id);
        let read_at = |idx: usize| -> Option<Option<String>> {
            match self.session.read_array_at(&arr_target, idx as u64).ok()? {
                None => Some(None),
                Some(SessionReadValue::Any(Any::String(s))) => Some(Some(s)),
                Some(_) => None,
            }
        };
        match (transient_val, expected_op) {
            (None, DirectHistoryOp::Merge) => {
                if old_len < 2
                    || old_children.get(slot + 1).map(String::as_str) != Some(transient_id)
                    || !cache.leaf_is_childless(transient_id)
                {
                    return None;
                }
                if read_at(old_len - 2)?.is_none()
                    || read_at(old_len - 1)?.is_some()
                    || read_at(slot)?.as_deref() != Some(survivor_id.as_str())
                {
                    return None;
                }
                if let Some(after) = old_children.get(slot + 2)
                    && read_at(slot + 1)?.as_deref() != Some(after.as_str())
                {
                    return None;
                }
                Some(DirectTopologyPatch::Merge {
                    target_id: survivor_id.clone(),
                    source_parent_id: parent_id.to_owned(),
                    source_slot: slot + 1,
                    source_id: transient_id.to_owned(),
                })
            }
            (Some(SessionReadValue::Map(_)), DirectHistoryOp::Split) => {
                if cache.contains_leaf(transient_id) {
                    return None;
                }
                if self
                    .session
                    .read_array_at(&children_target(transient_id), 0)
                    .ok()?
                    .is_some()
                {
                    return None;
                }
                if read_at(old_len)?.is_none()
                    || read_at(old_len + 1)?.is_some()
                    || read_at(slot)?.as_deref() != Some(survivor_id.as_str())
                    || read_at(slot + 1)?.as_deref() != Some(transient_id)
                {
                    return None;
                }
                if let Some(after) = old_children.get(slot + 1)
                    && read_at(slot + 2)?.as_deref() != Some(after.as_str())
                {
                    return None;
                }
                Some(DirectTopologyPatch::Split {
                    parent_id: parent_id.to_owned(),
                    slot,
                    edited_id: survivor_id.clone(),
                    new_id: transient_id.to_owned(),
                })
            }
            _ => None,
        }
    }

    fn run_history_step(
        &mut self,
        redo: bool,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.last_history_topology_patch = None;
        let raw_was_dirty = self.registration_order.borrow().raw_mutation;
        self.sync_raw_registration();
        let res = self.close_history_group().and_then(|()| {
            let step = if redo {
                self.session.redo_stack(self.undo_stack_id)
            } else {
                self.session.undo_stack(self.undo_stack_id)
            };
            step.map_err(Into::into)
        });
        let res = match res {
            Ok(commit) => commit,
            Err(err) => {
                *self.validation_shadow.get_mut() = None;
                self.last_text_deletion = None;
                if self.session.tx_depth() == 0 {
                    self.registration_order.get_mut().raw_mutation = true;
                    self.invalidate_after_inner_mut();
                }
                return Err(err);
            }
        };
        let consumed_origin = if res.is_some() {
            self.history_splice_origins
                .borrow_mut()
                .pop_for_history(redo)
        } else {
            None
        };
        let matched_patch = if !raw_was_dirty
            && let (Some(commit), Some(origin)) = (res.as_ref(), consumed_origin.as_ref())
        {
            self.classify_history_topology_patch(commit, origin, redo)
        } else {
            None
        };
        if let Some(patch) = matched_patch.as_ref() {
            let hint = match (patch, consumed_origin.as_ref()) {
                (
                    DirectTopologyPatch::Reorder {
                        parent_id,
                        old_slot,
                        new_slot,
                    },
                    Some(HistorySpliceOrigin::Reorder { block_id, .. }),
                ) => DirectTopologyHint::Reparent {
                    old_parent_id: parent_id.clone(),
                    new_parent_id: parent_id.clone(),
                    moved_id: block_id.clone(),
                    old_slot: *old_slot,
                    new_slot: *new_slot,
                },
                (
                    DirectTopologyPatch::DeleteRange {
                        parent_id,
                        edited_id,
                        removed_ids,
                        edited_after,
                        ..
                    },
                    _,
                ) => DirectTopologyHint::DeleteRange {
                    parent_id: parent_id.clone(),
                    edited_id: edited_id.clone(),
                    removed_ids: removed_ids.clone(),
                    edited_after: *edited_after,
                },
                (
                    DirectTopologyPatch::InsertBatch {
                        parent_id,
                        anchor_id,
                        inserted_ids,
                        anchor_changed,
                        before,
                        ..
                    },
                    _,
                ) => DirectTopologyHint::InsertBatch {
                    parent_id: parent_id.clone(),
                    anchor_id: anchor_id.clone(),
                    inserted_ids: inserted_ids.clone(),
                    anchor_changed: *anchor_changed,
                    before: *before,
                },
                _ => DirectTopologyHint::History(patch.clone()),
            };
            self.snapshot_cache.get_mut().arm_direct_topology_hint(hint);
            self.in_direct_topology_commit.set(true);
        }
        let commit = self.record_commit(res);
        self.in_direct_topology_commit.set(false);
        self.snapshot_cache.get_mut().clear_direct_topology_hint();
        self.refresh_surfaces_after_history(commit.as_slice(), raw_was_dirty);
        if let (Some(patch), Some(mut origin)) = (matched_patch, consumed_origin) {
            if self.snapshot_cache.get_mut().has_pending_topology_patch() {
                self.apply_topology_patch_to_clean_topology(&patch);
                self.last_history_topology_patch = Some(patch);
                if let HistorySpliceOrigin::SplitMerge { expected_op, .. } = &mut origin {
                    *expected_op = expected_op.inverse();
                }
                self.history_splice_origins
                    .borrow_mut()
                    .push_after_history(redo, origin);
            } else {
                self.last_history_topology_patch = None;
                self.clean_topology.take();
                self.history_splice_origins.borrow_mut().clear();
            }
        } else if commit.is_some() {
            self.history_splice_origins.borrow_mut().clear();
        }
        Ok(commit)
    }

    pub fn can_undo(&self) -> bool {
        self.session.can_undo_stack(self.undo_stack_id)
    }

    pub fn can_redo(&self) -> bool {
        self.session.can_redo_stack(self.undo_stack_id)
    }

    pub fn stop_capturing(&mut self) -> DocResult {
        // An open history group ends at the next tracked edit, undo, redo, or raw write.
        if self.open_history_group.is_some() {
            return Ok(());
        }
        Ok(self.session.stop_capturing_stack(self.undo_stack_id)?)
    }

    /// Read a block as a lossless [`UnknownBlock`] descriptor without mutating its Y.Map.
    pub fn read_unknown_block(&self, block_id: &str) -> DocResult<UnknownBlock> {
        let block_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let entries = self
            .session
            .read_map(&block_target)
            .map_err(|_| DocError::BlockNotFound(block_id.to_string()))?;

        let mut id = block_id.to_string();
        let mut flavour = String::new();
        let mut version = None;
        let mut children = Vec::new();
        let mut prop_keys = Vec::new();

        for (k, v) in entries {
            match k.as_str() {
                "sys:id" => {
                    if let SessionReadValue::Any(Any::String(s)) = v {
                        id = s;
                    }
                }
                "sys:flavour" => {
                    if let SessionReadValue::Any(Any::String(s)) = v {
                        flavour = s;
                    }
                }
                "sys:version" => {
                    if let SessionReadValue::Any(Any::Integer(n)) = v {
                        version = Some(i64::from(n));
                    } else if let SessionReadValue::Any(Any::Float64(f)) = v {
                        version = Some(f.0 as i64);
                    }
                }
                "sys:children" => {
                    if let SessionReadValue::Array(arr_id) = v {
                        let arr = self.session.read_array(&TypeTarget::Identity(arr_id))?;
                        for item in arr {
                            if let SessionReadValue::Any(Any::String(s)) = item {
                                children.push(s);
                            }
                        }
                    }
                }
                key if key.starts_with("prop:") => {
                    prop_keys.push(key.to_string());
                }
                _ => {}
            }
        }
        crate::wasm_sort::sort(&mut prop_keys);

        Ok(UnknownBlock {
            id,
            flavour,
            version,
            children,
            prop_keys,
        })
    }

    /// Export a normalized JSON representation matching BlockSuite's snapshot structure
    /// for L0 oracle convergence assertions.
    pub fn export_doc_json(&self) -> DocResult<JsonValue> {
        let blocks = self.session.read_map(&self.blocks_target)?;
        let mut out_blocks = JsonMap::new();
        for (block_id, val) in blocks {
            if let SessionReadValue::Map(map_id) = val {
                out_blocks.insert(
                    block_id,
                    self.export_y_value(&SessionReadValue::Map(map_id))?,
                );
            }
        }
        let mut root = JsonMap::new();
        root.insert(
            "guid".to_string(),
            JsonValue::String(self.guid().to_string()),
        );
        root.insert("blocks".to_string(), JsonValue::Object(out_blocks));
        Ok(JsonValue::Object(root))
    }

    pub fn export_slice_props(&self, id: &str) -> DocResult<JsonMap<String, JsonValue>> {
        self.session
            .read_map(&block_target(id))?
            .into_iter()
            .filter(|(key, _)| key.starts_with("prop:"))
            .map(|(key, value)| Ok((key, self.export_snapshot_value(&value)?)))
            .collect()
    }

    /// The BlockSuite snapshot of block `id` and its subtree (`id`, `flavour`, `version`,
    /// `props`, `children`). Every property is kept, with shared text types as deltas that
    /// keep their marks and embeds.
    pub fn export_block_tree(&self, id: &str) -> DocResult<JsonValue> {
        let mut flavour = JsonValue::Null;
        let mut version = JsonValue::Null;
        let mut props = JsonMap::new();
        let mut children = Vec::new();
        for (key, value) in self.session.read_map(&block_target(id))? {
            match key.as_str() {
                "sys:flavour" => flavour = self.export_y_value(&value)?,
                "sys:version" => version = self.export_y_value(&value)?,
                "sys:children" => {
                    if let JsonValue::Array(ids) = self.export_y_value(&value)? {
                        for child in ids.iter().filter_map(JsonValue::as_str) {
                            children.push(self.export_block_tree(child)?);
                        }
                    }
                }
                _ => {
                    if let Some(name) = key.strip_prefix("prop:") {
                        props.insert(name.to_owned(), self.export_snapshot_value(&value)?);
                    }
                }
            }
        }
        Ok(serde_json::json!({
            "id": id,
            "flavour": flavour,
            "version": version,
            "props": props,
            "children": children,
        }))
    }

    fn export_snapshot_value(&self, value: &SessionReadValue) -> DocResult<JsonValue> {
        match value {
            SessionReadValue::Map(id) => {
                let entries = self.session.read_map(&TypeTarget::Identity(id.clone()))?;
                Ok(JsonValue::Object(
                    entries
                        .into_iter()
                        .map(|(k, v)| Ok((k, self.export_snapshot_value(&v)?)))
                        .collect::<DocResult<_>>()?,
                ))
            }
            SessionReadValue::Array(id) => {
                let items = self.session.read_array(&TypeTarget::Identity(id.clone()))?;
                Ok(JsonValue::Array(
                    items
                        .iter()
                        .map(|v| self.export_snapshot_value(v))
                        .collect::<DocResult<_>>()?,
                ))
            }
            SessionReadValue::Text(id) => Ok(serde_json::json!({
                "$blocksuite:internal:text$": true,
                "delta": self.export_text_delta(&TypeTarget::Identity(id.clone()), true)?,
            })),
            _ => self.export_y_value(value),
        }
    }

    pub(crate) fn export_y_value(&self, value: &SessionReadValue) -> DocResult<JsonValue> {
        match value {
            SessionReadValue::Any(any) => Ok(any_to_normalized_json(any)),
            SessionReadValue::Map(id) => {
                let entries = self.session.read_map(&TypeTarget::Identity(id.clone()))?;
                let mut map = JsonMap::new();
                for (k, v) in entries {
                    map.insert(k, self.export_y_value(&v)?);
                }
                Ok(JsonValue::Object(map))
            }
            SessionReadValue::Array(id) => {
                let items = self.session.read_array(&TypeTarget::Identity(id.clone()))?;
                let mut arr = Vec::with_capacity(items.len());
                for item in items {
                    arr.push(self.export_y_value(&item)?);
                }
                Ok(JsonValue::Array(arr))
            }
            SessionReadValue::Text(id) => {
                self.export_text_delta(&TypeTarget::Identity(id.clone()), false)
            }
            SessionReadValue::Doc { guid, .. } => Ok(JsonValue::String(guid.clone())),
            SessionReadValue::XmlElement { identity, .. }
            | SessionReadValue::XmlFragment(identity)
            | SessionReadValue::XmlText(identity) => {
                let s = self
                    .session
                    .xml_to_string(&TypeTarget::Identity(identity.clone()))?;
                Ok(JsonValue::String(s))
            }
            SessionReadValue::XmlHook { name, .. } => Ok(JsonValue::String(name.clone())),
        }
    }

    /// The Yjs delta of the text `target` as JSON. Adjacent text inserts with equal
    /// attributes merge, like Yjs `toDelta()`. Each embedded value is an op of its own. With
    /// `mark_embeds`, each embed op also carries [`Self::EMBED_OP_KEY`], so that a reader can
    /// tell a string payload from text. Yjs ignores the key.
    fn export_text_delta(&self, target: &TypeTarget, mark_embeds: bool) -> DocResult<JsonValue> {
        Ok(Self::export_delta_ops_to_json(
            &self.session.read_text_delta(target)?,
            mark_embeds,
        ))
    }

    /// Convert raw `y_octo` text delta ops into Yjs `toDelta()` JSON without re-reading the CRDT.
    pub(crate) fn export_delta_ops_to_json(ops: &[TextDeltaOp], mark_embeds: bool) -> JsonValue {
        let mut out: Vec<JsonValue> = Vec::new();
        let mut last_is_text = false;
        for op in ops {
            let TextDeltaOp::Insert { insert, format } = op else {
                continue;
            };
            let attributes = format.as_ref().filter(|a| !a.is_empty()).map(|attrs| {
                JsonValue::Object(
                    attrs
                        .iter()
                        .map(|(k, v)| (k.clone(), any_to_normalized_json(v)))
                        .collect(),
                )
            });
            let make_op = |insert: JsonValue, embed: bool| {
                let mut obj = JsonMap::new();
                obj.insert("insert".to_owned(), insert);
                if let Some(attributes) = &attributes {
                    obj.insert("attributes".to_owned(), attributes.clone());
                }
                if embed && mark_embeds {
                    obj.insert(Self::EMBED_OP_KEY.to_owned(), JsonValue::Bool(true));
                }
                JsonValue::Object(obj)
            };
            match insert {
                TextInsert::Text(text) => {
                    if last_is_text
                        && let Some(JsonValue::Object(prev)) = out.last_mut()
                        && prev.get("attributes") == attributes.as_ref()
                        && let Some(JsonValue::String(prev_text)) = prev.get_mut("insert")
                    {
                        prev_text.push_str(text);
                        continue;
                    }
                    out.push(make_op(JsonValue::String(text.clone()), false));
                    last_is_text = true;
                }
                TextInsert::Embed(values) => {
                    out.extend(
                        values
                            .iter()
                            .map(|value| make_op(any_to_normalized_json(value), true)),
                    );
                    last_is_text = false;
                }
            }
        }
        JsonValue::Array(out)
    }
}

/// Normalize `y_octo::Any` to canonical `serde_json::Value` (integral floats become integers,
/// map keys sorted).
pub fn any_to_normalized_json(any: &Any) -> JsonValue {
    match any {
        Any::Null | Any::Undefined => JsonValue::Null,
        Any::True => JsonValue::Bool(true),
        Any::False => JsonValue::Bool(false),
        Any::Integer(i) => JsonValue::Number((*i).into()),
        Any::BigInt64(i) => JsonValue::Number((*i).into()),
        Any::Float32(f) => float_to_json(f64::from(f.0)),
        Any::Float64(f) => float_to_json(f.0),
        Any::String(s) => JsonValue::String(s.clone()),
        Any::Binary(b) => {
            JsonValue::Array(b.iter().map(|&x| JsonValue::Number(x.into())).collect())
        }
        Any::Array(items) => JsonValue::Array(items.iter().map(any_to_normalized_json).collect()),
        Any::Object(map) => {
            let mut sorted: Vec<(&String, &Any)> = map.iter().collect();
            crate::wasm_sort::sort_by_key(&mut sorted, |(a, _)| *a);
            let mut obj = JsonMap::new();
            for (k, v) in sorted {
                obj.insert(k.clone(), any_to_normalized_json(v));
            }
            JsonValue::Object(obj)
        }
    }
}

fn float_to_json(f: f64) -> JsonValue {
    if f.is_finite() && f.fract() == 0.0 && f >= (i64::MIN as f64) && f <= (i64::MAX as f64) {
        JsonValue::Number((f as i64).into())
    } else {
        serde_json::Number::from_f64(f).map_or(JsonValue::Null, JsonValue::Number)
    }
}
