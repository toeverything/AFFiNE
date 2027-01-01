use affine_store::directory::DocMode;
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
};
use y_octo::{
    Any, DocOptions, DocSession, SessionConfig, SessionReadValue, SessionUndoConfig, TypePath,
    TypeTarget, YTypeKind,
};

use super::root_profile::open_root_y_doc;
use super::*;

#[test]
fn workspace_avatar_changes_only_the_root_avatar_and_removal_writes_an_empty_string() {
    let mut root = WorkspaceRootDoc::new("workspace-1", 7);
    root.initialize_meta().unwrap();
    let name = write_root_workspace_name(&root, "Design Lab").unwrap();
    root.apply_remote_update(&name).unwrap();
    let key = affine_store::blob::compute_blob_key(b"synthetic photo");
    for value in [key.as_str(), ""] {
        let delta = write_root_workspace_field(&root, "avatar", value)
            .unwrap()
            .unwrap();
        root.apply_remote_update(&delta).unwrap();
        assert!(root.is_meta_initialized());
        assert_eq!(
            read_root_workspace_name(&root).as_deref(),
            Some("Design Lab")
        );
        let doc = open_root_y_doc(&root, 1).unwrap();
        let meta = TypeTarget::Path(TypePath::root("meta"));
        assert_eq!(
            doc.get_map_value(&meta, "avatar").unwrap(),
            Some(SessionReadValue::Any(Any::String(value.to_owned()))),
        );
    }
}

#[test]
fn read_root_workspace_profile_reads_name_and_accepts_only_digest_avatars() {
    let key = affine_store::blob::compute_blob_key(b"synthetic photo");
    let unpadded = key.trim_end_matches('=').to_owned();
    let cases: [(Option<&str>, Option<&str>, Option<&str>); 5] = [
        (None, None, None),
        (Some("Design Lab"), Some(key.as_str()), Some(key.as_str())),
        (None, Some(unpadded.as_str()), Some(unpadded.as_str())),
        (Some("Design Lab"), Some("not-a-digest"), None),
        (None, Some(""), None),
    ];
    for (name, avatar, expected_avatar) in cases {
        let mut root = WorkspaceRootDoc::new("workspace-1", 7);
        root.initialize_meta().unwrap();
        for (field, value) in [("name", name), ("avatar", avatar)] {
            if let Some(value) = value
                && let Some(delta) = write_root_workspace_field(&root, field, value).unwrap()
            {
                root.apply_remote_update(&delta).unwrap();
            }
        }
        let profile = read_root_workspace_profile(&root);
        assert_eq!(profile.name.as_deref(), name);
        assert_eq!(profile.avatar.as_deref(), expected_avatar, "{avatar:?}");
    }
}

#[test]
fn applying_template_requires_an_authoritative_empty_target() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-06");
    let template = store.create_doc("Template", DocMode::Page, None, 100);
    // A root-only template can still apply properties even if it has no body to clone.
    let mut root_only = PageDocSession::new(&template, 96).expect("template session");
    root_only
        .add_block(
            "root",
            BlockSpec::Page {
                title: "Template".into(),
            },
            None,
            None,
            101,
        )
        .expect("template root");
    store
        .docs
        .get_mut(&template)
        .expect("template")
        .replace_session(root_only);
    assert!(store.set_doc_page_width(&template, PageWidth::Full));
    let target = store.create_doc("Target", DocMode::Page, None, 200);
    let entry = store.docs.get_mut(&target).expect("target");
    assert!(DesktopDocStore::is_snapshot_empty(entry.snapshot()));
    let mut broken = DocSession::with_config(
        DocOptions::from_identity(97, target.clone()),
        SessionConfig {
            undo: SessionUndoConfig::Custom,
        },
    );
    broken
        .ensure_root("blocks", YTypeKind::Text)
        .expect("text root");
    let target_session = entry.try_session_mut().expect("target session");
    *target_session.inner_mut() = broken;
    assert!(target_session.read_page_snapshot().is_err());
    let before = target_session.encode_update_v1().expect("target bytes");
    let revision = target_session.revision();
    let property_row = |store: &DesktopDocStore| {
        store
            .directory
            .db()
            .db_table(DOC_PROPERTIES)
            .and_then(|table| table.get_raw_row(&target))
    };
    let properties = property_row(&store);
    let _ = store.directory.db_mut().drain_pending_updates();
    assert!(!store.apply_template_to_empty_doc(&template, &target, 201));
    let entry = store.get_doc(&target).expect("target");
    let target_session = entry.try_session().expect("target session");
    assert_eq!(target_session.revision(), revision);
    assert_eq!(
        target_session.encode_update_v1().expect("target bytes"),
        before
    );
    assert_eq!(property_row(&store), properties);
    assert_eq!(entry.meta.title, "Target");
    assert!(store.directory.db_mut().drain_pending_updates().is_empty());
}

#[test]
fn clone_template_body_checked_ignores_stale_entry_projection_and_uses_session_state() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-06");
    let tpl_id = store.create_doc("Projection Template", DocMode::Page, None, 100);
    store
        .append_paragraph(&tpl_id, "Stale projection text", 101)
        .expect("initial paragraph");

    // Mutate the underlying session directly without refreshing `LiveDocEntry.snapshot`,
    // keeping `entry.revision == entry.session.revision()` to prove the preflight does not
    // trust an unverified `LiveDocEntry` projection.
    let tpl_entry = store.docs.get_mut(&tpl_id).expect("tpl entry");
    let note_id = tpl_entry.note_id.clone();
    let tpl_session = tpl_entry.try_session_mut().expect("tpl session");
    tpl_session
        .add_block(
            "fresh-remote-p",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Authoritative session text".into(),
            },
            Some(&note_id),
            Some(0),
            102,
        )
        .expect("add authoritative paragraph");
    tpl_entry.revision = tpl_session.revision();

    let (mut target, _, _) =
        build_basic_doc_session("target-checked", "Target", 200, 99).expect("target");
    let mut seq = 10u64;
    let (_, summary) = clone_template_body_checked(
        store.docs.get(&tpl_id).expect("tpl"),
        &mut target,
        &mut seq,
        201,
    )
    .expect("checked clone")
    .expect("non-empty");
    assert_eq!(summary.as_deref(), Some("Authoritative session text"));

    let snap = target.read_page_snapshot().expect("target snap");
    let texts: Vec<&str> = snap
        .root
        .as_ref()
        .expect("root")
        .walk()
        .filter_map(|n| match &n.content {
            BlockContent::Paragraph { text, .. } => Some(text.plain.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        vec!["Authoritative session text", "", "Stale projection text"]
    );
}

#[test]
fn template_creation_and_apply_sync_outgoing_refs_and_backlinks() {
    use y_octo::{TextAttributes, TextDeltaOp, TextInsert};

    let mut store = DesktopDocStore::seed_showcase("2026-12-09");
    let target_mention = store.create_doc("Mention Target", DocMode::Page, None, 100);
    let target_embed = store.create_doc("Embed Target", DocMode::Page, None, 101);
    let tpl_id = store.create_doc("Linked Template", DocMode::Page, None, 102);

    {
        let tpl_entry = store.docs.get_mut(&tpl_id).expect("tpl");
        let note_id = tpl_entry.note_id.clone();
        let tpl_session = tpl_entry.try_session_mut().expect("tpl session");
        tpl_session
            .add_block(
                "tpl-p-mention",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
                Some(&note_id),
                None,
                103,
            )
            .expect("mention paragraph");
        let reference = Any::Object(Box::new(
            [
                ("type".into(), Any::String("LinkedPage".into())),
                ("pageId".into(), Any::String(target_mention.clone())),
            ]
            .into_iter()
            .collect(),
        ));
        tpl_session
            .apply_text_delta(
                "tpl-p-mention",
                "prop:text",
                &[TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(TextAttributes::from([("reference".into(), reference)])),
                }],
                104,
            )
            .expect("mention delta");
        tpl_session
            .add_block(
                "tpl-embed-synced",
                BlockSpec::EmbedSyncedDoc {
                    page_id: target_embed.clone(),
                    caption: String::new(),
                },
                Some(&note_id),
                None,
                105,
            )
            .expect("embed synced doc");
        let tpl_snap = tpl_session.read_page_snapshot_arc().expect("tpl snap");
        let tpl_rev = tpl_session.revision();
        tpl_entry.set_snapshot(tpl_snap);
        tpl_entry.revision = tpl_rev;
        let _ = sync_entry_links(tpl_entry);
    }
    store.index_doc_links(&tpl_id);

    let expected_refs = vec![target_mention.clone(), target_embed.clone()];
    let assert_doc_synced = |store: &DesktopDocStore, doc_id: &str| {
        let entry = store.get_doc(doc_id).expect("doc");
        assert_eq!(entry.meta.outgoing_refs, expected_refs);
        assert!(
            store
                .backlinks_for(&target_mention)
                .iter()
                .any(|m| m.id == doc_id),
            "{doc_id} missing from mention backlinks"
        );
        assert!(
            store
                .backlinks_for(&target_embed)
                .iter()
                .any(|m| m.id == doc_id),
            "{doc_id} missing from embed backlinks"
        );
    };

    // 1. apply_template_to_empty_doc onto a titled empty doc (does not call rename_doc).
    let titled_target = store.create_doc("Existing Title", DocMode::Page, None, 200);
    assert!(store.apply_template_to_empty_doc(&tpl_id, &titled_target, 201));
    assert_eq!(
        store.get_doc(&titled_target).expect("titled").meta.title,
        "Existing Title"
    );
    assert_doc_synced(&store, &titled_target);

    // 2. apply_template_to_empty_doc onto an untitled empty doc keeps the target title empty
    //    (matching 0.27.5 `duplicateFromTemplate`).
    let untitled_target = store.create_doc("", DocMode::Page, None, 210);
    assert!(store.apply_template_to_empty_doc(&tpl_id, &untitled_target, 211));
    assert_eq!(
        store
            .get_doc(&untitled_target)
            .expect("untitled")
            .meta
            .title,
        ""
    );
    assert_doc_synced(&store, &untitled_target);

    // 3. create_doc_from_template.
    let from_tpl = store
        .create_doc_from_template(&tpl_id, 220)
        .expect("create_doc_from_template");
    assert_doc_synced(&store, &from_tpl);

    // 4. Default page template via create_doc (mutations::create_doc_with_intent).
    assert!(store.set_doc_is_template(&tpl_id, true));
    assert!(store.set_template_settings(TemplateDocSettings {
        enable_page_template: true,
        page_template_id: Some(tpl_id.clone()),
        journal_template_id: None,
    }));
    let default_tpl_doc = store.create_doc("From Default Tpl", DocMode::Page, None, 230);
    assert_doc_synced(&store, &default_tpl_doc);
}

#[test]
fn empty_template_without_changes_does_not_stamp_updated_date() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-09");
    let empty_tpl = store.create_doc("Untitled", DocMode::Page, None, 100);
    {
        let tpl_entry = store.docs.get_mut(&empty_tpl).expect("empty_tpl");
        let session = tpl_entry.ensure_session().expect("tpl session");
        let snap = session.read_page_snapshot().expect("tpl snap");
        let root = snap.root.as_ref().expect("root");
        let root_id = root.id.clone();
        let child_ids: Vec<String> = root.children.iter().map(|c| c.id.clone()).collect();
        for child_id in child_ids {
            session
                .delete_block_subtree(&root_id, &child_id, 101)
                .expect("remove template child");
        }
        let updated_snap = session.read_page_snapshot_arc().expect("updated snap");
        tpl_entry.set_snapshot(updated_snap);
    }
    let target = store.create_doc("Untitled", DocMode::Page, None, 200);
    store.docs.get_mut(&target).unwrap().meta.updated_date_ms = None;

    assert!(store.apply_template_to_empty_doc(&empty_tpl, &target, 500));
    assert_eq!(store.get_doc(&target).unwrap().meta.updated_date_ms, None);
}

#[test]
fn apply_template_syncs_primary_mode_to_entry_meta_default_mode() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-09");
    let tpl_id = store.create_doc("Edgeless Template", DocMode::Edgeless, None, 100);
    assert_eq!(
        store.get_doc(&tpl_id).unwrap().meta.default_mode,
        DocMode::Edgeless
    );
    let target_id = store.create_doc("Fresh Page", DocMode::Page, None, 200);
    assert_eq!(
        store.get_doc(&target_id).unwrap().meta.default_mode,
        DocMode::Page
    );

    assert!(store.apply_template_to_empty_doc(&tpl_id, &target_id, 300));
    assert_eq!(
        store.get_doc(&target_id).unwrap().meta.default_mode,
        DocMode::Edgeless
    );
}

#[test]
fn template_creation_and_apply_preserve_target_title_and_empty_summary() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-09");
    let tpl_id = store.create_doc("Meeting Notes Template", DocMode::Page, None, 100);

    // 1. create_doc_from_template creates a new doc with empty title and empty summary when
    //    the template has no text body (matching 0.27.5 `duplicateFromTemplate`).
    let created = store
        .create_doc_from_template(&tpl_id, 200)
        .expect("create_doc_from_template");
    let created_entry = store.get_doc(&created).expect("created");
    assert_eq!(created_entry.meta.title, "");
    assert!(created_entry.meta.summary.is_empty());

    // 2. apply_template_to_empty_doc preserves the target title across empty, "Untitled", and
    //    custom titles without overwriting with the template title.
    for existing_title in ["", "Untitled", "Quarterly Plan"] {
        let target = store.create_doc(existing_title, DocMode::Page, None, 300);
        assert!(store.apply_template_to_empty_doc(&tpl_id, &target, 301));
        assert_eq!(
            store.get_doc(&target).expect("target").meta.title,
            existing_title,
            "apply_template_to_empty_doc must preserve target title {existing_title:?}"
        );
    }
}
