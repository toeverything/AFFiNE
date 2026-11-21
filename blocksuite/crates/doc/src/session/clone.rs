//! Recursive body-block subtree cloning from a template `PageDocSession`.

use std::collections::HashMap;

use y_octo::{Any, SessionCommit, SessionReadValue, SessionValue, TypePath, TypeTarget};

use crate::{
    DocError, DocResult,
    read::{BlockContent, BlockNode},
};

use super::{PageDocSession, SelectionSnapshot, block_target, descendants};

#[derive(Clone)]
struct ClonedBlock {
    id: String,
    entries: Vec<(String, SessionValue)>,
    children: Vec<ClonedBlock>,
}

fn remap_id(id_map: &HashMap<String, String>, id: &str) -> String {
    id_map.get(id).cloned().unwrap_or_else(|| id.to_owned())
}

fn remap_any(any: &Any, id_map: &HashMap<String, String>) -> Any {
    match any {
        Any::Object(obj) => Any::Object(Box::new(
            obj.iter()
                .map(|(k, v)| (remap_id(id_map, k), v.clone()))
                .collect(),
        )),
        other => other.clone(),
    }
}

fn clone_read_value(
    page: &PageDocSession,
    val: &SessionReadValue,
    remap_keys: Option<&HashMap<String, String>>,
) -> DocResult<SessionValue> {
    match val {
        SessionReadValue::Any(any) => Ok(SessionValue::Any(match remap_keys {
            Some(id_map) => remap_any(any, id_map),
            None => any.clone(),
        })),
        SessionReadValue::Text(id) => Ok(SessionValue::Text(
            page.inner()
                .read_text_delta(&TypeTarget::Identity(id.clone()))?,
        )),
        SessionReadValue::Array(id) => {
            let items = page.inner().read_array(&TypeTarget::Identity(id.clone()))?;
            let mut out = Vec::with_capacity(items.len());
            for item in &items {
                out.push(clone_read_value(page, item, None)?);
            }
            Ok(SessionValue::Array(out))
        }
        SessionReadValue::Map(id) => {
            let entries = page.inner().read_map(&TypeTarget::Identity(id.clone()))?;
            let mut out = Vec::with_capacity(entries.len());
            for (k, v) in &entries {
                let next_k = remap_keys
                    .and_then(|map| map.get(k))
                    .cloned()
                    .unwrap_or_else(|| k.clone());
                out.push((next_k, clone_read_value(page, v, None)?));
            }
            Ok(SessionValue::Map(out))
        }
        _ => Ok(SessionValue::Any(Any::Null)),
    }
}

fn clone_surface_reference(
    page: &PageDocSession,
    val: &SessionReadValue,
    field: &str,
    id_map: &HashMap<String, String>,
) -> DocResult<SessionValue> {
    match val {
        SessionReadValue::Any(Any::Object(obj)) => Ok(SessionValue::Any(Any::Object(Box::new(
            obj.iter()
                .map(|(k, v)| {
                    let next_v = match (k.as_str(), v) {
                        (key, Any::String(old)) if key == field => {
                            Any::String(remap_id(id_map, old))
                        }
                        _ => v.clone(),
                    };
                    (k.clone(), next_v)
                })
                .collect(),
        )))),
        SessionReadValue::Map(id) => {
            let entries = page.inner().read_map(&TypeTarget::Identity(id.clone()))?;
            let mut out = Vec::with_capacity(entries.len());
            for (k, v) in &entries {
                let next_v = match (k.as_str(), v) {
                    (key, SessionReadValue::Any(Any::String(old))) if key == field => {
                        SessionValue::Any(Any::String(remap_id(id_map, old)))
                    }
                    _ => clone_read_value(page, v, None)?,
                };
                out.push((k.clone(), next_v));
            }
            Ok(SessionValue::Map(out))
        }
        other => clone_read_value(page, other, None),
    }
}

fn clone_mindmap_children(
    page: &PageDocSession,
    val: &SessionReadValue,
    id_map: &HashMap<String, String>,
) -> DocResult<SessionValue> {
    match val {
        SessionReadValue::Map(id) => {
            let entries = page.inner().read_map(&TypeTarget::Identity(id.clone()))?;
            let mut out = Vec::with_capacity(entries.len());
            for (id, detail) in &entries {
                out.push((
                    remap_id(id_map, id),
                    clone_surface_reference(page, detail, "parent", id_map)?,
                ));
            }
            Ok(SessionValue::Map(out))
        }
        SessionReadValue::Any(Any::Object(children)) => {
            Ok(SessionValue::Any(Any::Object(Box::new(
                children
                    .iter()
                    .map(|(id, detail)| {
                        let mut detail = detail.clone();
                        if let Any::Object(fields) = &mut detail
                            && let Some(Any::String(parent)) = fields.get_mut("parent")
                            && let Some(mapped) = id_map.get(parent)
                        {
                            parent.clone_from(mapped);
                        }
                        (remap_id(id_map, id), detail)
                    })
                    .collect(),
            ))))
        }
        other => clone_read_value(page, other, Some(id_map)),
    }
}

fn clone_surface_element(
    page: &PageDocSession,
    val: &SessionReadValue,
    id_map: &HashMap<String, String>,
) -> DocResult<SessionValue> {
    let SessionReadValue::Map(id) = val else {
        return clone_read_value(page, val, Some(id_map));
    };
    let entries = page.inner().read_map(&TypeTarget::Identity(id.clone()))?;
    let is_mindmap = entries.iter().any(|(key, value)| {
        key == "type"
            && matches!(value, SessionReadValue::Any(Any::String(kind)) if kind == "mindmap")
    });
    let mut out = Vec::with_capacity(entries.len());
    for (k, v) in &entries {
        let next = match (k.as_str(), v) {
            ("id", SessionReadValue::Any(Any::String(old))) => {
                SessionValue::Any(Any::String(remap_id(id_map, old)))
            }
            ("children", _) if is_mindmap => clone_mindmap_children(page, v, id_map)?,
            ("children", _) => clone_read_value(page, v, Some(id_map))?,
            ("source" | "target", _) => clone_surface_reference(page, v, "id", id_map)?,
            _ => clone_read_value(page, v, None)?,
        };
        out.push((k.clone(), next));
    }
    Ok(SessionValue::Map(out))
}

fn clone_surface_elements_prop(
    page: &PageDocSession,
    val: &SessionReadValue,
    id_map: &HashMap<String, String>,
) -> DocResult<SessionValue> {
    let SessionReadValue::Map(id) = val else {
        return clone_read_value(page, val, None);
    };
    let entries = page.inner().read_map(&TypeTarget::Identity(id.clone()))?;
    let mut out = Vec::with_capacity(entries.len());
    for (k, v) in &entries {
        let next = if k == "value" {
            if let SessionReadValue::Map(values_id) = v {
                let items = page
                    .inner()
                    .read_map(&TypeTarget::Identity(values_id.clone()))?;
                let mut cloned = Vec::with_capacity(items.len());
                for (elem_id, elem_val) in &items {
                    cloned.push((
                        remap_id(id_map, elem_id),
                        clone_surface_element(page, elem_val, id_map)?,
                    ));
                }
                SessionValue::Map(cloned)
            } else {
                clone_read_value(page, v, Some(id_map))?
            }
        } else {
            clone_read_value(page, v, None)?
        };
        out.push((k.clone(), next));
    }
    Ok(SessionValue::Map(out))
}

fn read_cloned_subtree(
    source: &PageDocSession,
    node: &BlockNode,
    id_map: &HashMap<String, String>,
) -> DocResult<ClonedBlock> {
    let new_id = id_map
        .get(&node.id)
        .cloned()
        .ok_or_else(|| DocError::InvalidState(format!("missing mapped id for {}", node.id)))?;
    let raw_entries = source.inner().read_map(&block_target(&node.id))?;
    let mut entries = Vec::with_capacity(raw_entries.len());
    for (k, v) in raw_entries {
        if k == "sys:id" {
            entries.push((k, SessionValue::Any(Any::String(new_id.clone()))));
        } else if k == "sys:children" {
            continue;
        } else if k == "prop:reference" {
            let next = match &v {
                SessionReadValue::Any(Any::String(old)) => {
                    SessionValue::Any(Any::String(remap_id(id_map, old)))
                }
                other => clone_read_value(source, other, None)?,
            };
            entries.push((k, next));
        } else if k == "prop:elements" {
            entries.push((k, clone_surface_elements_prop(source, &v, id_map)?));
        } else if k == "prop:cells" || k == "prop:childElementIds" {
            entries.push((k, clone_read_value(source, &v, Some(id_map))?));
        } else {
            entries.push((k, clone_read_value(source, &v, None)?));
        }
    }
    let mut children = Vec::with_capacity(node.children.len());
    for child in &node.children {
        children.push(read_cloned_subtree(source, child, id_map)?);
    }
    Ok(ClonedBlock {
        id: new_id,
        entries,
        children,
    })
}

fn write_cloned_subtree(
    page: &mut PageDocSession,
    blocks_target: &TypeTarget,
    node: ClonedBlock,
) -> DocResult<String> {
    let mut child_ids = Vec::with_capacity(node.children.len());
    for child in node.children {
        let cid = write_cloned_subtree(page, blocks_target, child)?;
        child_ids.push(SessionValue::Any(Any::String(cid)));
    }
    let mut entries = node.entries;
    entries.push(("sys:children".to_string(), SessionValue::Array(child_ids)));
    page.session
        .map_set(blocks_target, node.id.clone(), SessionValue::Map(entries))?;
    Ok(node.id)
}

impl PageDocSession {
    /// Replace all child block subtrees under this page's `affine:page` root with deep copies of
    /// `source`'s body subtrees, allocating fresh block/surface IDs while preserving this page's root title.
    pub fn clone_body_blocks_from(
        &mut self,
        source: &PageDocSession,
        fresh_id: &mut impl FnMut() -> String,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let source_snap = source.read_page_snapshot()?;
        let Some(source_root) = source_snap.root.as_ref() else {
            return Ok(None);
        };
        if source_root.children.is_empty() {
            return Ok(None);
        }
        let target_snap = self.read_page_snapshot()?;
        let Some(target_root) = target_snap.root.as_ref() else {
            return Err(DocError::InvalidState(
                "target page has no root block".into(),
            ));
        };
        let target_root_id = target_root.id.clone();
        let existing_children: Vec<String> =
            target_root.children.iter().map(|c| c.id.clone()).collect();

        let mut id_map = HashMap::new();
        for child in &source_root.children {
            for node in child.walk() {
                id_map.insert(node.id.clone(), fresh_id());
                if let BlockContent::Surface { elements, .. } = &node.content {
                    for el in elements {
                        id_map.entry(el.id.clone()).or_insert_with(&mut *fresh_id);
                    }
                }
            }
        }
        let mut cloned_roots = Vec::with_capacity(source_root.children.len());
        for child in &source_root.children {
            cloned_roots.push(read_cloned_subtree(source, child, &id_map)?);
        }

        let (mut graph, dup_parents) = self.child_graph_with_dups()?;
        let root_had_dups = dup_parents.contains(&target_root_id);
        graph.insert(target_root_id.clone(), Vec::new());
        let candidates = descendants(&graph, existing_children);
        let external = graph
            .iter()
            .filter(|(id, _)| !candidates.contains(*id))
            .flat_map(|(_, children)| {
                children
                    .iter()
                    .filter(|id| candidates.contains(*id))
                    .cloned()
            });
        let retained = descendants(&graph, external);
        let delete_ids: Vec<String> = candidates.difference(&retained).cloned().collect();

        self.structural_edit(now_ms, move |page| {
            let blocks_target = TypeTarget::Path(TypePath::root("blocks"));
            let root_children_target = TypeTarget::Path(
                TypePath::root("blocks")
                    .key(&target_root_id)
                    .key("sys:children"),
            );
            if root_had_dups {
                page.dedup_children_in_tx(&target_root_id)?;
            }
            let existing_len = page.session.read_array(&root_children_target)?.len() as u64;
            if existing_len > 0 {
                page.session
                    .array_remove(&root_children_target, 0, existing_len)?;
            }
            for id in &delete_ids {
                page.session.map_remove(&blocks_target, id)?;
            }
            let mut root_ids = Vec::with_capacity(cloned_roots.len());
            for node in cloned_roots {
                let id = write_cloned_subtree(page, &blocks_target, node)?;
                root_ids.push(SessionValue::Any(Any::String(id)));
            }
            page.session
                .array_insert(&root_children_target, 0, root_ids)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::BlockSpec;

    #[test]
    fn cloning_frame_and_surface_ref_remaps_reference_and_undoes_in_one_step() {
        let mut tpl = PageDocSession::new("tpl", 1).expect("tpl");
        tpl.add_block(
            "root".to_string(),
            BlockSpec::Page {
                title: "Tpl".to_string(),
            },
            None,
            None,
            10,
        )
        .expect("page");
        tpl.add_block(
            "surface-1".to_string(),
            BlockSpec::Surface,
            Some("root"),
            None,
            11,
        )
        .expect("surface");
        tpl.add_block(
            "frame-1".to_string(),
            BlockSpec::Frame {
                title: "Hero Frame".to_string(),
                xywh: Some("[0,0,400,300]".to_string()),
                presentation_index: Some("a0".to_string()),
            },
            Some("surface-1"),
            None,
            12,
        )
        .expect("frame");
        tpl.add_block(
            "note-1".to_string(),
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            13,
        )
        .expect("note");
        tpl.add_block(
            "sref-1".to_string(),
            BlockSpec::SurfaceRef {
                reference: "frame-1".to_string(),
                ref_flavour: "affine:frame".to_string(),
                caption: "Hero".to_string(),
            },
            Some("note-1"),
            None,
            14,
        )
        .expect("surface-ref");

        let mut target = PageDocSession::new("target", 2).expect("target");
        target
            .add_block(
                "target-root".to_string(),
                BlockSpec::Page {
                    title: "Daily".to_string(),
                },
                None,
                None,
                20,
            )
            .expect("target page");
        target
            .add_block(
                "initial-note".to_string(),
                BlockSpec::Note { xywh: None },
                Some("target-root"),
                None,
                21,
            )
            .expect("initial note");

        let mut seq = 100usize;
        let commit = target
            .clone_body_blocks_from(
                &tpl,
                &mut || {
                    seq += 1;
                    format!("cloned-{seq}")
                },
                30,
            )
            .expect("clone")
            .expect("commit");
        assert!(!commit.update.is_empty());

        let snap = target.read_page_snapshot().expect("snap");
        let root = snap.root.as_ref().expect("root");
        let cloned_frame = root
            .children
            .iter()
            .flat_map(|c| c.walk())
            .find(|n| matches!(n.content, BlockContent::Frame { .. }))
            .expect("cloned frame");
        assert_ne!(cloned_frame.id, "frame-1");
        let cloned_ref = root
            .children
            .iter()
            .flat_map(|c| c.walk())
            .find_map(|n| match &n.content {
                BlockContent::SurfaceRef { reference, .. } => {
                    Some((n.id.clone(), reference.clone()))
                }
                _ => None,
            })
            .expect("cloned surface-ref");
        assert_ne!(cloned_ref.0, "sref-1");
        assert_eq!(cloned_ref.1, cloned_frame.id);

        // Cold reopen still resolves SurfaceRef -> Frame.
        let bytes = target.encode_update_v1().expect("encode");
        let mut reopened = PageDocSession::new("target", 3).expect("reopen");
        reopened.apply_remote_update_v1(&bytes).expect("apply");
        let reopened_snap = reopened.read_page_snapshot().expect("reopen snap");
        let reopened_root = reopened_snap.root.as_ref().expect("reopen root");
        let reopened_frame = reopened_root
            .children
            .iter()
            .flat_map(|c| c.walk())
            .find(|n| matches!(n.content, BlockContent::Frame { .. }))
            .expect("reopened frame");
        let reopened_ref = reopened_root
            .children
            .iter()
            .flat_map(|c| c.walk())
            .find_map(|n| match &n.content {
                BlockContent::SurfaceRef { reference, .. } => Some(reference.clone()),
                _ => None,
            })
            .expect("reopened ref");
        assert_eq!(reopened_ref, reopened_frame.id);

        // Single undo restores the pre-clone subtree in one step.
        assert!(target.undo().expect("undo").is_some());
        let after_undo = target.read_page_snapshot().expect("undo snap");
        let undo_root = after_undo.root.as_ref().expect("undo root");
        let undo_child_ids: Vec<&str> = undo_root.children.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(undo_child_ids, vec!["initial-note"]);
    }
}
