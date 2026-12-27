use affine_desktop::{DesktopDocStore, doc_store::TemplateDocSettings};
use affine_store::directory::DocMode;
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot, SurfaceElementKind},
    schema::{MindmapNodeSpec, SurfaceElementSpec},
    session::PageDocSession,
    try_random_client_id,
};

fn mindmap_edges(snapshot: &PageSnapshot) -> (&str, &str) {
    let (elements, mindmap) = snapshot
        .root
        .as_ref()
        .expect("page root")
        .walk()
        .find_map(|block| {
            let BlockContent::Surface { elements, .. } = &block.content else {
                return None;
            };
            elements.iter().find_map(|element| match &element.kind {
                SurfaceElementKind::Mindmap(mindmap) => Some((elements, mindmap)),
                _ => None,
            })
        })
        .expect("mindmap");
    assert_eq!(mindmap.nodes.len(), 2);
    let (root, _) = mindmap
        .nodes
        .iter()
        .find(|(_, node)| node.parent.is_none())
        .expect("mindmap root");
    let (branch, detail) = mindmap
        .nodes
        .iter()
        .find(|(_, node)| node.parent.is_some())
        .expect("mindmap branch");
    assert_eq!(detail.parent.as_ref(), Some(root));
    for id in [root, branch] {
        assert!(elements.iter().any(|element| &element.id == id));
    }
    (root, branch)
}

#[test]
fn page_and_journal_template_mindmaps_keep_their_branches_after_backup_reopen() {
    const TODAY: &str = "2026-12-02";
    const JOURNAL_DATE: &str = "2026-12-03";
    const NOW: i64 = 1_764_400_000;
    let mut store = DesktopDocStore::seed_showcase(TODAY);
    let template = store.create_doc("Mind Map Template", DocMode::Page, None, NOW);
    let entry = store.get_doc(&template).expect("template entry");
    let surface = entry.surface_id.clone();
    let seed = entry
        .try_session()
        .unwrap()
        .encode_update_v1()
        .expect("template bytes");
    let mut editor =
        PageDocSession::new(&template, try_random_client_id().expect("editor client ID"))
            .expect("template editor");
    editor.apply_remote_update_v1(&seed).expect("load template");
    let before = editor
        .encode_state_vector_v1()
        .expect("template state vector");
    for (id, index) in [("template-root", "a1"), ("template-branch", "a2")] {
        editor
            .add_surface_element(
                &surface,
                id,
                index,
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[0,0,100,50]".into(),
                    seed: 1,
                    filled: true,
                    text: None,
                },
                (NOW + 1) as u64,
            )
            .expect("add node shape");
    }
    editor
        .add_surface_element(
            &surface,
            "template-map",
            "a0",
            SurfaceElementSpec::Mindmap {
                seed: 1,
                style: 1,
                layout_type: 0,
                children: vec![
                    (
                        "template-root".into(),
                        MindmapNodeSpec {
                            index: "a0".into(),
                            parent: None,
                            collapsed: false,
                        },
                    ),
                    (
                        "template-branch".into(),
                        MindmapNodeSpec {
                            index: "a1".into(),
                            parent: Some("template-root".into()),
                            collapsed: false,
                        },
                    ),
                ],
            },
            (NOW + 2) as u64,
        )
        .expect("add mindmap");
    let update = editor.encode_diff_v1(&before).expect("template edit");
    assert!(store.apply_remote_doc_update(&template, &update));
    assert!(store.set_doc_is_template(&template, true));
    assert!(store.set_template_settings(TemplateDocSettings {
        enable_page_template: true,
        page_template_id: Some(template.clone()),
        journal_template_id: Some(template.clone()),
    }));

    let page = store.create_doc("New Page", DocMode::Page, None, NOW + 3);
    let journal = store.open_or_create_journal(JOURNAL_DATE, NOW + 4);
    assert_eq!(
        store
            .get_doc(&journal)
            .expect("journal")
            .meta
            .journal_date
            .as_deref(),
        Some(JOURNAL_DATE)
    );
    let original_edges = ("template-root", "template-branch");
    assert_eq!(
        mindmap_edges(&store.get_doc(&template).expect("template").snapshot()),
        original_edges
    );
    let copies = [&page, &journal].map(|id| {
        let (root, branch) = mindmap_edges(&store.get_doc(id).expect("cloned doc").snapshot());
        assert_ne!(root, original_edges.0);
        assert_ne!(branch, original_edges.1);
        (root.to_owned(), branch.to_owned())
    });
    assert_ne!(copies[0], copies[1]);

    let backup = store
        .export_workspace_backup(NOW + 5)
        .expect("export workspace");
    let nonce = try_random_client_id().expect("backup file ID");
    let path = std::env::temp_dir().join(format!("affine-mindmap-template-{nonce}.affine"));
    std::fs::write(&path, backup.bytes).expect("write backup");
    let (mut reopened, _) = DesktopDocStore::open_sqlite_file(&path).expect("open backup");
    for (id, expected) in [
        (&template, original_edges),
        (&page, (copies[0].0.as_str(), copies[0].1.as_str())),
        (&journal, (copies[1].0.as_str(), copies[1].1.as_str())),
    ] {
        reopened
            .ensure_doc_hydrated(id)
            .expect("hydrate from backup");
        assert_eq!(
            mindmap_edges(&reopened.get_doc(id).expect("reopened doc").snapshot()),
            expected
        );
    }
    drop(reopened);
    std::fs::remove_file(path).expect("remove backup");
}
