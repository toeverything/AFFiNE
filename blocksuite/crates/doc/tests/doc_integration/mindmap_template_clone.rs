use blocksuite_playground_doc::{
    read::{BlockContent, SurfaceElementKind},
    schema::{BlockSpec, MindmapNodeSpec, SurfaceElementSpec},
    session::PageDocSession,
};

#[test]
fn cloning_a_mindmap_remaps_its_parent_and_one_undo_restores_the_body() {
    let mut source = PageDocSession::new("template", 1).expect("source");
    source
        .add_block(
            "source-root",
            BlockSpec::Page {
                title: "Template".into(),
            },
            None,
            None,
            1,
        )
        .expect("source root");
    source
        .add_block(
            "source-surface",
            BlockSpec::Surface,
            Some("source-root"),
            None,
            2,
        )
        .expect("source surface");
    for (id, index) in [("root-shape", "a1"), ("branch-shape", "a2")] {
        source
            .add_surface_element(
                "source-surface",
                id,
                index,
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[0,0,100,50]".into(),
                    seed: 1,
                    filled: true,
                    text: Some(id.into()),
                },
                3,
            )
            .expect("node shape");
    }
    source
        .add_surface_element(
            "source-surface",
            "map",
            "a0",
            SurfaceElementSpec::Mindmap {
                seed: 1,
                style: 1,
                layout_type: 0,
                children: vec![
                    (
                        "root-shape".into(),
                        MindmapNodeSpec {
                            index: "a0".into(),
                            parent: None,
                            collapsed: false,
                        },
                    ),
                    (
                        "branch-shape".into(),
                        MindmapNodeSpec {
                            index: "a1".into(),
                            parent: Some("root-shape".into()),
                            collapsed: true,
                        },
                    ),
                ],
            },
            4,
        )
        .expect("mindmap");
    let source_before = source.read_page_snapshot().expect("original template");

    let mut target = PageDocSession::new("target", 2).expect("target");
    target
        .add_block(
            "target-root",
            BlockSpec::Page {
                title: "New Page".into(),
            },
            None,
            None,
            1,
        )
        .expect("target root");
    target
        .add_block(
            "initial-note",
            BlockSpec::Note { xywh: None },
            Some("target-root"),
            None,
            2,
        )
        .expect("initial note");
    let target_before = target.read_page_snapshot().expect("original target");
    let mut ids = 0;
    assert!(
        target
            .clone_body_blocks_from(
                &source,
                &mut || {
                    ids += 1;
                    format!("copy-{ids}")
                },
                3
            )
            .expect("clone")
            .is_some()
    );

    let cloned = target.read_page_snapshot().expect("cloned target");
    let block = &cloned.root.as_ref().expect("target root").children[0];
    let BlockContent::Surface { elements, .. } = &block.content else {
        panic!("expected a cloned surface");
    };
    let mindmap = elements
        .iter()
        .find_map(|element| match &element.kind {
            SurfaceElementKind::Mindmap(mindmap) => Some(mindmap),
            _ => None,
        })
        .expect("cloned mindmap");
    assert_eq!(mindmap.nodes.len(), 2);
    let (root, _) = mindmap
        .nodes
        .iter()
        .find(|(_, node)| node.index == "a0")
        .expect("root");
    let (branch, detail) = mindmap
        .nodes
        .iter()
        .find(|(_, node)| node.index == "a1")
        .expect("branch");
    assert_ne!(root, "root-shape");
    assert_ne!(branch, "branch-shape");
    for id in [root, branch] {
        assert!(elements.iter().any(|element| &element.id == id));
    }
    assert_eq!(detail.parent.as_ref(), Some(root));
    assert!(detail.collapsed);
    assert_eq!(
        source.read_page_snapshot().expect("template after clone"),
        source_before
    );
    assert!(target.undo().expect("undo clone").is_some());
    assert_eq!(
        target.read_page_snapshot().expect("target after one undo"),
        target_before
    );
}
