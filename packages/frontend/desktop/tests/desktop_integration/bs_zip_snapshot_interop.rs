use std::{collections::BTreeMap, fs, path::PathBuf};

use affine_store::{
    blob::{compute_blob_key, compute_sha256_hex},
    directory::DocMode,
};
use anyhow::{Context as _, Result, bail};
use blocksuite_playground_doc::{
    crdt_v1::read_validated_snapshot_v1,
    read::{BlockContent, SurfaceElementKind},
    refs::extract_outbound_doc_refs,
    session::PageDocSession,
};
use serde_json::{Value, json};

#[path = "../../src/import_export/compat_bs_zip_v1.rs"]
mod compat_bs_zip_v1;
#[path = "../../src/import_export/image_mime.rs"]
mod image_mime;
#[path = "../../src/import_export/mini_zip.rs"]
mod mini_zip;
#[path = "../../src/import_export/portable.rs"]
mod portable;

use portable::{PortableBlob, PortableDoc, PortableDocBundle, SnapshotKind, snapshot_kind};

const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

fn fixture(path: &str) -> Result<Vec<u8>> {
    let frontend = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    Ok(fs::read(frontend.join(path))?)
}

#[test]
fn official_onboarding_rewrites_references_and_keeps_all_19_asset_bytes() -> Result<()> {
    let input = fixture("templates/onboarding/onboarding.zip")?;
    let first = compat_bs_zip_v1::decode(&input, 1)?;
    let second = compat_bs_zip_v1::decode(&input, 1)?;
    assert!(first.docs.iter().all(|first_doc| {
        second
            .docs
            .iter()
            .all(|second_doc| first_doc.id != second_doc.id)
    }));
    for bundle in [first, second] {
        assert_eq!(bundle.docs.len(), 2);
        let pages = bundle
            .docs
            .iter()
            .map(|doc| read_validated_snapshot_v1(&doc.id, &doc.update_v1))
            .collect::<Result<Vec<_>, _>>()?;
        assert!(pages[0].title().starts_with("Getting Started"));
        assert_eq!(pages[1].title(), "How to use folder and Tags");
        let refs = extract_outbound_doc_refs(&pages[0]);
        assert!(
            refs.iter()
                .any(|edge| edge.target_doc_id == bundle.docs[1].id)
        );
        assert!(refs.iter().all(|edge| edge.target_doc_id != "kV_wO0ALWs"));

        let mut actual = bundle
            .blobs
            .iter()
            .map(|(key, asset)| {
                assert_eq!(key, &compute_blob_key(&asset.bytes));
                (compute_sha256_hex(&asset.bytes), asset.bytes.len())
            })
            .collect::<Vec<_>>();
        actual.sort_unstable();
        let mut expected = ONBOARDING_ASSETS.map(|(sha, len)| (sha.to_owned(), len));
        expected.sort_unstable();
        assert_eq!(actual, expected);
    }
    Ok(())
}

#[test]
fn official_flowchart_opens_with_legacy_surface_labels_and_optional_metadata() -> Result<()> {
    let input = fixture("templates/edgeless-snapshot/Brainstorming/Flowchart.zip")?;
    let bundle = compat_bs_zip_v1::decode(&input, 1)?;
    assert!(bundle.blobs.is_empty());
    assert_eq!(bundle.docs.len(), 1);
    let doc = &bundle.docs[0];
    assert_eq!(doc.mode, DocMode::Edgeless);
    let page = read_validated_snapshot_v1(&doc.id, &doc.update_v1)?;
    let root = page.root.context("Flowchart page")?;
    assert!(root.walk().any(|node| match &node.content {
        BlockContent::Surface { elements, .. } => elements.iter().any(|element| {
            matches!(&element.kind, SurfaceElementKind::Shape(shape) if shape.text.plain == "Action")
        }),
        _ => false,
    }));
    Ok(())
}

fn doc_archive() -> Result<Vec<u8>> {
    let block = |id: &str, flavour: &str, props: Value, children: Vec<Value>| json!({"type":"block", "id":id, "flavour":flavour, "version":1, "props":props, "children":children});
    let blocks = block(
        "root",
        "affine:page",
        json!({
            "title":{"$blocksuite:internal:text$":true,"delta":[{"insert":"Board"}]}
        }),
        vec![block(
            "note",
            "affine:note",
            json!({}),
            vec![
                block(
                    "image",
                    "affine:image",
                    json!({"sourceId":"original-image"}),
                    vec![],
                ),
                block(
                    "pdf",
                    "affine:attachment",
                    json!({"sourceId":"/original-pdf","name":"sample.pdf","type":"application/pdf"}),
                    vec![],
                ),
                block(
                    "ref",
                    "affine:embed-linked-doc",
                    json!({"pageId":"original-doc"}),
                    vec![],
                ),
            ],
        )],
    );
    mini_zip::write(vec![
        (
            "Board.snapshot.json".into(),
            serde_json::to_vec(&json!({
                "type":"page", "meta":{"id":"original-doc","title":"Board","createDate":123,"tags":[]}, "blocks": blocks
            }))?,
        ),
        (
            "assets/original-image.png".into(),
            b"\x89PNG\r\n\x1a\nTest image bytes".to_vec(),
        ),
        (
            "assets/original-pdf.pdf".into(),
            b"%PDF-1.7 Test PDF bytes".to_vec(),
        ),
    ])
}

#[test]
fn rust_export_preserves_snapshot_shape_images_attachments_and_links() -> Result<()> {
    let first = compat_bs_zip_v1::decode(&doc_archive()?, 1)?;
    let doc = &first.docs[0];
    assert_eq!(doc.mode, DocMode::Page);
    let mut session = PageDocSession::new(&doc.id, doc.client)?;
    session.apply_remote_update_v1(&doc.update_v1)?;
    let page = session.read_page_snapshot()?;
    let root = page.root.as_ref().context("Board root")?;
    let exported = compat_bs_zip_v1::encode(&session, root, "Board", 123, &[], |key| {
        first.blobs.get(key).map(|blob| blob.bytes.clone())
    })?;
    let entries = mini_zip::read(&exported)?;
    assert_eq!(entries.len(), 3);
    let (path, payload) = &entries[0];
    let json: Value = serde_json::from_slice(payload)?;
    assert!(path.ends_with(".snapshot.json"));
    assert_eq!(json["type"], "page");
    assert_eq!(json["meta"]["id"], doc.id);
    assert_eq!(json["meta"]["createDate"], 123);
    assert_eq!(json["blocks"]["type"], "block");
    assert!(
        entries
            .iter()
            .skip(1)
            .all(|(path, _)| path.starts_with("assets/"))
    );

    let second = compat_bs_zip_v1::decode(&exported, 1)?;
    let third = compat_bs_zip_v1::decode(&exported, 1)?;
    assert_ne!(first.docs[0].id, second.docs[0].id);
    assert_ne!(second.docs[0].id, third.docs[0].id);
    for imported in [second, third] {
        for (key, asset) in &first.blobs {
            assert_eq!(imported.blobs[key].bytes, asset.bytes);
        }
        let doc = &imported.docs[0];
        let page = read_validated_snapshot_v1(&doc.id, &doc.update_v1)?;
        let root = page.root.as_ref().context("Board root")?;
        assert!(
            root.walk()
                .any(|node| node.props.get("prop:pageId").and_then(Value::as_str)
                    == Some(doc.id.as_str()))
        );
    }
    Ok(())
}

#[test]
fn invalid_payloads_fail_before_commit() -> Result<()> {
    let original = doc_archive()?;
    let central = original
        .windows(4)
        .position(|bytes| bytes == b"PK\x01\x02")
        .context("Directory")?;
    let mut crc = original.clone();
    crc[central + 16] ^= 1;
    crc[14] ^= 1;
    let mut limit = original.clone();
    limit[central + 24..central + 28].copy_from_slice(&((MAX_FILE_BYTES + 1) as u32).to_le_bytes());
    let mut link = original.clone();
    link[central + 41] = 0xa0;
    let mut traversal = mini_zip::write(vec![("aok/doc.txt".into(), vec![])])?;
    for index in [30, 30 + 11 + 46] {
        traversal[index..index + 3].copy_from_slice(b"../");
    }
    let missing = mini_zip::write(
        mini_zip::read(&original)?
            .into_iter()
            .filter_map(|(path, data)| (!path.ends_with(".pdf")).then(|| (path.to_owned(), data)))
            .collect(),
    )?;
    for (name, bytes) in [
        ("checksum", crc),
        ("size limit", limit),
        ("symbolic link", link),
        ("path traversal", traversal),
        ("missing asset", missing),
    ] {
        assert!(compat_bs_zip_v1::decode(&bytes, 1).is_err(), "{name}");
    }
    Ok(())
}

#[test]
fn snapshot_input_accepts_only_sqlite_and_zip_magic_bytes() -> Result<()> {
    assert_eq!(
        snapshot_kind(&fixture("native/__tests__/fixtures/test01.affine")?),
        SnapshotKind::WorkspaceDb
    );
    assert_eq!(snapshot_kind(&doc_archive()?), SnapshotKind::Zip);
    assert_eq!(
        snapshot_kind(br#"{"version":1,"update_v1":"AAA="}"#),
        SnapshotKind::Unsupported
    );
    Ok(())
}

#[test]
fn a_failed_document_write_keeps_existing_blobs_and_discards_new_documents() -> Result<()> {
    let validated = compat_bs_zip_v1::decode(&fixture("templates/onboarding/onboarding.zip")?, 1)?;
    let mut docs = Vec::new();
    let mut blobs = BTreeMap::from([("existing".to_owned(), vec![5])]);
    let result = portable::apply_batch(
        &mut docs,
        &validated.docs,
        |docs, item| {
            docs.push(item.id.clone());
            if docs.len() == 2 {
                bail!("Injected write failure");
            }
            Ok(())
        },
        |docs, item| {
            assert_eq!(docs.pop().as_ref(), Some(&item.id));
            Ok(())
        },
    );
    if result.is_ok() {
        blobs.extend(
            validated
                .blobs
                .into_iter()
                .map(|(key, blob)| (key, blob.bytes)),
        );
    }
    assert!(result.is_err());
    assert!(docs.is_empty());
    assert_eq!(blobs, BTreeMap::from([("existing".to_owned(), vec![5])]));
    Ok(())
}

// SHA-256 and size from the official archive.
const ONBOARDING_ASSETS: [(&str, usize); 19] = [
    (
        "fdd5d4bf1e6d4dc9b823291b8ac953c7036848b278837a2a99dec0f71e0e35d6",
        13333,
    ),
    (
        "5be44235369a74f34423d3802c0187aafd5c1a6603d72ecac484462ec6ebf833",
        1105,
    ),
    (
        "41cec69ae0d99862316d091894a8beac0d65727efe65b2d3cdb8a6d16c3f39ac",
        279705,
    ),
    (
        "8b7a6200c9e80f84934271234eb01efd945dc07703df89feb09658f083756e58",
        7379,
    ),
    (
        "247adc6ebbb6ced5e6287e0952e60be70b3bb9012fc9f86d7b06ed4624c96342",
        100732,
    ),
    (
        "842e59fa061e56720e12f68689e5739de2880547c9b363d1c41c4b991ead61ff",
        22416,
    ),
    (
        "b81274830484c0ee5653c5b9edcb428844b8cbfb554463dc270bae7b8a4f6e70",
        6601,
    ),
    (
        "0d9090e47a187ca34c757995f889e6a9f9707d55b32741289786b2a041b3d1c0",
        46214,
    ),
    (
        "dceba33f1fd8398d4c4ea9a0adb59a34326525ea0b36f4d6c3dea05b6dabc69b",
        4695,
    ),
    (
        "8f5dd9a871949d57465b7ff5b96c3fb0561e1e3d5216836c8b9270ad3be90be9",
        1892,
    ),
    (
        "101d16c794423955b836779bc6f314a0642e1d81557e62e9b296f04e3d7138e4",
        70164,
    ),
    (
        "212eb16e7028e565c34719cff7c50191d38fd99b7696e4171288dc2df9dfb11e",
        2375,
    ),
    (
        "55924f07c64156d899fa6d3828db6582e63fb7d54bc788ad1c82c8437975311c",
        1600,
    ),
    (
        "7109eded3f6ac48e7e22dfab79ea371385d50371c0f3d2f69b28b59361097e7f",
        1582,
    ),
    (
        "e0f7779e539697abf0844381e9cd88b32869f8ee7300b86e9fbfa12b3c1a9d85",
        198620,
    ),
    (
        "9302a5833558351938032389b375edcadd2f316a2fa3eec17c4a9a5a77432273",
        1322,
    ),
    (
        "ef89e54ea7f5538c143f1d37380352f7a02c0a4e998421ae6b69fdd75a61b2a1",
        20760,
    ),
    (
        "793e0d6e5f74382f62bd38d106611a6da5aa8dd9884e30a03ad4c935226ed525",
        1435,
    ),
    (
        "1c3a334425c4b650df34516cdec4a8ce4bd751500fdd75dddf341523c696d5a9",
        1478,
    ),
];

#[test]
fn import_rewrites_package_references_and_keeps_scoped_links_verbatim() -> Result<()> {
    const BOOKMARK: &str = "https://manual.example.org/workspace/help/original-doc?edition=2#page";
    const CROSS_WORKSPACE: &str = "/workspace/other-space/original-doc?mode=page#section";
    const EXTERNAL: &str = "https://example.org/workspace/help/original-doc?x=%2B#topic";
    let bytes = doc_archive()?;
    let mut entries: Vec<_> = mini_zip::read(&bytes)?
        .into_iter()
        .map(|(name, bytes)| (name.to_owned(), bytes))
        .collect();
    let snapshot = &mut entries.first_mut().context("Snapshot entry")?.1;
    let mut wire: Value = serde_json::from_slice(snapshot)?;
    let children = wire["blocks"]["children"][0]["children"]
        .as_array_mut()
        .context("Note children")?;
    children.push(json!({
        "type":"block", "id":"bookmark", "flavour":"affine:bookmark",
        "props":{"url": BOOKMARK}, "children":[]
    }));
    children.push(json!({
        "type":"block", "id":"paragraph", "flavour":"affine:paragraph", "children":[],
        "props":{"text":{"$blocksuite:internal:text$":true, "delta":[
            {"insert":"Cross workspace", "attributes":{"link": CROSS_WORKSPACE}},
            {"insert":"External", "attributes":{"link": EXTERNAL}},
            {"insert":"@", "attributes":{"reference":{"type":"LinkedPage","pageId":"original-doc"}}}
        ]}}
    }));
    *snapshot = serde_json::to_vec(&wire)?;
    let bundle = compat_bs_zip_v1::decode(&mini_zip::write(entries)?, 1)?;
    let doc = bundle.docs.first().context("Imported document")?;
    let page = read_validated_snapshot_v1(&doc.id, &doc.update_v1)?;
    let bookmark = page.block("bookmark").context("Bookmark")?;
    assert_eq!(bookmark.props["prop:url"], BOOKMARK);
    let paragraph = page.block("paragraph").context("Paragraph")?;
    let blocksuite_playground_doc::read::BlockContent::Paragraph { text, .. } = &paragraph.content
    else {
        anyhow::bail!("Expected paragraph content");
    };
    let text_json = text.to_delta_json();
    let text = text_json.as_array().context("Text delta")?;
    assert_eq!(text[0]["attributes"]["link"], CROSS_WORKSPACE);
    assert_eq!(text[1]["attributes"]["link"], EXTERNAL);
    assert_eq!(text[2]["attributes"]["reference"]["pageId"], doc.id);
    assert_eq!(
        page.block("ref").context("Package reference")?.props["prop:pageId"],
        doc.id
    );
    Ok(())
}

#[test]
fn deflate_rejects_a_small_entry_whose_declared_length_exceeds_its_output() -> Result<()> {
    let source = vec![b'a'; 128];
    let mut bytes = mini_zip::write(vec![("data".into(), source)])?;
    assert_eq!(&bytes[8..10], &8u16.to_le_bytes());
    let directory = bytes
        .windows(4)
        .position(|part| part == b"PK\x01\x02")
        .context("ZIP directory")?;
    let declared = (MAX_FILE_BYTES as u32).to_le_bytes();
    bytes[22..26].copy_from_slice(&declared);
    bytes[directory + 24..directory + 28].copy_from_slice(&declared);
    assert!(bytes.len() < 256);
    let error = mini_zip::read(&bytes).expect_err("invalid entry length");
    assert_eq!(error.to_string(), "The ZIP compressed data is invalid.");
    Ok(())
}

#[test]
fn installed_snapshot_retains_creation_date_and_tags_through_a_cold_export() -> Result<()> {
    use std::{cell::RefCell, rc::Rc};

    use affine_desktop::{DesktopAppState, DesktopShellView, LocalDocStore, StoredWorkspaces};
    use ui::{AppContext as _, Application, HeadlessPlatform};
    use ui_tokens::ThemeMode;

    #[derive(Default)]
    struct LocalStore(RefCell<StoredWorkspaces>);
    impl LocalDocStore for LocalStore {
        fn push_update(&self, workspace: &str, doc: &str, update: Vec<u8>) {
            self.0
                .borrow_mut()
                .entry(workspace.into())
                .or_default()
                .entry(doc.into())
                .or_default()
                .push(update);
        }

        fn delete_doc(&self, workspace: &str, doc: &str) {
            if let Some(docs) = self.0.borrow_mut().get_mut(workspace) {
                docs.remove(doc);
            }
        }

        fn set_route(&self, _: &str, _: Option<&str>) {}
    }

    let time = 1_764_500_000_000;
    let today = "2026-12-02";
    let created = 1_640_000_000_123i64;
    let tags = ["tag-alpha", "tag-beta"];
    let bytes = fixture("templates/edgeless-snapshot/Brainstorming/Flowchart.zip")?;
    let entries = mini_zip::read(&bytes)?;
    let (path, bytes) = entries
        .iter()
        .find(|(path, _)| path.ends_with(".snapshot.json"))
        .context("Flowchart snapshot")?;
    let mut wire: Value = serde_json::from_slice(bytes)?;
    wire["meta"]["createDate"] = json!(created);
    wire["meta"]["tags"] = json!(tags);
    let bytes = mini_zip::write(vec![(path.to_string(), serde_json::to_vec(&wire)?)])?;
    let source = compat_bs_zip_v1::decode(&bytes, time)?;
    let source = source.docs.first().context("Source document")?;
    assert_eq!(source.create_date_ms, created);
    assert_eq!(source.tags, tags);
    let local = Rc::new(LocalStore::default());
    let (state, sessions) =
        DesktopAppState::open_local(&local.0.borrow(), ThemeMode::Light, today, time)?;
    let app = Application::with_platform(HeadlessPlatform::new(1, 1, 1.0)).run_embedded(|_| {});
    let id = app.update(|cx| {
        let view = cx.new(|cx| DesktopShellView::new(state, cx));
        view.update(cx, |shell, cx| {
            let workspace = shell.bind_local_workspaces(sessions, local.clone(), time, cx);
            let id = shell.import_document_snapshot(&bytes, time, Some(&workspace))?;
            workspace.save();
            Result::<_>::Ok(id)
        })
    })?;
    let (mut cold, _) =
        DesktopAppState::open_local(&local.0.borrow(), ThemeMode::Light, today, time + 1)?;
    assert!(
        cold.store
            .ensure_doc_hydrated(&id)
            .map_err(anyhow::Error::msg)?
    );
    let archive = cold.store.export_document_snapshot(&id, None)?;
    let entries = mini_zip::read(&archive)?;
    let (_, snapshot) = entries.first().context("Exported snapshot")?;
    let wire: Value = serde_json::from_slice(snapshot)?;
    assert_eq!(wire["meta"]["id"], id);
    assert_eq!(wire["meta"]["createDate"], source.create_date_ms);
    assert_eq!(wire["meta"]["tags"], json!(source.tags));
    Ok(())
}
