//! Incremental `Y.Map` entry mutations for `mindmap` surface element `children`.

use y_octo::{AHashMap, Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

use crate::{DocResult, schema::MindmapNodeSpec};

use super::{PageCommit, PageDocSession};

fn encode_mindmap_node_detail(detail: &MindmapNodeSpec) -> SessionValue {
    let mut dmap = AHashMap::default();
    dmap.insert("index".to_string(), Any::String(detail.index.clone()));
    if let Some(parent) = &detail.parent {
        dmap.insert("parent".to_string(), Any::String(parent.clone()));
    }
    if detail.collapsed {
        dmap.insert("collapsed".to_string(), Any::True);
    }
    SessionValue::Any(Any::Object(Box::new(dmap)))
}

impl PageDocSession {
    /// Incrementally upsert and/or remove individual child keys in a `mindmap` surface element's
    /// nested `"children"` `Y.Map` without ever replacing the `Y.Map` container itself.
    ///
    /// Preserves concurrent multi-replica child additions and BlockSuite `mindmap.children.observe`.
    /// Intended for callers already inside a `structural_edit` transaction.
    pub fn apply_mindmap_children_delta(
        &mut self,
        surface_block_id: &str,
        mindmap_id: &str,
        upserts: &[(String, MindmapNodeSpec)],
        removes: &[String],
    ) -> DocResult<()> {
        if upserts.is_empty() && removes.is_empty() {
            return Ok(());
        }
        let elem_target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(surface_block_id)
                .key("prop:elements")
                .key("value")
                .key(mindmap_id),
        );
        match self.session.get_map_value(&elem_target, "children")? {
            Some(SessionReadValue::Map(map_id)) => {
                let target = TypeTarget::Identity(map_id);
                for id in removes {
                    let _ = self.session.map_remove(&target, id);
                }
                for (id, detail) in upserts {
                    self.session.map_set(
                        &target,
                        id.clone(),
                        encode_mindmap_node_detail(detail),
                    )?;
                }
            }
            Some(SessionReadValue::Any(Any::Object(obj))) => {
                // Upgrade a legacy plain-object `children` field into a real nested `Y.Map`.
                let mut entries: Vec<(String, SessionValue)> = obj
                    .into_iter()
                    .filter(|(k, _)| {
                        !removes.iter().any(|r| r == k) && !upserts.iter().any(|(u, _)| u == k)
                    })
                    .map(|(k, v)| (k, SessionValue::Any(v)))
                    .collect();
                for (id, detail) in upserts {
                    entries.push((id.clone(), encode_mindmap_node_detail(detail)));
                }
                self.session.map_set(
                    &elem_target,
                    "children".into(),
                    SessionValue::Map(entries),
                )?;
            }
            _ if !upserts.is_empty() => {
                let entries: Vec<(String, SessionValue)> = upserts
                    .iter()
                    .map(|(id, detail)| (id.clone(), encode_mindmap_node_detail(detail)))
                    .collect();
                self.session.map_set(
                    &elem_target,
                    "children".into(),
                    SessionValue::Map(entries),
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Incrementally upsert and/or remove entries in a `mindmap` surface element's `"children"`
    /// `Y.Map` inside a single tracked `structural_edit` transaction.
    pub fn update_mindmap_children(
        &mut self,
        surface_block_id: &str,
        mindmap_id: &str,
        upserts: &[(String, MindmapNodeSpec)],
        removes: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let surface_block_id = surface_block_id.to_string();
        let mindmap_id = mindmap_id.to_string();
        let upserts = upserts.to_vec();
        let removes = removes.to_vec();
        self.structural_edit(now_ms, move |page| {
            page.apply_mindmap_children_delta(&surface_block_id, &mindmap_id, &upserts, &removes)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        read::{BlockContent, SurfaceElementKind},
        schema::{BlockSpec, SurfaceElementSpec},
    };

    #[test]
    fn mindmap_children_incremental_ymap_preserves_concurrent_additions() {
        let mut a = PageDocSession::new("doc:mm-concurrent", 101).unwrap();
        a.add_block(
            "root",
            BlockSpec::Page {
                title: "Mindmap".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        a.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        a.add_surface_element(
            "surf",
            "mm-1",
            "a0",
            SurfaceElementSpec::Mindmap {
                seed: 7,
                style: 1,
                layout_type: 0,
                children: vec![(
                    "mm-root".into(),
                    MindmapNodeSpec {
                        index: "a0".into(),
                        parent: None,
                        collapsed: false,
                    },
                )],
            },
            3,
        )
        .unwrap();

        let init = a.encode_update_v1().unwrap();
        let mut b = PageDocSession::new("doc:mm-concurrent", 202).unwrap();
        b.apply_remote_update_v1(&init).unwrap();

        // Replica A and Replica B concurrently insert different children into `mm-1.children`.
        a.update_mindmap_children(
            "surf",
            "mm-1",
            &[(
                "native-child".into(),
                MindmapNodeSpec {
                    index: "a1".into(),
                    parent: Some("mm-root".into()),
                    collapsed: false,
                },
            )],
            &[],
            10,
        )
        .unwrap();
        b.update_mindmap_children(
            "surf",
            "mm-1",
            &[(
                "web-child".into(),
                MindmapNodeSpec {
                    index: "a2".into(),
                    parent: Some("mm-root".into()),
                    collapsed: false,
                },
            )],
            &[],
            11,
        )
        .unwrap();

        let ua = a.encode_update_v1().unwrap();
        let ub = b.encode_update_v1().unwrap();
        a.apply_remote_update_v1(&ub).unwrap();
        b.apply_remote_update_v1(&ua).unwrap();

        // Both children survive in both replicas, and `children` remains a `Y.Map`.
        for peer in [&a, &b] {
            let elem_target = TypeTarget::Path(
                TypePath::root("blocks")
                    .key("surf")
                    .key("prop:elements")
                    .key("value")
                    .key("mm-1"),
            );
            assert!(
                matches!(
                    peer.session
                        .get_map_value(&elem_target, "children")
                        .unwrap(),
                    Some(SessionReadValue::Map(_))
                ),
                "mindmap.children must remain a Y.Map"
            );
            let snap = peer.read_page_snapshot().unwrap();
            let BlockContent::Surface { elements, .. } = &snap.block("surf").unwrap().content
            else {
                panic!("expected surface");
            };
            let SurfaceElementKind::Mindmap(mm) = &elements[0].kind else {
                panic!("expected mindmap");
            };
            assert!(mm.nodes.contains_key("mm-root"));
            assert!(mm.nodes.contains_key("native-child"));
            assert!(mm.nodes.contains_key("web-child"));
        }
    }
}
