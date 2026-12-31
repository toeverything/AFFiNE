use affine_store::workspace_db::{FolderRow, LOCAL_USER_ID, WorkspaceDb, WorkspaceDbTableName};
use blocksuite_playground_doc::session::PageDocSession;

use super::*;
use crate::{HostKind, WorkspaceSession};

#[cfg(not(target_family = "wasm"))]
#[test]
fn official_onboarding_zip_decodes_two_docs_19_blobs_and_first_folder() {
    let seed = decode_onboarding_seed(
        ONBOARDING_ZIP_BYTES,
        1_765_000_000_000,
        OnboardingIdMode::Deterministic {
            space_id: "ws-affine-desktop",
        },
    )
    .expect("decode official onboarding.zip");
    assert_eq!(seed.docs.len(), 2);
    assert_eq!(seed.blobs.len(), 19);
    assert_eq!(seed.first_folder_rows.len(), 2);

    let default_doc = seed
        .docs
        .iter()
        .find(|d| d.doc.id == seed.default_doc_id)
        .expect("default doc present");
    assert!(default_doc.title.starts_with(GETTING_STARTED_TITLE_PREFIX));

    let tutorial_doc = seed
        .docs
        .iter()
        .find(|d| d.title.starts_with(FOLDER_TUTORIAL_TITLE_PREFIX))
        .expect("folder tutorial doc present");
    assert_eq!(seed.first_folder_rows[0].parent_id, None);
    assert_eq!(seed.first_folder_rows[0].folder_type, "folder");
    assert_eq!(seed.first_folder_rows[0].data, FIRST_FOLDER_NAME);
    assert_eq!(
        seed.first_folder_rows[1].parent_id.as_deref(),
        Some(seed.first_folder_rows[0].id.as_str())
    );
    assert_eq!(seed.first_folder_rows[1].folder_type, "doc");
    assert_eq!(seed.first_folder_rows[1].data, tutorial_doc.doc.id);

    // Every decoded doc update applies cleanly to a fresh PageDocSession.
    for item in &seed.docs {
        let mut page = PageDocSession::new(&item.doc.id, item.doc.client + 1).expect("page");
        page.apply_remote_update_v1(&item.doc.update_v1)
            .expect("apply update_v1");
        let snap = page.read_page_snapshot().expect("snapshot");
        assert!(snap.root.is_some());
    }
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn deterministic_mode_is_identical_across_calls_and_random_mode_differs() {
    let a = decode_onboarding_seed(
        ONBOARDING_ZIP_BYTES,
        1_000,
        OnboardingIdMode::Deterministic {
            space_id: "ws-affine-desktop",
        },
    )
    .expect("det a");
    let b = decode_onboarding_seed(
        ONBOARDING_ZIP_BYTES,
        1_000,
        OnboardingIdMode::Deterministic {
            space_id: "ws-affine-desktop",
        },
    )
    .expect("det b");
    assert_eq!(a.default_doc_id, b.default_doc_id);
    assert_eq!(a.first_folder_rows, b.first_folder_rows);
    for (da, db) in a.docs.iter().zip(&b.docs) {
        assert_eq!(da.doc.id, db.doc.id);
        assert_eq!(da.doc.client, db.doc.client);
    }

    let r1 = decode_onboarding_seed(ONBOARDING_ZIP_BYTES, 1_000, OnboardingIdMode::Random)
        .expect("rand 1");
    let r2 = decode_onboarding_seed(ONBOARDING_ZIP_BYTES, 1_000, OnboardingIdMode::Random)
        .expect("rand 2");
    assert_ne!(r1.default_doc_id, r2.default_doc_id);
    assert_ne!(r1.first_folder_rows[0].id, r2.first_folder_rows[0].id);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn seed_onboarding_into_session_is_idempotent_and_preflights_blobs() {
    let space_id = "ws-cloud-new";
    let mut db = WorkspaceDb::new(
        space_id,
        LOCAL_USER_ID,
        deterministic_workspace_client_id(space_id),
    );
    db.initialize_meta().expect("init meta");
    let mut session = WorkspaceSession::from_local_workspace_db(
        db,
        deterministic_workspace_client_id(space_id),
        HostKind::Web,
        1_000,
    )
    .expect("session");

    let mut bad_seed =
        decode_onboarding_seed(ONBOARDING_ZIP_BYTES, 1_000, OnboardingIdMode::Random)
            .expect("decode");
    // Corrupt one blob so SHA-256 preflight rejects BEFORE touching CRDT state.
    let first_key = bad_seed.blobs.keys().next().unwrap().clone();
    bad_seed.blobs.get_mut(&first_key).unwrap().bytes = b"corrupted".to_vec();
    let err = seed_onboarding_into_session(&mut session, &bad_seed, 1_000)
        .expect_err("corrupted blob must fail preflight");
    assert!(err.to_string().contains("SHA-256"));
    assert!(
        session
            .directory()
            .lock_directory()
            .db()
            .root()
            .list_pages()
            .unwrap()
            .is_empty(),
        "preflight failure must not write any doc"
    );
    assert_eq!(session.unpersisted_blob_keys().count(), 0);

    // Invalid second doc ID fails mid-batch, rolls back doc 0, and leaves 0 queued blob uploads.
    let mut bad_doc_seed =
        decode_onboarding_seed(ONBOARDING_ZIP_BYTES, 1_000, OnboardingIdMode::Random)
            .expect("decode");
    bad_doc_seed.docs[1].doc.id.clear();
    let _ = seed_onboarding_into_session(&mut session, &bad_doc_seed, 1_000)
        .expect_err("invalid second doc ID must fail mid-batch and roll back");
    assert!(
        session
            .directory()
            .lock_directory()
            .db()
            .root()
            .list_pages()
            .unwrap()
            .is_empty(),
        "rollback must leave 0 docs"
    );
    assert_eq!(session.unpersisted_blob_keys().count(), 0);

    let good_seed = decode_onboarding_seed(ONBOARDING_ZIP_BYTES, 1_000, OnboardingIdMode::Random)
        .expect("decode");
    let seeded_default = seed_onboarding_into_session(&mut session, &good_seed, 1_000)
        .expect("seed into empty session");
    assert_eq!(
        seeded_default.as_deref(),
        Some(good_seed.default_doc_id.as_str())
    );
    assert_eq!(
        session
            .directory()
            .lock_directory()
            .db()
            .root()
            .list_pages()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        session
            .directory()
            .lock_directory()
            .db()
            .db_table(WorkspaceDbTableName::Folders)
            .unwrap()
            .list_rows::<FolderRow>()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(session.unpersisted_blob_keys().count(), 19);

    // Calling again on non-empty workspace is a no-op (idempotent guard).
    let second = seed_onboarding_into_session(&mut session, &good_seed, 2_000)
        .expect("idempotent second call");
    assert_eq!(second, None);
    assert_eq!(
        session
            .directory()
            .lock_directory()
            .db()
            .root()
            .list_pages()
            .unwrap()
            .len(),
        2
    );
}
