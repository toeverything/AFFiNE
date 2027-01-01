//! Frame deletion cascade and key-level incremental `prop:childElementIds` CRDT updates.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use y_octo::{
    Any, SessionReadValue, SessionTxOrigin, SessionValue, StateVector, TypeIdentity, TypePath,
    TypeTarget,
};

mod delete;

pub(super) use super::{ChildGraph, PageCommit, PageDocSession};
use crate::{DocError, DocResult};

impl PageDocSession {
    /// Write the layout position only while the shape still has its original wire value.
    pub fn materialize_shape_position(
        &mut self,
        surface: &str,
        id: &str,
        original: Option<&serde_json::Value>,
        xywh: [f64; 4],
        now_ms: u64,
    ) -> DocResult<()> {
        let target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface)
                .key("prop:elements")
                .key("value")
                .key(id),
        );
        if !matches!(self.session.get_map_value(&target, "type"), Ok(Some(SessionReadValue::Any(Any::String(kind)))) if kind == "shape")
        {
            return Ok(());
        }
        let live = self
            .session
            .get_map_value(&target, "xywh")?
            .as_ref()
            .map(|value| self.export_y_value(value))
            .transpose()?;
        if live.as_ref() == original {
            let formatted = Self::try_format_xywh(xywh)?;
            self.set_surface_element_field(
                surface,
                id,
                "xywh",
                SessionValue::Any(Any::String(formatted)),
                now_ms,
            )?;
        }
        Ok(())
    }

    /// Delete across paragraphs and retain the surviving paragraph as the undo capture owner.
    pub fn delete_spatial_text_range(
        &mut self,
        frame: &str,
        start: (&str, u64),
        end: (&str, u64),
        intermediate: &[String],
        survivors: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let children = self.unique_children(frame)?;
        self.join_paragraphs_with_capture(start.0, Some(&children), now_ms, |page, time| {
            page.delete_cross_block_range(start, end, intermediate, survivors, time)?;
            Ok(())
        })
    }

    pub(super) fn join_paragraphs_with_capture<S: AsRef<str>>(
        &mut self,
        owner: &str,
        frame_children: Option<&[S]>,
        now_ms: u64,
        apply: impl FnOnce(&mut Self, u64) -> DocResult + Clone,
    ) -> DocResult<PageCommit> {
        let capture =
            frame_children.and_then(|ids| self.deletion_capture_for(ids.iter().map(AsRef::as_ref)));
        let time = capture.unwrap_or(now_ms);
        let commit =
            self.compound_edit(time, capture.is_none(), frame_children.is_none(), |page| {
                apply(page, time)
            })?;
        if frame_children.is_some() && commit.is_some() {
            self.last_text_deletion = Some((owner.to_owned(), time));
        }
        Ok(commit)
    }

    /// Return the capture time if this frame owns the latest local undoable edit.
    pub fn text_deletion_time(&self, frame: &crate::read::BlockNode) -> Option<u64> {
        self.deletion_capture_for(frame.children.iter().map(|child| child.id.as_str()))
    }

    fn deletion_capture_for<'a>(&self, mut children: impl Iterator<Item = &'a str>) -> Option<u64> {
        let (owner, time) = self.last_text_deletion.as_ref()?;
        children.any(|child| child == owner).then_some(*time)
    }

    /// Remove an empty frame in the same undo item as its last local deletion.
    pub fn remove_empty_edgeless_text(&mut self, id: &str, now_ms: u64) -> DocResult<PageCommit> {
        let Some(SessionReadValue::Map(block)) =
            self.session.get_map_value(&self.blocks_target, id)?
        else {
            return Ok(None);
        };
        let flavour = self
            .session
            .get_map_value(&TypeTarget::Identity(block), "sys:flavour")?;
        if !matches!(flavour, Some(SessionReadValue::Any(Any::String(name))) if name == "affine:edgeless-text")
        {
            self.last_text_deletion = None;
            return Ok(None);
        }
        let children = self.unique_children(id)?;
        let last = self.deletion_capture_for(children.iter().map(String::as_str));
        self.last_text_deletion = None;
        for child in children {
            let Some(SessionReadValue::Map(block)) =
                self.session.get_map_value(&self.blocks_target, &child)?
            else {
                continue;
            };
            let target = TypeTarget::Identity(block);
            let flavour = self.session.get_map_value(&target, "sys:flavour")?;
            if !matches!(flavour, Some(SessionReadValue::Any(Any::String(name))) if name == "affine:paragraph")
            {
                return Ok(None);
            }
            let empty = match self.session.get_map_value(&target, "prop:text")? {
                Some(SessionReadValue::Text(text)) => crate::read::coalesce_delta(
                    self.session.read_text_delta(&TypeTarget::Identity(text))?,
                )
                .is_empty(),
                Some(SessionReadValue::Any(Any::String(text))) => text.is_empty(),
                _ => true,
            };
            if !empty {
                return Ok(None);
            }
            for id in self.unique_children(&child)? {
                if matches!(
                    self.session.get_map_value(&self.blocks_target, &id)?,
                    Some(SessionReadValue::Map(_))
                ) {
                    return Ok(None);
                }
            }
        }
        let time = last.unwrap_or(now_ms);
        self.compound_edit(time, last.is_none(), true, |page| {
            page.delete_blocks_and_elements_with_connectors(&[id], &[], time)?;
            Ok(())
        })
    }

    pub(super) fn record_text_change(
        &mut self,
        commit: PageCommit,
        block: &str,
        key: &str,
        deleted: bool,
        time: u64,
    ) -> PageCommit {
        let commit = self.record_commit(commit);
        if deleted && commit.is_some() && key == "prop:text" {
            self.last_text_deletion = Some((block.to_owned(), time));
        }
        commit
    }

    pub(super) fn apply_frame_child_element_ids_delta(
        &mut self,
        frame_id: &str,
        add_ids: &[String],
        remove_ids: &[String],
    ) -> DocResult<()> {
        if add_ids.is_empty() && remove_ids.is_empty() {
            return Ok(());
        }
        let block = TypeTarget::Path(TypePath::root("blocks").key(frame_id));
        match self.session.get_map_value(&block, "prop:childElementIds")? {
            Some(SessionReadValue::Map(map_id)) => {
                let target = TypeTarget::Identity(map_id);
                for id in remove_ids {
                    let _ = self.session.map_remove(&target, id);
                }
                for id in add_ids {
                    self.session
                        .map_set(&target, id.clone(), SessionValue::Any(Any::True))?;
                }
            }
            Some(SessionReadValue::Any(Any::Object(obj))) => {
                let mut entries: Vec<(String, SessionValue)> = obj
                    .into_iter()
                    .filter(|(k, v)| *v == Any::True && !remove_ids.iter().any(|r| r == k))
                    .map(|(k, _)| (k, SessionValue::Any(Any::True)))
                    .collect();
                for id in add_ids {
                    if !entries.iter().any(|(k, _)| k == id) {
                        entries.push((id.clone(), SessionValue::Any(Any::True)));
                    }
                }
                self.session.map_set(
                    &block,
                    "prop:childElementIds".into(),
                    SessionValue::Map(entries),
                )?;
            }
            _ if !add_ids.is_empty() => {
                let entries = add_ids
                    .iter()
                    .map(|id| (id.clone(), SessionValue::Any(Any::True)))
                    .collect();
                self.session.map_set(
                    &block,
                    "prop:childElementIds".into(),
                    SessionValue::Map(entries),
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Incrementally insert/remove keys in an `affine:frame`'s `prop:childElementIds` `Y.Map`
    /// without replacing the map, preserving concurrent multi-replica additions.
    pub fn update_frame_child_element_ids(
        &mut self,
        frame_id: &str,
        add_ids: &[String],
        remove_ids: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let frame_id = frame_id.to_string();
        let add_ids = add_ids.to_vec();
        let remove_ids = remove_ids.to_vec();
        self.structural_edit(now_ms, move |page| {
            page.apply_frame_child_element_ids_delta(&frame_id, &add_ids, &remove_ids)
        })
    }

    /// Replace `prop:childElementIds` on an `affine:frame` block.
    pub fn set_frame_child_element_ids(
        &mut self,
        frame_id: &str,
        child_ids: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let entries = child_ids
            .iter()
            .map(|id| (id.clone(), SessionValue::Any(Any::True)))
            .collect();
        self.set_block_prop(
            frame_id,
            "prop:childElementIds",
            SessionValue::Map(entries),
            now_ms,
        )
    }

    /// Incrementally add or remove child IDs in a `Group` surface element's `children` `Y.Map`
    /// without replacing the map, preserving concurrent peer updates.
    pub fn update_group_children_delta(
        &mut self,
        surface_block_id: &str,
        group_id: &str,
        add_ids: &[String],
        remove_ids: &[String],
        now_ms: u64,
    ) -> DocResult<()> {
        if add_ids.is_empty() && remove_ids.is_empty() {
            return Ok(());
        }
        self.advance_time(now_ms)?;
        let group_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value")
                .key(group_id),
        );
        match self.session.get_map_value(&group_target, "children")? {
            Some(SessionReadValue::Map(map_id)) => {
                let target = TypeTarget::Identity(map_id);
                for id in remove_ids {
                    let _ = self.session.map_remove(&target, id);
                }
                for id in add_ids {
                    self.session
                        .map_set(&target, id.clone(), SessionValue::Any(Any::True))?;
                }
            }
            Some(SessionReadValue::Any(Any::Object(obj))) => {
                let mut entries: Vec<(String, SessionValue)> = obj
                    .into_iter()
                    .filter(|(k, v)| *v == Any::True && !remove_ids.iter().any(|r| r == k))
                    .map(|(k, _)| (k, SessionValue::Any(Any::True)))
                    .collect();
                for id in add_ids {
                    if !entries.iter().any(|(k, _)| k == id) {
                        entries.push((id.clone(), SessionValue::Any(Any::True)));
                    }
                }
                self.session.map_set(
                    &group_target,
                    "children".into(),
                    SessionValue::Map(entries),
                )?;
            }
            _ if !add_ids.is_empty() => {
                let entries = add_ids
                    .iter()
                    .map(|id| (id.clone(), SessionValue::Any(Any::True)))
                    .collect();
                self.session.map_set(
                    &group_target,
                    "children".into(),
                    SessionValue::Map(entries),
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Update `prop:xywh` on a spatial block (`affine:note`, `affine:frame`, `affine:edgeless-text`,
    /// or canvas media/embed blocks).
    pub fn set_block_xywh(
        &mut self,
        block_id: &str,
        xywh: [f64; 4],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let formatted = Self::try_format_xywh(xywh)?;
        self.set_block_prop(
            block_id,
            "prop:xywh",
            SessionValue::Any(Any::String(formatted)),
            now_ms,
        )
    }

    /// Update `prop:xywh` on a spatial block as an independent undo step without cloning a
    /// validation shadow document.
    pub fn set_block_xywh_undo_step(
        &mut self,
        block_id: &str,
        xywh: [f64; 4],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let formatted = Self::try_format_xywh(xywh)?;
        self.single_map_set_undo_step(
            None,
            block_id,
            &super::block_target(block_id),
            "prop:xywh".to_string(),
            SessionValue::Any(Any::String(formatted)),
            now_ms,
        )
    }

    /// Update `prop:xywh` on spatial blocks and `xywh` on surface elements as one tracked undo
    /// step without cloning a validation shadow document when capacity and live targets are
    /// proven valid before the transaction opens.
    ///
    /// Each entry is `(surface_id, item_id, xywh)`: `None` writes `blocks.<item_id>.prop:xywh`,
    /// and `Some(surface_id)` writes `blocks.<surface_id>.prop:elements.value.<item_id>.xywh`.
    pub fn set_spatial_xywh_batch_undo_step(
        &mut self,
        writes: &[(Option<&str>, &str, [f64; 4])],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.set_spatial_xywh_batch_undo_step_with_limit(writes, now_ms, u32::MAX as u64)
    }

    fn set_spatial_xywh_batch_undo_step_with_limit(
        &mut self,
        writes: &[(Option<&str>, &str, [f64; 4])],
        now_ms: u64,
        item_limit: u64,
    ) -> DocResult<PageCommit> {
        if writes.is_empty() {
            return Ok(None);
        }
        let mut seen_keys = BTreeSet::new();
        let mut formatted_writes = Vec::with_capacity(writes.len());
        for &(surface_id, item_id, xywh) in writes {
            formatted_writes.push(Self::try_format_xywh(xywh)?);
            if !seen_keys.insert((surface_id, item_id)) {
                return Err(DocError::InvalidState(format!(
                    "duplicate batch xywh target {item_id}"
                )));
            }
        }
        let can_direct = self.session.tx_depth() == 0
            && !self.session.client_required()
            && self.has_batch_capacity_within(writes.len(), item_limit)?;
        if !can_direct {
            return self.set_spatial_xywh_batch_structural_fallback(writes, now_ms);
        }

        // Pre-resolve every live Y.Map identity and verify scalar `xywh` before opening the tx.
        let mut surface_maps: BTreeMap<&str, TypeTarget> = BTreeMap::new();
        let mut seen_identities: HashSet<TypeIdentity> = HashSet::with_capacity(writes.len());
        let mut prepared: Vec<(TypeTarget, &'static str, String)> =
            Vec::with_capacity(writes.len());
        let mut needs_fallback = false;
        for (&(surface_id, item_id, _xywh), formatted) in writes.iter().zip(formatted_writes) {
            let (identity, field) = if let Some(sid) = surface_id {
                let elements_target = match surface_maps.get(sid) {
                    Some(target) => target.clone(),
                    None => {
                        let resolved = self.resolve_surface_elements_map(sid)?;
                        surface_maps.insert(sid, resolved.clone());
                        resolved
                    }
                };
                let Some(SessionReadValue::Map(identity)) =
                    self.session.get_map_value(&elements_target, item_id)?
                else {
                    return Err(DocError::InvalidState(format!(
                        "map target {item_id} is missing or not a map"
                    )));
                };
                (identity, "xywh")
            } else {
                let Some(SessionReadValue::Map(identity)) =
                    self.session.get_map_value(&self.blocks_target, item_id)?
                else {
                    return Err(DocError::InvalidState(format!(
                        "map target {item_id} is missing or not a map"
                    )));
                };
                (identity, "prop:xywh")
            };
            if !seen_identities.insert(identity.clone()) {
                return Err(DocError::InvalidState(format!(
                    "duplicate batch xywh target {item_id}"
                )));
            }
            let target = TypeTarget::Identity(identity);
            if !matches!(
                self.session.get_map_value(&target, field)?,
                None | Some(SessionReadValue::Any(Any::String(_)))
            ) {
                needs_fallback = true;
            } else if !needs_fallback {
                prepared.push((target, field, formatted));
            }
        }
        if needs_fallback {
            return self.set_spatial_xywh_batch_structural_fallback(writes, now_ms);
        }

        self.stop_capturing()?;
        self.advance_time(now_ms)?;
        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        let mut result = Ok(());
        for (target, field, formatted) in prepared {
            if let Err(err) = self.session.map_set(
                &target,
                field.to_string(),
                SessionValue::Any(Any::String(formatted)),
            ) {
                result = Err(err);
                break;
            }
        }
        let commit = self.session.commit_tx();
        let stop_result = self.stop_capturing();
        if result.is_err() || commit.is_err() || stop_result.is_err() {
            *self.validation_shadow.get_mut() = None;
            if self.session.tx_depth() == 0 {
                self.registration_order.get_mut().raw_mutation = true;
            }
            self.invalidate_after_inner_mut();
        }
        stop_result?;
        result?;
        let commit = commit?;
        Ok(self.record_commit(commit))
    }

    fn set_spatial_xywh_batch_structural_fallback(
        &mut self,
        writes: &[(Option<&str>, &str, [f64; 4])],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let owned: Vec<(Option<String>, String, [f64; 4])> = writes
            .iter()
            .map(|&(sid, id, xywh)| (sid.map(str::to_owned), id.to_owned(), xywh))
            .collect();
        self.structural_edit(now_ms, move |page| {
            for (sid, id, xywh) in &owned {
                if let Some(surface_id) = sid.as_deref() {
                    page.set_surface_element_field(
                        surface_id,
                        id,
                        "xywh",
                        SessionValue::Any(Any::String(Self::format_xywh(*xywh))),
                        now_ms,
                    )?;
                } else {
                    page.set_block_xywh(id, *xywh, now_ms)?;
                }
            }
            Ok(())
        })
    }

    fn resolve_surface_elements_map(&self, surface_id: &str) -> DocResult<TypeTarget> {
        let Some(SessionReadValue::Map(surf_id)) = self
            .session
            .get_map_value(&self.blocks_target, surface_id)?
        else {
            return Err(DocError::InvalidState(format!(
                "map target {surface_id} is missing or not a map"
            )));
        };
        let Some(SessionReadValue::Map(prop_el_id)) = self
            .session
            .get_map_value(&TypeTarget::Identity(surf_id), "prop:elements")?
        else {
            return Err(DocError::InvalidState(format!(
                "surface {surface_id} prop:elements is missing or not a map"
            )));
        };
        let Some(SessionReadValue::Map(val_id)) = self
            .session
            .get_map_value(&TypeTarget::Identity(prop_el_id), "value")?
        else {
            return Err(DocError::InvalidState(format!(
                "surface {surface_id} prop:elements.value is missing or not a map"
            )));
        };
        Ok(TypeTarget::Identity(val_id))
    }

    fn has_batch_capacity_within(&self, write_count: usize, item_limit: u64) -> DocResult<bool> {
        let sv = StateVector::decode_v1(self.session.encode_state_vector_v1()?)?;
        Ok(batch_capacity_fits(
            &sv,
            self.client_id(),
            write_count,
            item_limit,
        ))
    }

    /// Update `prop:index` on a spatial block.
    pub fn set_block_index(
        &mut self,
        block_id: &str,
        index: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.set_block_prop(
            block_id,
            "prop:index",
            SessionValue::Any(Any::String(index.to_string())),
            now_ms,
        )
    }

    /// Update `prop:rotate` on a spatial block (e.g. `affine:edgeless-text` or canvas image).
    pub fn set_block_rotate(
        &mut self,
        block_id: &str,
        rotate: f64,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if !rotate.is_finite() {
            return Err(DocError::InvalidState(format!(
                "non-finite rotate angle for {block_id}"
            )));
        }
        self.set_block_prop(
            block_id,
            "prop:rotate",
            SessionValue::Any(Any::Float64(rotate.into())),
            now_ms,
        )
    }

    /// Update `prop:rotate` on a spatial block as an independent undo step without cloning a
    /// validation shadow document.
    pub fn set_block_rotate_undo_step(
        &mut self,
        block_id: &str,
        rotate: f64,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if !rotate.is_finite() {
            return Err(DocError::InvalidState(format!(
                "non-finite rotate angle for {block_id}"
            )));
        }
        self.single_map_set_undo_step(
            None,
            block_id,
            &super::block_target(block_id),
            "prop:rotate".to_string(),
            SessionValue::Any(Any::Float64(rotate.into())),
            now_ms,
        )
    }

    /// Write a nested property inside `affine:note`'s `prop:edgeless` `Y.Map` (or its child `style`
    /// `Y.Map`), upgrading legacy `Any::Object` containers to `Y.Map` and removing any flat dotted
    /// key (`prop:edgeless.<path>`) so BlockSuite JS `0.27.5` `notes[i].props.edgeless` reads it.
    pub fn set_note_edgeless_prop(
        &mut self,
        block_id: &str,
        path: &[&str],
        value: SessionValue,
        now_ms: u64,
    ) -> DocResult<()> {
        if path.is_empty() || path.len() > 2 {
            return Ok(());
        }
        self.advance_time(now_ms)?;
        let block_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let edgeless_target = match self.session.get_map_value(&block_target, "prop:edgeless")? {
            Some(SessionReadValue::Map(map_id)) => TypeTarget::Identity(map_id),
            Some(SessionReadValue::Any(Any::Object(obj))) => {
                let entries = any_object_to_nested_map_entries(*obj);
                self.session.map_set(
                    &block_target,
                    "prop:edgeless".into(),
                    SessionValue::Map(entries),
                )?;
                TypeTarget::Path(TypePath::root("blocks").key(block_id).key("prop:edgeless"))
            }
            _ => {
                self.session.map_set(
                    &block_target,
                    "prop:edgeless".into(),
                    SessionValue::Map(Vec::new()),
                )?;
                TypeTarget::Path(TypePath::root("blocks").key(block_id).key("prop:edgeless"))
            }
        };

        if path.len() == 1 {
            let key = path[0];
            self.session.map_set(&edgeless_target, key.into(), value)?;
            let flat_key = format!("prop:edgeless.{key}");
            if self
                .session
                .get_map_value(&block_target, &flat_key)?
                .is_some()
            {
                let _ = self.session.map_remove(&block_target, &flat_key);
            }
            return Ok(());
        }

        let sub = path[0];
        let leaf = path[1];
        let sub_target = match self.session.get_map_value(&edgeless_target, sub)? {
            Some(SessionReadValue::Map(map_id)) => TypeTarget::Identity(map_id),
            Some(SessionReadValue::Any(Any::Object(obj))) => {
                let entries = any_object_to_nested_map_entries(*obj);
                self.session
                    .map_set(&edgeless_target, sub.into(), SessionValue::Map(entries))?;
                TypeTarget::Path(
                    TypePath::root("blocks")
                        .key(block_id)
                        .key("prop:edgeless")
                        .key(sub),
                )
            }
            _ => {
                self.session.map_set(
                    &edgeless_target,
                    sub.into(),
                    SessionValue::Map(Vec::new()),
                )?;
                TypeTarget::Path(
                    TypePath::root("blocks")
                        .key(block_id)
                        .key("prop:edgeless")
                        .key(sub),
                )
            }
        };
        self.session.map_set(&sub_target, leaf.into(), value)?;
        let flat_key = format!("prop:edgeless.{sub}.{leaf}");
        if self
            .session
            .get_map_value(&block_target, &flat_key)?
            .is_some()
        {
            let _ = self.session.map_remove(&block_target, &flat_key);
        }
        Ok(())
    }
}

fn batch_capacity_fits(
    sv: &StateVector,
    client_id: u64,
    write_count: usize,
    item_limit: u64,
) -> bool {
    let Ok(k) = u64::try_from(write_count) else {
        return false;
    };
    let mut sv_sum = 0u64;
    for (_, clock) in sv.iter() {
        let Some(next) = sv_sum.checked_add(*clock) else {
            return false;
        };
        sv_sum = next;
    }
    let local_clock = sv.get(&client_id);
    sv_sum.checked_add(k).is_some_and(|s| s <= item_limit) && local_clock.checked_add(k).is_some()
}

fn any_object_to_nested_map_entries(
    obj: y_octo::AHashMap<String, Any>,
) -> Vec<(String, SessionValue)> {
    obj.into_iter()
        .map(|(k, v)| match v {
            Any::Object(inner) => (
                k,
                SessionValue::Map(any_object_to_nested_map_entries(*inner)),
            ),
            other => (k, SessionValue::Any(other)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::PageDocSession;
    use crate::schema::{BlockSpec, ParagraphType};
    use y_octo::{Any, TextDeltaOp, TextInsert};

    fn paragraph(text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        }
    }

    fn text_box() -> PageDocSession {
        let mut page = PageDocSession::new("canvas", 17).unwrap();
        page.structural_edit(1, |page| {
            for (id, spec, parent) in [
                (
                    "root",
                    BlockSpec::Page {
                        title: "Canvas".into(),
                    },
                    None,
                ),
                ("surf", BlockSpec::Surface, Some("root")),
                (
                    "box",
                    BlockSpec::EdgelessText {
                        xywh: Some("[30,50,220,44]".into()),
                    },
                    Some("surf"),
                ),
                ("line", paragraph("🌳"), Some("box")),
                ("tail", paragraph(""), Some("box")),
            ] {
                page.add_block(id, spec, parent, None, 1)?;
            }
            Ok(())
        })
        .unwrap();
        page
    }

    #[test]
    fn cleanup_restores_the_text_and_frame_together_only_for_its_own_last_deletion() {
        for (intervening, cross) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut page = text_box();
            let before = page
                .read_page_snapshot()
                .unwrap()
                .block("box")
                .unwrap()
                .clone();
            if cross {
                page.delete_spatial_text_range("box", ("line", 0), ("tail", 0), &[], &[], 100)
                    .unwrap();
            } else {
                page.remove_text("line", "prop:text", 0, 2, 100).unwrap();
            }
            if intervening {
                page.insert_text("root", "prop:title", 0, "X", 1_000)
                    .unwrap();
            }
            let empty = page
                .read_page_snapshot()
                .unwrap()
                .block("box")
                .unwrap()
                .clone();
            assert!(
                page.remove_empty_edgeless_text("box", 20_000)
                    .unwrap()
                    .is_some()
            );
            assert!(page.read_page_snapshot().unwrap().block("box").is_none());
            page.undo().unwrap().unwrap();
            assert_eq!(
                page.read_page_snapshot().unwrap().block("box"),
                Some(if intervening { &empty } else { &before })
            );
            page.redo().unwrap().unwrap();
            assert!(page.read_page_snapshot().unwrap().block("box").is_none());
        }
    }

    #[test]
    fn nonempty_cleanup_consumes_capture_and_undo_restores_the_last_paragraph() {
        let mut page = text_box();
        page.insert_text("tail", "prop:text", 0, "X", 10).unwrap();
        page.remove_text("line", "prop:text", 0, 2, 1_000).unwrap();
        assert!(page.last_text_deletion.is_some());
        assert!(
            page.remove_empty_edgeless_text("box", 2_000)
                .unwrap()
                .is_none()
        );
        assert!(page.last_text_deletion.is_none());

        page.remove_text("tail", "prop:text", 0, 1, 3_000).unwrap();
        let before = page.read_page_snapshot().unwrap();
        assert!(
            page.remove_empty_edgeless_text("box", 4_000)
                .unwrap()
                .is_some()
        );
        assert!(page.read_page_snapshot().unwrap().block("box").is_none());
        page.undo().unwrap().unwrap();
        let restored = page.read_page_snapshot().unwrap();
        assert!(restored.block("box").is_some());
        assert_eq!(restored.block("line"), before.block("line"));
        assert_ne!(restored.block("tail"), before.block("tail"));
    }

    #[test]
    fn cleanup_preserves_whitespace_embed_nested_and_nontext_children() {
        for case in ["space", "embed", "nested", "divider"] {
            let mut page = text_box();
            page.remove_text("line", "prop:text", 0, 2, 100).unwrap();
            match case {
                "space" => page.insert_text("tail", "prop:text", 0, " ", 200).unwrap(),
                "embed" => page
                    .apply_text_delta(
                        "tail",
                        "prop:text",
                        &[TextDeltaOp::Insert {
                            insert: TextInsert::Embed(vec![Any::String("reference".into())]),
                            format: None,
                        }],
                        200,
                    )
                    .unwrap(),
                "nested" => page
                    .add_block("child", paragraph(""), Some("tail"), None, 200)
                    .unwrap(),
                _ => page
                    .add_block("divider", BlockSpec::Divider, Some("box"), None, 200)
                    .unwrap(),
            };
            assert!(
                page.remove_empty_edgeless_text("box", 2_000)
                    .unwrap()
                    .is_none(),
                "{case}"
            );
            assert!(page.read_page_snapshot().unwrap().block("box").is_some());
        }
    }

    fn spatial_canvas(shape_count: usize, with_frame: bool) -> PageDocSession {
        use crate::schema::SurfaceElementSpec;
        let mut page = PageDocSession::new("spatial", 19).unwrap();
        page.structural_edit(1, |page| {
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Spatial".into(),
                },
                None,
                None,
                1,
            )?;
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 1)?;
            let mut child_ids = Vec::with_capacity(shape_count);
            for i in 0..shape_count {
                let id = format!("s{i}");
                let x = (i as f64) * 20.0;
                page.add_surface_element(
                    "surf",
                    id.clone(),
                    &format!("a{i:03}"),
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: PageDocSession::format_xywh([x, 10.0, 80.0, 40.0]),
                        seed: (i as i32) + 1,
                        filled: true,
                        text: None,
                    },
                    1,
                )?;
                child_ids.push(id);
            }
            if with_frame {
                let refs: Vec<&str> = child_ids.iter().map(String::as_str).collect();
                page.add_frame_with_children(
                    Some("surf"),
                    "frame-1",
                    "Frame",
                    "a0",
                    [0.0, 0.0, 600.0, 400.0],
                    &refs,
                    1,
                )?;
            }
            Ok(())
        })
        .unwrap();
        // Reload into a cold session with a distinct client ID so validation_shadow starts as None.
        let bytes = page.encode_update_v1().unwrap();
        let mut cold = PageDocSession::new("spatial", 20).unwrap();
        cold.apply_remote_update_v1(&bytes).unwrap();
        assert!(!cold.has_validation_shadow());
        cold
    }

    #[test]
    fn batch_xywh_zero_clone_undo_redo_same_ms_and_remote_replay() {
        for (count, with_frame) in [(10, false), (50, false), (20, true)] {
            let mut page = spatial_canvas(count, with_frame);
            let mut peer = PageDocSession::new("spatial", 99).unwrap();
            peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
                .unwrap();
            let before = page.read_page_snapshot().unwrap();

            let shape_ids: Vec<String> = (0..count).map(|i| format!("s{i}")).collect();
            let mut writes1: Vec<(Option<&str>, &str, [f64; 4])> = Vec::new();
            let mut writes2: Vec<(Option<&str>, &str, [f64; 4])> = Vec::new();
            if with_frame {
                writes1.push((None, "frame-1", [30.0, 40.0, 600.0, 400.0]));
                writes2.push((None, "frame-1", [60.0, 80.0, 600.0, 400.0]));
            }
            for (i, id) in shape_ids.iter().enumerate() {
                let x = (i as f64) * 20.0;
                writes1.push((Some("surf"), id.as_str(), [x + 30.0, 50.0, 80.0, 40.0]));
                writes2.push((Some("surf"), id.as_str(), [x + 60.0, 90.0, 80.0, 40.0]));
            }

            let c1 = page
                .set_spatial_xywh_batch_undo_step(&writes1, 500)
                .unwrap()
                .unwrap();
            assert!(!page.has_validation_shadow());
            let mid = page.read_page_snapshot().unwrap();
            assert_ne!(mid, before);

            // Adjacent batch at the exact same millisecond must stay an independent undo step.
            let c2 = page
                .set_spatial_xywh_batch_undo_step(&writes2, 500)
                .unwrap()
                .unwrap();
            assert!(!page.has_validation_shadow());
            let after = page.read_page_snapshot().unwrap();
            assert_ne!(after, mid);

            peer.apply_remote_update_v1(&c1.update).unwrap();
            peer.apply_remote_update_v1(&c2.update).unwrap();
            assert_eq!(peer.read_page_snapshot().unwrap(), after);

            assert!(page.can_undo());
            page.undo().unwrap().unwrap();
            assert_eq!(page.read_page_snapshot().unwrap(), mid);
            page.undo().unwrap().unwrap();
            assert_eq!(page.read_page_snapshot().unwrap(), before);
            assert!(!page.can_undo());
            page.redo().unwrap().unwrap();
            assert_eq!(page.read_page_snapshot().unwrap(), mid);
            page.redo().unwrap().unwrap();
            assert_eq!(page.read_page_snapshot().unwrap(), after);
            assert!(!page.can_redo());
        }
    }

    #[test]
    fn batch_xywh_rejects_invalid_or_missing_targets_with_zero_mutation() {
        use super::DocError;
        let mut page = spatial_canvas(4, true);
        // Warm validation_shadow via a harmless structural edit so we verify it stays intact.
        page.structural_edit(10, |p| {
            p.set_block_xywh("frame-1", [1.0, 2.0, 600.0, 400.0], 10)
                .map(drop)
        })
        .unwrap();
        assert!(page.has_validation_shadow());
        let snap_before = page.read_page_snapshot().unwrap();
        let rev_before = page.revision();
        let commits_before = page.local_commits();

        let cases: &[(&str, Vec<(Option<&str>, &str, [f64; 4])>)] = &[
            (
                "duplicate-shape",
                vec![
                    (Some("surf"), "s0", [10.0, 10.0, 80.0, 40.0]),
                    (Some("surf"), "s0", [20.0, 20.0, 80.0, 40.0]),
                ],
            ),
            (
                "non-finite",
                vec![
                    (Some("surf"), "s0", [10.0, 10.0, 80.0, 40.0]),
                    (Some("surf"), "s1", [f64::NAN, 10.0, 80.0, 40.0]),
                ],
            ),
            (
                "missing-last-shape",
                vec![
                    (Some("surf"), "s0", [10.0, 10.0, 80.0, 40.0]),
                    (Some("surf"), "s1", [30.0, 10.0, 80.0, 40.0]),
                    (Some("surf"), "missing-tail", [50.0, 10.0, 80.0, 40.0]),
                ],
            ),
            (
                "missing-block",
                vec![
                    (Some("surf"), "s0", [10.0, 10.0, 80.0, 40.0]),
                    (None, "missing-frame", [10.0, 10.0, 600.0, 400.0]),
                ],
            ),
        ];

        for (label, writes) in cases {
            let err = page
                .set_spatial_xywh_batch_undo_step(writes, 20)
                .expect_err(label);
            assert!(
                matches!(err, DocError::InvalidState(_)),
                "{label}: unexpected error {err:?}"
            );
            assert_eq!(page.read_page_snapshot().unwrap(), snap_before, "{label}");
            assert_eq!(page.revision(), rev_before, "{label}");
            assert_eq!(page.local_commits(), commits_before, "{label}");
            assert!(page.has_validation_shadow(), "{label}");
        }
        assert!(page.undo().unwrap().is_some());
        assert!(!page.can_undo());
    }

    #[test]
    fn batch_xywh_capacity_boundary_falls_back_to_structural_edit() {
        use super::{StateVector, batch_capacity_fits};
        let mut sv = StateVector::default();
        sv.set_min(19, u32::MAX as u64 - 5);
        assert!(batch_capacity_fits(&sv, 19, 5, u32::MAX as u64));
        assert!(!batch_capacity_fits(&sv, 19, 6, u32::MAX as u64));
        let mut sv_overflow = StateVector::default();
        sv_overflow.set_min(19, u64::MAX);
        assert!(!batch_capacity_fits(&sv_overflow, 19, 1, u64::MAX));

        // Trigger live fallback when item_limit is tighter than current sv_sum + K.
        let mut page = spatial_canvas(3, false);
        assert!(!page.has_validation_shadow());
        let sv_live = StateVector::decode_v1(page.encode_state_vector_v1().unwrap()).unwrap();
        let sv_sum: u64 = sv_live.iter().map(|(_, c)| *c).sum();
        let writes = [
            (Some("surf"), "s0", [15.0, 25.0, 80.0, 40.0]),
            (Some("surf"), "s1", [35.0, 25.0, 80.0, 40.0]),
            (Some("surf"), "s2", [55.0, 25.0, 80.0, 40.0]),
        ];
        let commit = page
            .set_spatial_xywh_batch_undo_step_with_limit(&writes, 300, sv_sum + 2)
            .unwrap()
            .unwrap();
        assert!(page.has_validation_shadow());
        let mut peer = PageDocSession::new("spatial", 77).unwrap();
        peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
            .unwrap();
        assert_eq!(
            peer.read_page_snapshot().unwrap(),
            page.read_page_snapshot().unwrap()
        );
        assert!(!commit.update.is_empty());
        assert!(page.undo().unwrap().is_some());
        assert!(!page.can_undo());
    }

    #[test]
    fn batch_xywh_syncs_warm_shadow_and_falls_back_on_array_xywh() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use y_octo::{Any, SessionValue};

        // 1. Warm validation_shadow receives batch delta before a subsequent structural_edit.
        let mut page = spatial_canvas(3, true);
        page.structural_edit(10, |p| {
            p.set_block_xywh("frame-1", [5.0, 6.0, 600.0, 400.0], 10)
                .map(drop)
        })
        .unwrap();
        assert!(page.has_validation_shadow());

        let batch = [
            (None, "frame-1", [105.0, 206.0, 600.0, 400.0]),
            (Some("surf"), "s0", [110.0, 220.0, 80.0, 40.0]),
        ];
        page.set_spatial_xywh_batch_undo_step(&batch, 20)
            .unwrap()
            .unwrap();
        assert!(page.has_validation_shadow());

        let seen_in_shadow: Rc<RefCell<Option<(String, String)>>> = Rc::new(RefCell::new(None));
        let seen_clone = seen_in_shadow.clone();
        page.structural_edit(30, move |p| {
            let snap = p.read_page_snapshot()?;
            let frame_xywh = snap.block("frame-1").unwrap().props["prop:xywh"]
                .as_str()
                .unwrap()
                .to_string();
            let crate::read::BlockContent::Surface { elements, .. } =
                &snap.block("surf").unwrap().content
            else {
                panic!("expected surface block");
            };
            let shape_xywh = elements.iter().find(|el| el.id == "s0").unwrap().props["xywh"]
                .as_str()
                .unwrap()
                .to_string();
            *seen_clone.borrow_mut() = Some((frame_xywh, shape_xywh));
            p.set_block_xywh("frame-1", [106.0, 207.0, 600.0, 400.0], 30)
                .map(drop)
        })
        .unwrap();
        assert_eq!(
            seen_in_shadow.borrow().as_ref(),
            Some(&(
                "[105,206,600,400]".to_string(),
                "[110,220,80,40]".to_string(),
            ))
        );

        // 2. Non-string Any::Array xywh routes to structural_edit fallback before begin_tx.
        let mut arr_page = spatial_canvas(2, false);
        arr_page
            .structural_edit(10, |p| {
                p.set_surface_element_field(
                    "surf",
                    "s1",
                    "xywh",
                    SessionValue::Any(Any::Array(vec![
                        Any::Float64(20.0.into()),
                        Any::Float64(10.0.into()),
                        Any::Float64(80.0.into()),
                        Any::Float64(40.0.into()),
                    ])),
                    10,
                )
                .map(drop)
            })
            .unwrap();
        let bytes = arr_page.encode_update_v1().unwrap();
        let mut cold = PageDocSession::new("spatial", 44).unwrap();
        cold.apply_remote_update_v1(&bytes).unwrap();
        assert!(!cold.has_validation_shadow());
        let before = cold.read_page_snapshot().unwrap();
        let writes = [
            (Some("surf"), "s0", [40.0, 30.0, 80.0, 40.0]),
            (Some("surf"), "s1", [60.0, 30.0, 80.0, 40.0]),
        ];
        cold.set_spatial_xywh_batch_undo_step(&writes, 50)
            .unwrap()
            .unwrap();
        assert!(cold.has_validation_shadow());
        let after = cold.read_page_snapshot().unwrap();
        let crate::read::BlockContent::Surface { elements: surf, .. } =
            &after.block("surf").unwrap().content
        else {
            panic!("expected surface block");
        };
        assert_eq!(
            surf.iter().find(|e| e.id == "s0").unwrap().props["xywh"],
            serde_json::json!("[40,30,80,40]")
        );
        assert_eq!(
            surf.iter().find(|e| e.id == "s1").unwrap().props["xywh"],
            serde_json::json!("[60,30,80,40]")
        );
        assert!(cold.undo().unwrap().is_some());
        assert_eq!(cold.read_page_snapshot().unwrap(), before);
        assert!(!cold.can_undo());
        assert!(cold.redo().unwrap().is_some());
        assert_eq!(cold.read_page_snapshot().unwrap(), after);
    }
}
