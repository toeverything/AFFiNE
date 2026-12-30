//! Pure `y-octo` Yjs v1 update merging and root-document `meta.pages -> spaces` subdoc GUID
//! extraction shared by `affine-store` and the WebAssembly `playground` bundle.

use y_octo::{
    Any, Doc, DocOptions, DocSession, JwstCodecError, SessionConfig, SessionReadValue,
    SessionUndoConfig, StateVector, TypePath, TypeTarget, Update, Value, diff_update_v1,
    merge_updates_v1, revert_update_v1_with_max_remote_integration_steps, validate_update_v1,
};
pub use y_octo::{SessionCommit, SessionOriginKind};

use crate::{DocResult, read::PageSnapshot, session::PageDocSession};

/// Unbounded integration budget for trusted local storage loads, validation, and history reverts.
pub const TRUSTED_INTEGRATION_MAX_STEPS: usize = usize::MAX;

/// Default integration budget for untrusted remote network updates (`y-octo` default: 64M steps).
pub const DEFAULT_REMOTE_INTEGRATION_MAX_STEPS: usize = Doc::DEFAULT_MAX_REMOTE_INTEGRATION_STEPS;

pub fn new_doc_session<M: Clone + Send + Sync + 'static>(
    options: DocOptions,
    config: SessionConfig,
) -> DocSession<M> {
    let mut session = DocSession::with_config(options, config);
    session.set_max_remote_integration_steps(TRUSTED_INTEGRATION_MAX_STEPS);
    session
}

fn is_empty_crdt_update(bin: &[u8]) -> bool {
    bin.is_empty() || bin == [0, 0]
}

/// Merge a slice of encoded Yjs v1 CRDT updates into a single v1 update (native + `wasm32`).
pub fn merge_crdt_updates_v1(updates: &[&[u8]]) -> DocResult<Vec<u8>> {
    let non_empty: Vec<&[u8]> = updates
        .iter()
        .copied()
        .filter(|u| !is_empty_crdt_update(u))
        .collect();
    match non_empty.as_slice() {
        [] => Ok(vec![0, 0]),
        [single] => {
            validate_update_v1(single)?;
            Ok((*single).to_vec())
        }
        many => Ok(merge_updates_v1(many.iter().copied())?.encode_v1()?),
    }
}

/// Check that a complete V1 snapshot opens without missing dependencies.
pub fn validate_crdt_snapshot_v1(snapshot: &[u8]) -> DocResult {
    validate_crdt_snapshot_v1_with_budget(snapshot, TRUSTED_INTEGRATION_MAX_STEPS)
}

/// Check that a complete V1 snapshot opens within `max_steps` integration steps and without
/// missing dependencies.
pub fn validate_crdt_snapshot_v1_with_budget(snapshot: &[u8], max_steps: usize) -> DocResult {
    let _doc = validate_snapshot_doc_v1(snapshot, max_steps)?;
    Ok(())
}

fn validate_snapshot_doc_v1(snapshot: &[u8], max_steps: usize) -> DocResult<Doc> {
    let mut doc = DocOptions::from_identity(0, String::new())
        .auto_gc(false)
        .build()
        .with_max_remote_integration_steps(max_steps);
    doc.apply_update(Update::decode_v1(snapshot)?)?;
    if doc.has_pending_updates() {
        return Err(
            JwstCodecError::IncompleteDocument("snapshot has pending updates".into()).into(),
        );
    }
    Ok(doc)
}

fn extract_image_blob_keys_from_doc(doc: &Doc) -> Vec<String> {
    let Ok(blocks) = doc.get_map("blocks") else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    for (_, value) in blocks.iter() {
        let Value::Map(block) = value else {
            continue;
        };
        let is_image = matches!(
            block.get("sys:flavour"),
            Some(Value::Any(Any::String(flavour))) if flavour == "affine:image"
        );
        if !is_image {
            continue;
        }
        if let Some(Value::Any(Any::String(source_id))) = block.get("prop:sourceId") {
            let trimmed = source_id.trim();
            if !trimmed.is_empty() {
                keys.push(trimmed.to_owned());
            }
        }
    }
    crate::wasm_sort::sort_unstable(&mut keys);
    keys.dedup();
    keys
}

/// Validate a complete V1 snapshot within `max_steps` integration steps and return sorted,
/// deduplicated `affine:image` `prop:sourceId` keys without a second CRDT decode.
pub fn validate_and_extract_image_blob_keys_v1_with_budget(
    snapshot: &[u8],
    max_steps: usize,
) -> DocResult<Vec<String>> {
    let doc = validate_snapshot_doc_v1(snapshot, max_steps)?;
    Ok(extract_image_blob_keys_from_doc(&doc))
}

/// Apply one or more persisted V1 frames (`snapshot` + `updates`) onto one bare `y_octo::Doc`
/// without re-encoding a merged buffer, returning sorted, deduplicated `affine:image` keys.
pub fn extract_image_blob_keys_from_updates_v1_with_budget<'a, I>(
    updates: I,
    max_steps: usize,
) -> DocResult<Vec<String>>
where
    I: IntoIterator<Item = &'a [u8]>,
{
    let mut doc = DocOptions::from_identity(0, String::new())
        .auto_gc(false)
        .build()
        .with_max_remote_integration_steps(max_steps);
    let mut applied = false;
    for frame in updates {
        if is_empty_crdt_update(frame) {
            continue;
        }
        doc.apply_update(Update::decode_v1(frame)?)?;
        applied = true;
    }
    if !applied {
        return Ok(Vec::new());
    }
    if doc.has_pending_updates() {
        return Err(
            JwstCodecError::IncompleteDocument("updates have pending dependencies".into()).into(),
        );
    }
    Ok(extract_image_blob_keys_from_doc(&doc))
}

/// Decode a complete V1 snapshot once and return its read-only page.
pub fn read_validated_snapshot_v1(doc_id: &str, snapshot: &[u8]) -> DocResult<PageSnapshot> {
    PageDocSession::read_history_snapshot_v1(doc_id, snapshot)
}

/// Check that a diff encoded at the document's own clocks has only integrated deletions.
pub fn validate_crdt_own_diff_v1(sv: &[u8], diff: &[u8]) -> DocResult {
    let mut update = Update::decode_v1(diff)?;
    if update.is_content_empty() {
        let state = StateVector::decode_v1(sv)?;
        update.delete_set_iter(state).for_each(drop);
        if update.is_pending_empty() {
            return Ok(());
        }
    }
    Err(JwstCodecError::IncompleteDocument("document has pending updates".into()).into())
}

/// Tell whether `update` holds structs or deletions past the state vector `sv`.
pub fn crdt_update_waits_beyond_sv_v1(sv: &[u8], update: &[u8]) -> DocResult<bool> {
    let rest = diff_update_v1(update, sv)?;
    Ok(validate_crdt_own_diff_v1(sv, &rest).is_err())
}

/// Create a forward V1 update that restores a snapshot from the same document.
pub fn revert_crdt_update_v1(current: &[u8], target: &[u8]) -> DocResult<Vec<u8>> {
    Ok(revert_update_v1_with_max_remote_integration_steps(
        current,
        target,
        TRUSTED_INTEGRATION_MAX_STEPS,
    )?)
}

/// Extract `(page_id, subdoc_guid)` mappings from an encoded Yjs v1 root workspace document.
pub fn extract_page_subdoc_mappings(
    root_doc_id: &str,
    root_doc_bytes: &[u8],
) -> DocResult<Vec<(String, String)>> {
    if is_empty_crdt_update(root_doc_bytes) {
        return Ok(Vec::new());
    }
    let options = DocOptions::from_identity(1, root_doc_id.to_string());
    let mut session = new_doc_session::<()>(
        options,
        SessionConfig {
            undo: SessionUndoConfig::Disabled,
        },
    );
    session.apply_update_v1(root_doc_bytes)?;

    let pages_target = TypeTarget::Path(TypePath::root("meta").key("pages"));
    let Ok(page_items) = session.read_array(&pages_target) else {
        return Ok(Vec::new());
    };

    let spaces_target = TypeTarget::Path(TypePath::root("spaces"));
    let mut mappings = Vec::new();
    for item in page_items {
        let SessionReadValue::Map(map_id) = item else {
            continue;
        };
        let Ok(Some(SessionReadValue::Any(Any::String(page_id)))) =
            session.get_map_value(&TypeTarget::Identity(map_id), "id")
        else {
            continue;
        };
        if page_id.is_empty() {
            continue;
        }
        if let Ok(Some(SessionReadValue::Doc { guid, .. })) =
            session.get_map_value(&spaces_target, &page_id)
        {
            mappings.push((page_id, guid));
        }
    }
    Ok(mappings)
}

/// Extract sorted, deduplicated live `meta.pages -> spaces` subdoc GUIDs from one or more
/// encoded Yjs v1 root document updates, rejecting malformed or truncated frames.
pub fn extract_subdoc_guids_from_root_updates(root_updates: &[&[u8]]) -> DocResult<Vec<String>> {
    if root_updates.is_empty() {
        return Ok(Vec::new());
    }
    let merged = merge_crdt_updates_v1(root_updates)?;
    let mappings = extract_page_subdoc_mappings("", &merged)?;
    let mut guids: Vec<String> = mappings.into_iter().map(|(_, guid)| guid).collect();
    crate::wasm_sort::sort(&mut guids);
    guids.dedup();
    Ok(guids)
}

#[cfg(test)]
mod tests {
    use y_octo::{Doc, DocOptions};

    use super::*;

    #[test]
    fn page_session_applies_a_complete_update_with_the_default_budget() {
        use crate::schema::BlockSpec;

        let mut source = PageDocSession::new("budget", 1).unwrap();
        source
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Budget".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        for id in ["one", "two", "three"] {
            source
                .add_block(id, BlockSpec::Note { xywh: None }, Some("root"), None, 2)
                .unwrap();
        }
        let update = source.encode_update_v1().unwrap();

        let mut limited = PageDocSession::new("budget", 2).unwrap();
        assert_eq!(
            limited.inner().max_remote_integration_steps(),
            TRUSTED_INTEGRATION_MAX_STEPS
        );
        assert_eq!(
            DEFAULT_REMOTE_INTEGRATION_MAX_STEPS,
            Doc::DEFAULT_MAX_REMOTE_INTEGRATION_STEPS
        );
        let rev_before = limited.revision();
        assert!(matches!(
            limited.apply_remote_update_v1_with_budget(&update, 5),
            Err(crate::DocError::Codec(err)) if err.is_integration_step_budget()
        ));
        // Budget must be restored to TRUSTED_INTEGRATION_MAX_STEPS after the scoped call.
        assert_eq!(
            limited.inner().max_remote_integration_steps(),
            TRUSTED_INTEGRATION_MAX_STEPS
        );
        // Partial commit updates revision and is returned by drain_unclaimed_commits().
        let drained = limited.drain_unclaimed_commits();
        assert!(!drained.commits.is_empty());
        assert!(limited.revision() > rev_before);
        assert!(limited.drain_unclaimed_commits().commits.is_empty());
        // Replaying the full update with unbounded budget is idempotent and completes the page.
        limited.apply_remote_update_v1(&update).unwrap();
        assert_eq!(
            limited.encode_state_vector_v1().unwrap(),
            source.encode_state_vector_v1().unwrap()
        );

        let mut replica = PageDocSession::new("budget", 3).unwrap();
        assert_eq!(
            replica.inner().max_remote_integration_steps(),
            TRUSTED_INTEGRATION_MAX_STEPS
        );
        replica.apply_remote_update_v1(&update).unwrap();
        assert_eq!(
            replica.encode_state_vector_v1().unwrap(),
            source.encode_state_vector_v1().unwrap()
        );
        assert_eq!(
            replica
                .read_page_snapshot()
                .unwrap()
                .root
                .unwrap()
                .children
                .len(),
            3
        );

        // History revert path uses TRUSTED_INTEGRATION_MAX_STEPS (usize::MAX).
        let target_v1 = {
            let mut target = PageDocSession::new("budget", 1).unwrap();
            target
                .add_block(
                    "root",
                    BlockSpec::Page {
                        title: "Budget".into(),
                    },
                    None,
                    None,
                    1,
                )
                .unwrap();
            target.encode_update_v1().unwrap()
        };
        let revert = revert_crdt_update_v1(&update, &target_v1).unwrap();
        assert!(!revert.is_empty());
    }

    #[test]
    fn session_array_push_and_insert_keep_plain_arrays_as_single_items() {
        use y_octo::{SessionValue, YTypeKind};

        let mut session = new_doc_session::<()>(
            DocOptions::from_identity(1, "array".into()),
            SessionConfig {
                undo: SessionUndoConfig::Disabled,
            },
        );
        let target = TypeTarget::from(session.ensure_root("values", YTypeKind::Array).unwrap());
        let a = Any::Array(vec![Any::Integer(1), Any::Array(vec![Any::Integer(2)])]);
        let b = Any::Array(Vec::new());
        session
            .array_push(&target, vec![SessionValue::Any(a.clone())])
            .unwrap();
        session
            .array_insert(&target, 0, vec![SessionValue::Any(b.clone())])
            .unwrap();
        assert_eq!(
            session.read_array(&target).unwrap(),
            [SessionReadValue::Any(b), SessionReadValue::Any(a)]
        );
    }

    #[test]
    fn merge_and_extract_subdoc_guids_handle_real_yjs_v1_and_corrupt_frames() {
        assert_eq!(merge_crdt_updates_v1(&[]).unwrap(), vec![0, 0]);
        assert!(merge_crdt_updates_v1(&[&[0xff, 0xff, 0xff, 0x80]]).is_err());

        let doc_a = Doc::with_options(DocOptions::from_identity(101, String::new()));
        let mut text_a = doc_a.get_or_create_text("content").unwrap();
        text_a.insert(0, "hello ").unwrap();
        let upd_a = doc_a.encode_update_v1().unwrap();

        let doc_b = Doc::with_options(DocOptions::from_identity(202, String::new()));
        let mut text_b = doc_b.get_or_create_text("content").unwrap();
        text_b.insert(0, "world").unwrap();
        let upd_b = doc_b.encode_update_v1().unwrap();

        let merged = merge_crdt_updates_v1(&[&[0, 0], &upd_a, &[], &upd_b]).unwrap();
        let mut check = Doc::with_options(DocOptions::from_identity(303, String::new()));
        check.apply_update_from_binary_v1(&merged).unwrap();
        let text = check.get_or_create_text("content").unwrap().to_string();
        assert!(text.contains("hello ") && text.contains("world"));

        let real_yjs_v1: [&[u8]; 2] = [
            &[
                1, 6, 105, 0, 39, 1, 4, 109, 101, 116, 97, 5, 112, 97, 103, 101, 115, 0, 7, 0, 105,
                0, 1, 40, 0, 105, 1, 2, 105, 100, 1, 119, 2, 112, 49, 40, 0, 105, 1, 5, 116, 105,
                116, 108, 101, 1, 119, 9, 76, 105, 118, 101, 32, 80, 97, 103, 101, 41, 1, 6, 115,
                112, 97, 99, 101, 115, 2, 112, 49, 8, 111, 108, 100, 45, 103, 117, 105, 100, 118,
                0, 41, 1, 8, 111, 116, 104, 101, 114, 77, 97, 112, 7, 102, 111, 114, 101, 105, 103,
                110, 12, 102, 111, 114, 101, 105, 103, 110, 45, 103, 117, 105, 100, 118, 0, 0,
            ],
            &[
                1, 1, 105, 6, 169, 105, 4, 9, 108, 105, 118, 101, 45, 103, 117, 105, 100, 118, 0,
                1, 105, 1, 4, 1,
            ],
        ];
        assert_eq!(
            extract_subdoc_guids_from_root_updates(&real_yjs_v1).unwrap(),
            vec!["live-guid".to_string()]
        );
        let merged_root = merge_crdt_updates_v1(&real_yjs_v1).unwrap();
        assert_eq!(
            extract_subdoc_guids_from_root_updates(&[&merged_root]).unwrap(),
            vec!["live-guid".to_string()]
        );
    }

    #[test]
    fn extract_image_blob_keys_filters_images_only_and_handles_multi_frame_updates() {
        use crate::schema::BlockSpec;

        let mut no_img = PageDocSession::new("no-img", 1).unwrap();
        no_img
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Plain".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        no_img
            .add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
        no_img
            .add_block(
                "att",
                BlockSpec::Attachment {
                    name: "doc.pdf".into(),
                    size: 128,
                    mime_type: "application/pdf".into(),
                    source_id: "blob-pdf".into(),
                    caption: String::new(),
                    embed: false,
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
        let no_img_snap = no_img.encode_update_v1().unwrap();
        let extracted = validate_and_extract_image_blob_keys_v1_with_budget(
            &no_img_snap,
            TRUSTED_INTEGRATION_MAX_STEPS,
        )
        .unwrap();
        assert!(extracted.is_empty());
        assert_eq!(extracted.capacity(), 0);

        let mut with_imgs = PageDocSession::new("with-imgs", 1).unwrap();
        with_imgs
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Images".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        with_imgs
            .add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
        with_imgs
            .add_block(
                "img-page",
                BlockSpec::Image {
                    source_id: " key-b ".into(),
                    caption: String::new(),
                    width: 100.0,
                    height: 80.0,
                    xywh: None,
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
        with_imgs
            .add_block(
                "img-empty",
                BlockSpec::Image {
                    source_id: "   ".into(),
                    caption: String::new(),
                    width: 10.0,
                    height: 10.0,
                    xywh: None,
                },
                Some("note"),
                None,
                4,
            )
            .unwrap();
        let sv1 = with_imgs.encode_state_vector_v1().unwrap();
        let frame1 = with_imgs.encode_update_v1().unwrap();

        with_imgs
            .add_block(
                "img-edgeless",
                BlockSpec::Image {
                    source_id: "key-a".into(),
                    caption: String::new(),
                    width: 200.0,
                    height: 150.0,
                    xywh: Some("[0,0,200,150]".into()),
                },
                Some("root"),
                None,
                5,
            )
            .unwrap();
        with_imgs
            .add_block(
                "img-dup",
                BlockSpec::Image {
                    source_id: "key-b".into(),
                    caption: String::new(),
                    width: 50.0,
                    height: 50.0,
                    xywh: None,
                },
                Some("note"),
                None,
                6,
            )
            .unwrap();
        let full_snap = with_imgs.encode_update_v1().unwrap();
        let frame2 = diff_update_v1(&full_snap, &sv1).unwrap();

        assert_eq!(
            validate_and_extract_image_blob_keys_v1_with_budget(
                &full_snap,
                TRUSTED_INTEGRATION_MAX_STEPS
            )
            .unwrap(),
            vec!["key-a".to_string(), "key-b".to_string()]
        );
        assert_eq!(
            extract_image_blob_keys_from_updates_v1_with_budget(
                [&[0, 0][..], frame1.as_slice(), frame2.as_slice()],
                TRUSTED_INTEGRATION_MAX_STEPS
            )
            .unwrap(),
            vec!["key-a".to_string(), "key-b".to_string()]
        );
        assert!(
            extract_image_blob_keys_from_updates_v1_with_budget(
                [&[][..], &[0, 0][..]],
                TRUSTED_INTEGRATION_MAX_STEPS
            )
            .unwrap()
            .is_empty()
        );
    }
}
