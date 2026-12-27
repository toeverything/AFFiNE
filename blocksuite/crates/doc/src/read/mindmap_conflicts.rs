//! Resolve duplicate mindmap memberships in the typed surface projection.

use std::collections::HashMap;

use super::{BlockContent, SurfaceElementKind};

pub(super) fn project_mindmap_owners(content: &mut BlockContent) {
    let BlockContent::Surface { elements, .. } = content else {
        return;
    };
    let maps = elements.iter().enumerate().filter_map(|(index, element)| {
        let SurfaceElementKind::Mindmap(map) = &element.kind else {
            return None;
        };
        Some((index, element.id.as_str(), map))
    });
    if maps.clone().nth(1).is_none() {
        return;
    }
    let mut winners = HashMap::new();
    let mut duplicates = Vec::new();
    for (index, map_id, map) in maps {
        for node_id in map.nodes.keys() {
            let owner = winners.entry(node_id.as_str()).or_insert((index, map_id));
            if owner.0 != index {
                // Compare map identities so update order and z-order cannot change ownership.
                if map_id < owner.1 {
                    duplicates.push((owner.0, node_id.clone()));
                    *owner = (index, map_id);
                } else {
                    duplicates.push((index, node_id.clone()));
                }
            }
        }
    }
    for (index, node_id) in duplicates {
        if let SurfaceElementKind::Mindmap(map) = &mut elements[index].kind {
            map.nodes.remove(&node_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        read::{BlockContent, PageSnapshot, SurfaceElement, SurfaceElementKind},
        schema::{BlockSpec, MindmapNodeSpec, SurfaceElementSpec},
        session::PageDocSession,
    };

    fn node(index: &str, parent: Option<&str>) -> MindmapNodeSpec {
        MindmapNodeSpec {
            index: index.into(),
            parent: parent.map(str::to_owned),
            collapsed: false,
        }
    }

    fn move_branch(page: &mut PageDocSession, source: &str, to: &str) -> Vec<u8> {
        let root = format!("{to}-root");
        let upserts = [
            ("branch".into(), node("a1", Some(&root))),
            ("leaf".into(), node("a2", Some("branch"))),
        ];
        let removes = ["branch".into(), "leaf".into()];
        page.structural_edit(1000, |page| {
            page.apply_mindmap_children_delta("surface", source, &[], &removes)?;
            page.apply_mindmap_children_delta("surface", to, &upserts, &[])
        })
        .unwrap()
        .unwrap()
        .update
    }

    fn elements(snapshot: &PageSnapshot) -> &[SurfaceElement] {
        let surface = snapshot.block("surface").unwrap();
        let BlockContent::Surface { elements, .. } = &surface.content else {
            panic!("expected surface");
        };
        elements
    }

    fn assert_owners(page: &PageDocSession, wire: &[&str], projected: &str) {
        let bytes = page.encode_update_v1().unwrap();
        let cached = page.read_page_snapshot().unwrap();
        let cold = page.read_page_snapshot_uncached().unwrap();
        for snapshot in [&cached, &cold] {
            for node in ["branch", "leaf"] {
                let raw: Vec<_> = elements(snapshot)
                    .iter()
                    .filter(|element| element.props["children"].get(node).is_some())
                    .map(|e| e.id.as_str())
                    .collect();
                assert_eq!(raw, wire);
                let typed: Vec<_> = elements(snapshot)
                    .iter()
                    .filter(|element| {
                        matches!(&element.kind, SurfaceElementKind::Mindmap(map) if map.nodes.contains_key(node))
                    })
                    .map(|e| e.id.as_str())
                    .collect();
                assert_eq!(typed, [projected]);
            }
        }
        assert_eq!(page.encode_update_v1().unwrap(), bytes);
    }

    fn seeded_document(source: &str) -> PageDocSession {
        let mut seed = PageDocSession::new("mindmap-concurrent-reparent", 101).unwrap();
        seed.add_block(
            "root",
            BlockSpec::Page {
                title: "Mindmap".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        seed.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        for (id, index) in [("dest-b", "a0"), ("dest-c", "a1"), (source, "a2")] {
            let root = format!("{id}-root");
            let mut children = vec![(root.clone(), node("a0", None))];
            if id == source {
                children.extend([
                    ("branch".into(), node("a1", Some(&root))),
                    ("leaf".into(), node("a2", Some("branch"))),
                ]);
            }
            seed.add_surface_element(
                "surface",
                id,
                index,
                SurfaceElementSpec::Mindmap {
                    seed: 1,
                    style: 1,
                    layout_type: 0,
                    children,
                },
                3,
            )
            .unwrap();
        }
        seed
    }

    #[test]
    fn mindmap_concurrent_reparents_project_one_owner_and_keep_wire_memberships_on_undo() {
        for source in ["a-source", "z-source"] {
            let seed = seeded_document(source);
            let initial = seed.encode_update_v1().unwrap();
            for (local, remote) in [("dest-b", "dest-c"), ("dest-c", "dest-b")] {
                let mut a = PageDocSession::new(seed.guid(), 201).unwrap();
                let mut b = PageDocSession::new(seed.guid(), 301).unwrap();
                a.apply_remote_update_v1(&initial).unwrap();
                b.apply_remote_update_v1(&initial).unwrap();
                let ua = move_branch(&mut a, source, local);
                let ub = move_branch(&mut b, source, remote);
                assert_owners(&a, &[local], local);
                assert_owners(&b, &[remote], remote);
                a.apply_remote_update_v1(&ub).unwrap();
                b.apply_remote_update_v1(&ua).unwrap();
                assert_owners(&a, &["dest-b", "dest-c"], "dest-b");
                assert_owners(&b, &["dest-b", "dest-c"], "dest-b");

                let undo = a.undo().unwrap().unwrap();
                b.apply_remote_update_v1(&undo.update).unwrap();
                // Yjs Undo also restores the source membership. Both live claims remain
                // on the wire, and every reader uses the same stable map-ID order.
                let wire = [remote, source];
                let projected = remote.min(source);
                assert_owners(&a, &wire, projected);
                assert_owners(&b, &wire, projected);
                let mut joined = PageDocSession::new(seed.guid(), 401).unwrap();
                joined
                    .apply_remote_update_v1(&a.encode_update_v1().unwrap())
                    .unwrap();
                assert_owners(&joined, &wire, projected);
            }
        }
    }
}
