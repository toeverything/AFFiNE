//! Extended Edgeless element toolbar actions: 4-level z-order (`BringForward`/`SendBackward`),
//! `ReleaseFromGroup`, `InsertGroupIntoPage`, nested `Y.Map` Note style mutations, and
//! precomputation helpers for floating element toolbar transactions.

use std::collections::{BTreeMap, HashSet};

use blocksuite_playground_doc::{
    fractional_index::{generate_key_between, generate_n_keys_between},
    read::{BlockContent, BlockNode, PageSnapshot, RichText, SurfaceElementKind},
    session::{PageDocSession, any_to_normalized_json},
};
use serde_json::{Value, json};
use ui::{ClipboardItem, Context, WindowTextSystem};
use y_octo::{AHashMap, Any, SessionValue, TextDeltaOp, TextInsert};

use crate::{
    PlaygroundView,
    clipboard::{Slice, SliceBlock},
};

use super::{
    EdgelessElementAction, SpatialItemInfo, SpatialItemKind,
    group_ops::{add_surface_group, next_group_title},
    measure_surface_text_xywh, next_index_after, next_spatial_index,
    paste_convert::json_to_any,
    prev_index_before,
    ungroup_ops::collect_direct_parent_groups,
};

fn markdown_block(page: &PageDocSession, node: &BlockNode) -> SliceBlock {
    let props = page.export_slice_props(&node.id).unwrap_or_default();
    let delta = page
        .read_editable_text(&node.id)
        .map(|(text, _)| text.delta)
        .unwrap_or_default();
    let mut block = SliceBlock::from_node(node, props, &delta);
    block.children = node
        .children
        .iter()
        .map(|child| markdown_block(page, child))
        .collect();
    block
}

fn markdown_label(text: &RichText, index: usize) -> SliceBlock {
    let mut block = SliceBlock::plain_block(&text.plain, index);
    let delta: Vec<_> = text
        .delta
        .iter()
        .filter_map(|op| {
            let TextDeltaOp::Insert { insert, format } = op else {
                return None;
            };
            let insert = match insert {
                TextInsert::Text(text) => json!(text),
                TextInsert::Embed(items) if items.len() == 1 => any_to_normalized_json(&items[0]),
                TextInsert::Embed(items) => {
                    Value::Array(items.iter().map(any_to_normalized_json).collect())
                }
            };
            let mut op = json!({"insert": insert});
            if let Some(format) = format {
                op["attributes"] = Value::Object(
                    format
                        .iter()
                        .map(|(key, value)| (key.clone(), any_to_normalized_json(value)))
                        .collect(),
                );
            }
            Some(op)
        })
        .collect();
    if !delta.is_empty() {
        block.props.insert(
            "text".into(),
            json!({"$blocksuite:internal:text$": true, "delta": delta}),
        );
    }
    block
}

fn generate_run_keys(
    lo: Option<&str>,
    hi: Option<&str>,
    count: usize,
    forward: bool,
) -> Option<Vec<String>> {
    if count == 0 {
        return Some(Vec::new());
    }
    if let Ok(keys) = generate_n_keys_between(lo, hi, count) {
        return Some(keys);
    }
    if forward {
        let mut out = Vec::with_capacity(count);
        let mut cursor = lo.map(str::to_string);
        for _ in 0..count {
            let next = next_index_after(cursor.as_deref()).ok()?;
            cursor = Some(next.clone());
            out.push(next);
        }
        Some(out)
    } else {
        let mut rev = Vec::with_capacity(count);
        let mut cursor = hi.map(str::to_string);
        for _ in 0..count {
            let prev = prev_index_before(cursor.as_deref()).ok()?;
            cursor = Some(prev.clone());
            rev.push(prev);
        }
        rev.reverse();
        Some(rev)
    }
}

impl PlaygroundView {
    /// Step selection forward or backward by one z-order layer (`BringForward` / `SendBackward`),
    /// moving each contiguous selected run within its parent sibling list as an atomic unit
    /// while treating runs already at the top/bottom boundary as a no-op.
    pub(crate) fn edgeless_step_reorder_selection(
        &mut self,
        forward: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() || self.edgeless.authoring.selection.is_empty() {
            return;
        }
        let items = self.edgeless.authoring.painted_items.to_vec();
        let selected_ids: HashSet<String> = items
            .iter()
            .filter(|i| self.edgeless.authoring.selection.contains(&i.id) && !i.locked)
            .map(|i| i.id.clone())
            .collect();
        if selected_ids.is_empty() {
            return;
        }

        // Siblings share a parent group and a paint stream (blocks or canvas elements).
        let mut by_parent: BTreeMap<(Option<String>, bool), Vec<SpatialItemInfo>> = BTreeMap::new();
        for item in items {
            by_parent
                .entry((item.parent_group_id.clone(), item.kind.is_block()))
                .or_default()
                .push(item);
        }

        let mut updates: Vec<(SpatialItemInfo, String)> = Vec::new();
        for mut siblings in by_parent.into_values() {
            let mut runs: Vec<(usize, usize)> = Vec::new();
            let mut idx = 0usize;
            while idx < siblings.len() {
                if selected_ids.contains(siblings[idx].id.as_str()) {
                    let start = idx;
                    while idx + 1 < siblings.len()
                        && selected_ids.contains(siblings[idx + 1].id.as_str())
                    {
                        idx += 1;
                    }
                    runs.push((start, idx));
                }
                idx += 1;
            }
            if runs.is_empty() {
                continue;
            }

            if forward {
                for (start, end) in runs.into_iter().rev() {
                    if end + 1 >= siblings.len() {
                        continue;
                    }
                    let lo = siblings[end + 1].index.clone();
                    let hi = siblings.get(end + 2).map(|s| s.index.clone());
                    let run_len = end - start + 1;
                    let Some(keys) = generate_run_keys(Some(&lo), hi.as_deref(), run_len, true)
                    else {
                        continue;
                    };
                    // Move the run [start..=end] right after the unselected sibling at `end + 1`.
                    let jumped = siblings.remove(end + 1);
                    siblings.insert(start, jumped);
                    for (offset, key) in keys.into_iter().enumerate() {
                        let slot = start + 1 + offset;
                        siblings[slot].index = key.clone();
                        updates.push((siblings[slot].clone(), key));
                    }
                }
            } else {
                for (start, end) in runs {
                    if start == 0 {
                        continue;
                    }
                    let hi = siblings[start - 1].index.clone();
                    let lo = start
                        .checked_sub(2)
                        .and_then(|i| siblings.get(i))
                        .map(|s| s.index.clone());
                    let run_len = end - start + 1;
                    let Some(keys) = generate_run_keys(lo.as_deref(), Some(&hi), run_len, false)
                    else {
                        continue;
                    };
                    // Move the run [start..=end] right before the unselected sibling at `start - 1`.
                    let jumped = siblings.remove(start - 1);
                    siblings.insert(end, jumped);
                    for (offset, key) in keys.into_iter().enumerate() {
                        let slot = start - 1 + offset;
                        siblings[slot].index = key.clone();
                        updates.push((siblings[slot].clone(), key));
                    }
                }
            }
        }

        if updates.is_empty() {
            return;
        }
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                for (item, key) in &updates {
                    if item.kind.is_block() {
                        page.set_block_index(&item.id, key, now_ms)?;
                    } else if let Some(sid) = &item.surface_id {
                        page.set_surface_element_field(
                            sid,
                            &item.id,
                            "index",
                            SessionValue::Any(Any::String(key.clone())),
                            now_ms,
                        )?;
                    }
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    /// Release a single selected element from its direct parent `Group`, bounding its new
    /// fractional index before the group's immediate following sibling and removing the `Group`
    /// atomically when it becomes empty.
    pub(crate) fn edgeless_release_from_group(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let Some(single) = self.edgeless.authoring.single_selected().cloned() else {
            return false;
        };
        if single.locked {
            return false;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        let parent_map = collect_direct_parent_groups(&snapshot);
        let Some((group_sid, group_id)) = parent_map.get(&single.id).cloned() else {
            return false;
        };
        let grandparent = parent_map.get(&group_id).cloned();
        let gp_id_opt = grandparent.as_ref().map(|(_, gid)| gid.clone());

        let siblings: Vec<&SpatialItemInfo> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| i.parent_group_id == gp_id_opt)
            .collect();
        let group_el = super::find_surface_element(&snapshot, &group_id).map(|(_, el)| el);
        let group_index = group_el.map(|el| el.index.as_str());
        let after_group_index = siblings
            .iter()
            .position(|i| i.id == group_id)
            .and_then(|pos| siblings.get(pos + 1))
            .map(|s| s.index.as_str());
        let next_idx = group_index.and_then(|lo| {
            generate_key_between(Some(lo), after_group_index)
                .or_else(|_| next_index_after(Some(lo)))
                .ok()
        });
        let group_becomes_empty = group_el.is_some_and(|el| match &el.kind {
            SurfaceElementKind::Group { children, .. } => {
                !children.iter().any(|cid| cid != &single.id)
            }
            _ => false,
        });

        let item_id = single.id.clone();
        let is_block = single.kind.is_block();
        let item_sid = single.surface_id.clone();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.update_group_children_delta(
                    &group_sid,
                    &group_id,
                    &[],
                    std::slice::from_ref(&item_id),
                    now_ms,
                )?;
                if let Some((gp_sid, gp_id)) = &grandparent {
                    let remove_from_gp: Vec<String> = if group_becomes_empty {
                        vec![group_id.clone()]
                    } else {
                        Vec::new()
                    };
                    page.update_group_children_delta(
                        gp_sid,
                        gp_id,
                        std::slice::from_ref(&item_id),
                        &remove_from_gp,
                        now_ms,
                    )?;
                }
                if group_becomes_empty {
                    let _ = page.remove_surface_element(&group_sid, &group_id, now_ms)?;
                }
                if let Some(idx) = &next_idx {
                    if is_block {
                        page.set_block_index(&item_id, idx, now_ms)?;
                    } else if let Some(sid) = &item_sid {
                        page.set_surface_element_field(
                            sid,
                            &item_id,
                            "index",
                            SessionValue::Any(Any::String(idx.clone())),
                            now_ms,
                        )?;
                    }
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            return true;
        }
        false
    }

    /// Insert a `affine:surface-ref` block referencing the selected Group into the primary Page Note.
    pub(crate) fn edgeless_insert_group_into_page(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_edgeless_write_readonly() || self.is_page_write_readonly() {
            return false;
        }
        let Some(single) = self.edgeless.authoring.single_selected().cloned() else {
            return false;
        };
        if single.kind != SpatialItemKind::Group || single.locked {
            return false;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        let Some(root) = snapshot.root.as_ref() else {
            return false;
        };
        let Some(note) = root.children.iter().find(|c| c.is_page_visible_note()) else {
            return false;
        };
        let caption = super::find_surface_element(&snapshot, &single.id)
            .and_then(|(_, el)| match &el.kind {
                SurfaceElementKind::Group { title, .. } => Some(title.plain.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let Some(cid) = self.page().map(|p| p.client_id()) else {
            return false;
        };
        let ref_id = self.edgeless.authoring.next_id("sref", cid);
        let note_id = note.id.clone();
        let group_id = single.id.clone();
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                page.add_block(
                    &ref_id,
                    blocksuite_playground_doc::schema::BlockSpec::SurfaceRef {
                        reference: group_id.clone(),
                        ref_flavour: "group".into(),
                        caption: caption.clone(),
                    },
                    Some(&note_id),
                    None,
                    now_ms,
                )?;
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            return true;
        }
        false
    }

    fn copy_element_link(&self, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc_id() else {
            return;
        };
        let authoring = &self.edgeless.authoring;
        let mut block_ids = Vec::new();
        let mut element_ids = Vec::new();
        for item in authoring
            .painted_items
            .iter()
            .filter(|item| authoring.selection.contains(&item.id))
        {
            if item.surface_id.is_some() {
                element_ids.push(item.id.as_str());
            } else {
                block_ids.push(item.id.as_str());
            }
        }
        if block_ids.is_empty() && element_ids.is_empty() {
            return;
        }
        block_ids.sort_unstable();
        element_ids.sort_unstable();
        let url = self.workspace_link_url(doc, Some("edgeless"), &block_ids, &element_ids);
        cx.write_to_clipboard(ClipboardItem::new_string(url));
    }

    pub(crate) fn copy_element_markdown(&self, cx: &mut Context<Self>) {
        let (Some(snapshot), Some(page)) = (self.snapshot.as_deref(), self.page()) else {
            return;
        };
        let mut blocks = Vec::new();
        for item in self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|item| self.edgeless.authoring.selection.contains(&item.id))
        {
            if matches!(
                item.kind,
                SpatialItemKind::Note | SpatialItemKind::EdgelessText
            ) {
                if let Some(node) = snapshot.block(&item.id) {
                    blocks.extend(
                        node.children
                            .iter()
                            .map(|child| markdown_block(page, child)),
                    );
                }
            } else if let Some((_, el)) = super::find_surface_element(snapshot, &item.id) {
                let text = match &el.kind {
                    SurfaceElementKind::Shape(shape) => &shape.text,
                    SurfaceElementKind::Text(text) => &text.text,
                    _ => continue,
                };
                if !text.is_empty() {
                    blocks.push(markdown_label(text, blocks.len()));
                }
            }
        }
        if !blocks.is_empty() {
            let slice = Slice::new("", "", blocks);
            let markdown = crate::clipboard::markdown::slice_to_markdown_with_mentions(
                &slice,
                &|r| Some(self.reference_markdown_link(r)),
                &|uid| self.doc_directory().resolve_mention_user(uid),
                self.locale,
            );
            cx.write_to_clipboard(ClipboardItem::new_string(markdown));
        }
    }

    fn group_element_section(&mut self, cx: &mut Context<Self>) {
        let mut selected = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|item| self.edgeless.authoring.selection.contains(&item.id));
        let Some(first) = selected.next() else {
            return;
        };
        let parent_id = first.parent_group_id.clone();
        let items = std::iter::once(first).chain(selected);
        let Some(members) = items
            .map(|item| {
                (!item.locked
                    && item.kind != SpatialItemKind::Frame
                    && !item.in_mindmap
                    && item.parent_group_id == parent_id)
                    .then(|| item.id.clone())
            })
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        if parent_id.is_none() && members.len() >= 2 {
            self.edgeless_group_selection(cx);
            return;
        }
        let Some(snapshot) = self.snapshot.as_deref() else {
            return;
        };
        let parent = parent_id.as_deref().and_then(|id| {
            super::find_surface_element(snapshot, id)
                .map(|(surface, el)| (surface, el.index.as_str()))
        });
        let index = match parent {
            Some((_, index)) => next_index_after(Some(index)),
            None => next_spatial_index(snapshot),
        };
        let (Ok(index), Some(client)) = (index, self.page().map(PageDocSession::client_id)) else {
            return;
        };
        let parent = parent.map(|(surface, _)| surface.to_string());
        let title = next_group_title(Some(snapshot));
        let id = self.edgeless.authoring.next_id("group", client);
        let seed = (self.edgeless.authoring.next_id_seq as i32 + 71) * 53;
        let now_ms = self.now_ms(cx) as u64;
        let Ok(page) = self.page_mut() else {
            return;
        };
        if let Ok(Some(commit)) = page.structural_edit(now_ms, |page| {
            add_surface_group(
                page,
                id.clone(),
                &index,
                seed,
                title,
                members.clone(),
                false,
                now_ms,
            )?;
            if let (Some(parent), Some(parent_id)) = (&parent, &parent_id) {
                page.update_group_children_delta(
                    parent,
                    parent_id,
                    std::slice::from_ref(&id),
                    &members,
                    now_ms,
                )?;
            }
            Ok(())
        }) {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless_set_selection([id], cx);
        }
    }

    fn apply_element_font(&mut self, field: &str, value: Value, cx: &mut Context<Self>) {
        let Some(snap) = self.snapshot.as_deref() else {
            return;
        };
        let ts = WindowTextSystem::new(cx.text_system().clone());
        let updates: Vec<_> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|item| !item.locked && self.edgeless.authoring.selection.contains(&item.id))
            .filter_map(|item| {
                if item.kind == SpatialItemKind::EdgelessText {
                    if field == "fontSize" {
                        return None;
                    }
                    let key = format!("prop:{field}");
                    let node = snap.block(&item.id)?;
                    if node.props.get(&key) == Some(&value) {
                        return None;
                    }
                    return Some((item.id.clone(), None, vec![(key, value.clone())]));
                }

                let (surface_id, el) = super::find_surface_element(snap, &item.id)?;
                let fields = match &el.kind {
                    SurfaceElementKind::Connector(conn) if !conn.text.is_empty() => {
                        let mut style = el
                            .props
                            .get("labelStyle")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        if style.get(field) == Some(&value) {
                            return None;
                        }
                        style.insert(field.into(), value.clone());
                        vec![("labelStyle".into(), Value::Object(style))]
                    }
                    SurfaceElementKind::Shape(_) => {
                        if el.props.get(field) == Some(&value) {
                            return None;
                        }
                        vec![(field.into(), value.clone())]
                    }
                    SurfaceElementKind::Text(t) => {
                        if el.props.get(field) == Some(&value) {
                            return None;
                        }
                        let mut text = t.clone();
                        match field {
                            "fontFamily" => text.font_family = value.as_str()?.into(),
                            "fontWeight" => text.font_weight = value.as_str()?.into(),
                            "fontStyle" => text.font_style = value.as_str()?.into(),
                            "fontSize" => text.font_size = value.as_f64()?,
                            _ => return None,
                        }
                        let xywh =
                            measure_surface_text_xywh(&text, text.font_size, self.theme, &ts);
                        vec![
                            (field.into(), value.clone()),
                            ("xywh".into(), json!(PageDocSession::format_xywh(xywh))),
                        ]
                    }
                    _ => return None,
                };
                Some((item.id.clone(), Some(surface_id.to_string()), fields))
            })
            .collect();
        let now_ms = self.now_ms(cx) as u64;
        let Ok(page) = self.page_mut() else {
            return;
        };
        if let Ok(Some(commit)) = page.structural_edit(now_ms, |page| {
            for (id, surface_id, fields) in updates {
                for (key, value) in fields {
                    let value = SessionValue::Any(json_to_any(&value));
                    if let Some(surface_id) = &surface_id {
                        page.set_surface_element_field(surface_id, &id, key, value, now_ms)?;
                    } else {
                        page.set_block_prop(&id, key, value, now_ms)?;
                    }
                }
            }
            Ok(())
        }) {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    /// Apply Note style panel or canvas media/embed block actions; returns `true` if handled.
    pub(super) fn try_apply_extended_element_action(
        &mut self,
        action: &EdgelessElementAction,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            EdgelessElementAction::CopyElementLink | EdgelessElementAction::CopyAsMarkdown => {
                self.dismiss_edgeless_element_popovers();
                if *action == EdgelessElementAction::CopyElementLink {
                    self.copy_element_link(cx);
                } else {
                    self.copy_element_markdown(cx);
                }
                cx.notify();
                true
            }
            EdgelessElementAction::GroupSection => {
                self.dismiss_edgeless_element_popovers();
                self.group_element_section(cx);
                cx.notify();
                true
            }
            EdgelessElementAction::TurnIntoLinkedDoc | EdgelessElementAction::CreateLinkedDoc => {
                self.dismiss_edgeless_element_popovers();
                if *action == EdgelessElementAction::TurnIntoLinkedDoc {
                    self.edgeless_turn_note_into_linked_doc(cx);
                } else {
                    self.edgeless_create_linked_doc_from_selection(cx);
                }
                cx.notify();
                true
            }
            EdgelessElementAction::SetFontSize(_)
            | EdgelessElementAction::SetFontFamily(_)
            | EdgelessElementAction::SetFontWeight(_)
            | EdgelessElementAction::SetItalic(_) => {
                let (field, value) = match action {
                    EdgelessElementAction::SetFontSize(size) => ("fontSize", json!(size)),
                    EdgelessElementAction::SetFontFamily(family) => ("fontFamily", json!(family)),
                    EdgelessElementAction::SetFontWeight(weight) => ("fontWeight", json!(weight)),
                    EdgelessElementAction::SetItalic(italic) => (
                        "fontStyle",
                        json!(if *italic { "italic" } else { "normal" }),
                    ),
                    _ => unreachable!(),
                };
                self.dismiss_edgeless_element_popovers();
                self.apply_element_font(field, value, cx);
                cx.notify();
                true
            }

            EdgelessElementAction::SetNoteBorderStyle(_)
            | EdgelessElementAction::SetNoteBorderSize(_)
            | EdgelessElementAction::SetNoteBorderRadius(_)
            | EdgelessElementAction::ToggleNoteAutoHeight
            | EdgelessElementAction::SetNoteScale(_) => {
                self.apply_note_appearance(action, cx);
                true
            }
            EdgelessElementAction::MediaToggleView
            | EdgelessElementAction::MediaSetCardStyle(_)
            | EdgelessElementAction::MediaOpenLink
            | EdgelessElementAction::MediaCopyLink
            | EdgelessElementAction::MediaReplace
            | EdgelessElementAction::MediaDownload
            | EdgelessElementAction::MediaRotateCw
            | EdgelessElementAction::MediaSetScale(_)
            | EdgelessElementAction::MediaReload
            | EdgelessElementAction::MediaInfo => {
                self.apply_edgeless_media_action(action, None, cx);
                true
            }
            _ => false,
        }
    }

    pub(super) fn precompute_flipped_connectors(
        &self,
        snapshot: &PageSnapshot,
        action: &EdgelessElementAction,
    ) -> Vec<(String, Any, Any)> {
        let mut flipped = Vec::new();
        if matches!(action, EdgelessElementAction::FlipConnectorDirection)
            && let Some(root) = snapshot.root.as_ref()
        {
            for node in root.walk() {
                if let BlockContent::Surface { elements, .. } = &node.content {
                    for el in elements {
                        if !self.edgeless.authoring.selection.contains(&el.id) {
                            continue;
                        }
                        if let SurfaceElementKind::Connector(conn) = &el.kind {
                            let ep_to_any =
                                |ep: &blocksuite_playground_doc::read::ConnectorEndpoint| {
                                    let mut m = AHashMap::default();
                                    if let Some(id) = &ep.id {
                                        m.insert("id".into(), Any::String(id.clone()));
                                    }
                                    if let Some([x, y]) = ep.position {
                                        m.insert(
                                            "position".into(),
                                            Any::Array(vec![
                                                Any::Float64(x.into()),
                                                Any::Float64(y.into()),
                                            ]),
                                        );
                                    }
                                    Any::Object(Box::new(m))
                                };
                            flipped.push((
                                el.id.clone(),
                                ep_to_any(&conn.target),
                                ep_to_any(&conn.source),
                            ));
                        }
                    }
                }
            }
        }
        flipped
    }
}
