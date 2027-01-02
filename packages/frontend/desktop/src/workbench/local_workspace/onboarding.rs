//! Onboarding workspace bootstrap (`onboarding.zip` + `'First Folder'`) for Desktop local
//! workspaces.

use std::sync::Arc;

use affine_client::onboarding::{
    DEFAULT_ONBOARDING_WORKSPACE_NAME, OnboardingIdMode, decode_onboarding_seed,
    deterministic_workspace_client_id,
};
use affine_store::{
    directory::{CreateDocId, CreateDocRequest, DocId, WorkspaceDirectory},
    workspace_db::{WorkspaceDb, WorkspaceDbTableName},
};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::{session::PageDocSession, try_random_client_id};

use super::StoredBlobs;
use crate::doc_store::{
    DesktopDocMeta, DesktopDocStore, DesktopWorkspace, DocHydrationState, LiveDocEntry,
    WorkspaceKind, populate_note_and_surface_ids, snapshot_summary, try_write_root_workspace_name,
    write_root_workspace_name,
};

/// How an empty first-open local workspace is bootstrapped.
///
/// Tests and harnesses default to [`Self::Showcase`] (`Q-INV-3`); production hosts opt into
/// [`Self::Onboarding`] with `onboarding.zip` bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceBootstrap<'a> {
    #[default]
    Showcase,
    Onboarding(&'a [u8]),
}

/// Source of `onboarding.zip` bytes used when creating new local workspaces from
/// `CreateWorkspaceDialog`.
#[derive(Clone, Default)]
pub(crate) enum OnboardingSource {
    #[default]
    Disabled,
    #[cfg(not(target_family = "wasm"))]
    Embedded,
    Bytes(Arc<Vec<u8>>),
}

impl OnboardingSource {
    pub(crate) fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Disabled => None,
            #[cfg(not(target_family = "wasm"))]
            Self::Embedded => Some(affine_client::onboarding::ONBOARDING_ZIP_BYTES),
            Self::Bytes(bytes) => Some(bytes.as_slice()),
        }
    }
}

/// Build a fresh single-workspace [`DesktopDocStore`] seeded from `onboarding.zip`.
pub(crate) fn build_onboarding_doc_store(
    space_id: &str,
    workspace_name: &str,
    zip_bytes: &[u8],
    now_ms: i64,
    id_mode: OnboardingIdMode<'_>,
) -> Result<(DesktopDocStore, StoredBlobs, String)> {
    let client_id = match id_mode {
        OnboardingIdMode::Deterministic { space_id } => deterministic_workspace_client_id(space_id),
        OnboardingIdMode::Random => try_random_client_id()?,
    };
    let mut db = WorkspaceDb::new(space_id, "local-user", client_id);
    db.initialize_meta()?;
    if let Some(delta) = write_root_workspace_name(db.root(), workspace_name) {
        db.apply_remote_root_update(&delta)?;
    }
    let _ = db.drain_pending_updates();
    let mut store = DesktopDocStore::showcase_shell(WorkspaceDirectory::new(db));
    store.workspaces = vec![DesktopWorkspace {
        id: space_id.to_owned(),
        name: workspace_name.to_owned(),
        kind: WorkspaceKind::Local,
    }];
    store.collections.clear();
    let (blobs, default_doc_id) =
        seed_onboarding_into_active_local_workspace(&mut store, zip_bytes, now_ms, id_mode)?;
    Ok((store, blobs, default_doc_id))
}

/// Build an empty single-workspace [`DesktopDocStore`] when `is_first_open == false` and all
/// previously stored local workspaces were deleted.
pub(crate) fn build_empty_local_doc_store(space_id: &str) -> Result<DesktopDocStore> {
    let client_id = try_random_client_id()?;
    let mut db = WorkspaceDb::new(space_id, "local-user", client_id);
    db.initialize_meta()?;
    if let Some(delta) = write_root_workspace_name(db.root(), DEFAULT_ONBOARDING_WORKSPACE_NAME) {
        db.apply_remote_root_update(&delta)?;
    }
    let _ = db.drain_pending_updates();
    let mut store = DesktopDocStore::showcase_shell(WorkspaceDirectory::new(db));
    store.workspaces = vec![DesktopWorkspace {
        id: space_id.to_owned(),
        name: DEFAULT_ONBOARDING_WORKSPACE_NAME.to_owned(),
        kind: WorkspaceKind::Local,
    }];
    store.collections.clear();
    store.reindex_all();
    Ok(store)
}

/// Write `meta.name` into the active local workspace's `WorkspaceRootDoc` so the user-chosen
/// workspace name persists even when onboarding seeding is skipped or fails.
pub(crate) fn write_active_workspace_root_name(store: &mut DesktopDocStore) -> Result<()> {
    let name = store.active_workspace().name.clone();
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if !store.directory.db().root().is_meta_initialized() {
        store.directory.db_mut().initialize_meta()?;
    }
    if let Some(delta) = try_write_root_workspace_name(store.directory.db().root(), trimmed)? {
        store.directory.db_mut().apply_remote_root_update(&delta)?;
    }
    Ok(())
}

/// Decode `zip_bytes` and populate the active (empty) workspace of `store` with the onboarding
/// documents and `'First Folder'` rows.
///
/// Decodes and validates all 19 blobs before mutating `store`, so a corrupt or truncated archive
/// leaves `store` untouched.
pub(crate) fn seed_onboarding_into_active_local_workspace(
    store: &mut DesktopDocStore,
    zip_bytes: &[u8],
    now_ms: i64,
    id_mode: OnboardingIdMode<'_>,
) -> Result<(StoredBlobs, String)> {
    let seed = decode_onboarding_seed(zip_bytes, now_ms, id_mode)
        .context("failed to decode onboarding.zip")?;
    if !store.directory.db().root().is_meta_initialized() {
        store.directory.db_mut().initialize_meta()?;
    }
    let mut entries = Vec::with_capacity(seed.docs.len());
    for item in &seed.docs {
        let doc = &item.doc;
        let mut page = PageDocSession::new(&doc.id, doc.client)?;
        page.apply_remote_update_v1(&doc.update_v1)?;
        page.rotate_client_id_if_required()?;
        let snapshot = page.read_page_snapshot_arc()?;
        let summary = snapshot_summary(&snapshot);
        let mut entry = LiveDocEntry::loaded(
            DesktopDocMeta {
                id: doc.id.clone(),
                title: item.title.clone(),
                summary,
                default_mode: doc.mode,
                page_width: None,
                tags: doc.tags.clone(),
                is_favorite: false,
                trashed: false,
                journal_date: None,
                updated_date_ms: Some(doc.create_date_ms),
                updated_at_ms: doc.create_date_ms,
                outgoing_refs: Vec::new(),
            },
            page,
            snapshot.clone(),
            DocHydrationState::Hydrated,
        );
        populate_note_and_surface_ids(&mut entry, &snapshot);
        entries.push((item, entry));
    }
    for (item, entry) in entries {
        let doc = &item.doc;
        store.directory.create_doc(CreateDocRequest {
            id: CreateDocId::explicit(DocId::new(doc.id.clone())?),
            title: item.title.clone(),
            mode: doc.mode,
            now_ms: doc.create_date_ms,
        })?;
        if !doc.tags.is_empty() {
            store.directory.db_mut().set_page_tags(&doc.id, &doc.tags)?;
        }
        store.docs.insert(doc.id.clone(), entry);
    }
    if !seed.first_folder_rows.is_empty() {
        store
            .directory
            .db_mut()
            .upsert_db_rows(WorkspaceDbTableName::Folders, &seed.first_folder_rows)?;
        store.folder_rows = seed.first_folder_rows;
    }
    store.reindex_all();
    let blobs: StoredBlobs = seed
        .blobs
        .into_iter()
        .map(|(id, blob)| (id, Arc::new(blob.bytes)))
        .collect();
    Ok((blobs, seed.default_doc_id))
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

    use affine_client::onboarding::{
        DEFAULT_ONBOARDING_WORKSPACE_NAME, FIRST_FOLDER_NAME, FOLDER_TUTORIAL_TITLE_PREFIX,
        GETTING_STARTED_TITLE_PREFIX, ONBOARDING_ZIP_BYTES,
    };
    use ui::{AppContext as _, Application, HeadlessPlatform};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState, DesktopShellView, LocalDocStore, StoredWorkspaces,
        showcase::SHOWCASE_WORKSPACE_ID,
    };

    const NOW_MS: i64 = 1_764_400_000_000;

    #[derive(Default)]
    struct OnboardingMemoryStore {
        workspaces: RefCell<StoredWorkspaces>,
        blobs: RefCell<BTreeMap<String, StoredBlobs>>,
    }

    impl LocalDocStore for OnboardingMemoryStore {
        fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
            self.workspaces
                .borrow_mut()
                .entry(workspace_id.to_owned())
                .or_default()
                .entry(doc_id.to_owned())
                .or_default()
                .push(update);
        }

        fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
            if let Some(docs) = self.workspaces.borrow_mut().get_mut(workspace_id) {
                docs.remove(doc_id);
            }
        }

        fn set_route(&self, _: &str, _: Option<&str>) {}

        fn load_blobs(&self, workspace_id: &str) -> StoredBlobs {
            self.blobs
                .borrow()
                .get(workspace_id)
                .cloned()
                .unwrap_or_default()
        }

        fn put_blob(&self, workspace_id: &str, blob_id: &str, bytes: &[u8]) -> Result<()> {
            self.blobs
                .borrow_mut()
                .entry(workspace_id.to_owned())
                .or_default()
                .insert(blob_id.to_owned(), Arc::new(bytes.to_vec()));
            Ok(())
        }
    }

    #[test]
    fn first_open_onboarding_persists_two_docs_first_folder_and_19_blobs_and_survives_reopen() {
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let local = Rc::new(OnboardingMemoryStore::default());
        let stored = local.workspaces.borrow().clone();
        let (state, sessions) = DesktopAppState::open_local_with_bootstrap(
            &stored,
            ThemeMode::Light,
            "2026-12-01",
            NOW_MS,
            WorkspaceBootstrap::Onboarding(ONBOARDING_ZIP_BYTES),
            true,
        )
        .unwrap();
        assert_eq!(
            state.store.active_workspace().name,
            DEFAULT_ONBOARDING_WORKSPACE_NAME
        );
        assert_eq!(state.store.visible_docs().len(), 2);
        let default_doc = state
            .split
            .active()
            .active_route()
            .doc_id()
            .expect("default onboarding doc should be open")
            .to_owned();
        assert!(
            state
                .store
                .get_doc(&default_doc)
                .unwrap()
                .meta
                .title
                .starts_with(GETTING_STARTED_TITLE_PREFIX)
        );
        for entry in state.store.docs.values() {
            assert!(
                !entry.try_session().unwrap().inner().client_required(),
                "seeded onboarding doc {} must rotate client id before user edits/comments",
                entry.meta.id
            );
        }
        app.update(|cx| {
            crate::register_desktop_fonts(cx).unwrap();
            let shell = cx.new(|cx| DesktopShellView::new(state, cx));
            shell.update(cx, |shell, cx| {
                let writer = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                writer.save();
            });
        });

        let saved_blobs = local.load_blobs(SHOWCASE_WORKSPACE_ID);
        assert_eq!(
            saved_blobs.len(),
            19,
            "all 19 onboarding blobs must persist"
        );

        let reopened_stored = local.workspaces.borrow().clone();
        let (reopened, _) = DesktopAppState::open_local_with_bootstrap(
            &reopened_stored,
            ThemeMode::Light,
            "2026-12-01",
            NOW_MS + 1000,
            WorkspaceBootstrap::Onboarding(ONBOARDING_ZIP_BYTES),
            false,
        )
        .unwrap();
        assert_eq!(reopened.store.visible_docs().len(), 2);
        assert_eq!(
            reopened.store.active_workspace().name,
            DEFAULT_ONBOARDING_WORKSPACE_NAME
        );
        let folder = reopened
            .store
            .folder_rows
            .iter()
            .find(|r| r.folder_type == "folder" && r.data == FIRST_FOLDER_NAME)
            .expect("'First Folder' must survive reopen");
        let link = reopened
            .store
            .folder_rows
            .iter()
            .find(|r| r.folder_type == "doc" && r.parent_id.as_deref() == Some(&folder.id))
            .expect("tutorial doc link must survive reopen");
        assert!(
            reopened
                .store
                .get_doc(&link.data)
                .unwrap()
                .meta
                .title
                .starts_with(FOLDER_TUTORIAL_TITLE_PREFIX)
        );
    }

    #[test]
    fn non_first_open_with_empty_store_does_not_reseed_onboarding() {
        let empty = StoredWorkspaces::new();
        let (state, _) = DesktopAppState::open_local_with_bootstrap(
            &empty,
            ThemeMode::Light,
            "2026-12-01",
            NOW_MS,
            WorkspaceBootstrap::Onboarding(ONBOARDING_ZIP_BYTES),
            false,
        )
        .unwrap();
        assert!(state.store.visible_docs().is_empty());
        assert!(state.store.folder_rows.is_empty());
    }

    #[test]
    fn create_local_workspace_with_embedded_onboarding_persists_all_19_blobs_and_opens_doc() {
        let app =
            Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {});
        let local = Rc::new(OnboardingMemoryStore::default());
        let stored = local.workspaces.borrow().clone();
        let (state, sessions) =
            DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-01", NOW_MS).unwrap();
        let created_ws_id = app.update(|cx| {
            crate::register_desktop_fonts(cx).unwrap();
            let shell = cx.new(|cx| DesktopShellView::new(state, cx));
            shell.update(cx, |shell, cx| {
                shell.enable_embedded_onboarding();
                let writer = shell.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                shell.create_local_workspace("My Brand New Space".into(), cx);
                writer.save();
                let ws_id = shell.state.store.active_workspace().id.clone();
                assert_eq!(
                    shell.state.store.active_workspace().name,
                    "My Brand New Space"
                );
                assert_eq!(shell.state.store.visible_docs().len(), 2);
                let open_doc = shell
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("new workspace should open Getting Started");
                assert!(
                    shell
                        .state
                        .store
                        .get_doc(open_doc)
                        .unwrap()
                        .meta
                        .title
                        .starts_with(GETTING_STARTED_TITLE_PREFIX)
                );
                for entry in shell.state.store.docs.values() {
                    assert!(
                        !entry.try_session().unwrap().inner().client_required(),
                        "new workspace onboarding doc {} must rotate client id",
                        entry.meta.id
                    );
                }
                ws_id
            })
        });
        assert_eq!(
            local.load_blobs(&created_ws_id).len(),
            19,
            "Q-INV-5: all 19 onboarding blobs must be recorded into pending and flushed to store"
        );
        let reopened_stored = local.workspaces.borrow().clone();
        let (mut reopened, _) =
            DesktopAppState::open_local(&reopened_stored, ThemeMode::Light, "2026-12-01", NOW_MS)
                .unwrap();
        let idx = reopened
            .store
            .workspaces
            .iter()
            .position(|ws| ws.id == created_ws_id)
            .expect("created workspace must be in registry");
        reopened.switch_workspace(idx);
        assert_eq!(reopened.store.active_workspace().name, "My Brand New Space");
        assert_eq!(reopened.store.visible_docs().len(), 2);
        assert!(
            reopened
                .store
                .folder_rows
                .iter()
                .any(|r| r.folder_type == "folder" && r.data == FIRST_FOLDER_NAME)
        );
    }
}
