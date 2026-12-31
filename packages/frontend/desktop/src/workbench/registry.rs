//! Persistent local workspace registry helpers for [`super::local_workspace`].

use affine_client::onboarding::{DEFAULT_ONBOARDING_WORKSPACE_NAME, OnboardingIdMode};
use affine_store::{directory::WorkspaceDirectory, workspace_db::WorkspaceDb};
use anyhow::Result;
use blocksuite_playground_doc::try_random_client_id;

use super::local_workspace::{
    LocalDocStore, StoredBlobs, StoredWorkspaces, WorkspaceBootstrap, build_empty_local_doc_store,
    build_onboarding_doc_store,
};
use crate::{
    doc_store::{DesktopDocStore, DesktopWorkspace, WorkspaceKind},
    showcase::SHOWCASE_WORKSPACE_ID,
};

/// Reserved `LocalDocStore` workspace slot persisting the ordered active workspace registry.
pub const LOCAL_REGISTRY_WORKSPACE_ID: &str = "__affine_desktop_registry__";
pub(super) const LOCAL_REGISTRY_DOC_ID: &str = "workspaces";

pub(super) type LocalRegistry = Vec<(String, String)>;

#[derive(serde::Serialize, serde::Deserialize)]
struct RegisteredWorkspace<T> {
    id: T,
    name: T,
    cloud: bool,
}

pub(super) fn decode_workspace_registry(
    stored: &StoredWorkspaces,
) -> Option<Vec<DesktopWorkspace>> {
    let docs = stored.get(LOCAL_REGISTRY_WORKSPACE_ID)?;
    let bytes = docs.get(LOCAL_REGISTRY_DOC_ID)?.last()?;
    let entries: Vec<RegisteredWorkspace<String>> = serde_json::from_slice(bytes).ok()?;
    Some(
        entries
            .into_iter()
            .map(|entry| DesktopWorkspace {
                id: entry.id,
                name: entry.name,
                kind: if entry.cloud {
                    WorkspaceKind::Cloud
                } else {
                    WorkspaceKind::Local
                },
            })
            .collect(),
    )
}

pub(super) struct SeededOnboarding {
    pub(super) workspace_id: String,
    pub(super) blobs: StoredBlobs,
    pub(super) default_doc_id: String,
}

pub(super) fn init_local_store_with_bootstrap(
    stored: &StoredWorkspaces,
    today_date: &str,
    now_ms: i64,
    bootstrap: WorkspaceBootstrap<'_>,
    is_first_open: bool,
) -> Result<(DesktopDocStore, bool, Option<SeededOnboarding>)> {
    let registered = decode_workspace_registry(stored);
    let has_legacy_workspace = stored
        .iter()
        .any(|(id, docs)| id != LOCAL_REGISTRY_WORKSPACE_ID && !docs.is_empty());
    let empty_store = registered.is_none() && !has_legacy_workspace;
    if empty_store {
        if !is_first_open {
            let store = build_empty_local_doc_store(SHOWCASE_WORKSPACE_ID)?;
            return Ok((store, false, None));
        }
        return match bootstrap {
            WorkspaceBootstrap::Showcase => {
                Ok((DesktopDocStore::seed_showcase(today_date), true, None))
            }
            WorkspaceBootstrap::Onboarding(zip_bytes) => {
                let (store, blobs, default_doc_id) = build_onboarding_doc_store(
                    SHOWCASE_WORKSPACE_ID,
                    DEFAULT_ONBOARDING_WORKSPACE_NAME,
                    zip_bytes,
                    now_ms,
                    OnboardingIdMode::Deterministic {
                        space_id: SHOWCASE_WORKSPACE_ID,
                    },
                )?;
                Ok((
                    store,
                    false,
                    Some(SeededOnboarding {
                        workspace_id: SHOWCASE_WORKSPACE_ID.to_owned(),
                        blobs,
                        default_doc_id,
                    }),
                ))
            }
        };
    }
    let store =
        if let Some(mut entries) = registered.filter(|list| !list.is_empty()) {
            let client_id = try_random_client_id()?;
            let first_id = entries[0].id.clone();
            let mut shell = DesktopDocStore::showcase_shell(WorkspaceDirectory::new(
                WorkspaceDb::new(first_id, "local-user", client_id),
            ));
            shell.workspaces.clear();
            shell.workspaces.append(&mut entries);
            shell
        } else {
            let client_id = try_random_client_id()?;
            DesktopDocStore::showcase_shell(WorkspaceDirectory::new(WorkspaceDb::new(
                SHOWCASE_WORKSPACE_ID,
                "local-user",
                client_id,
            )))
        };
    Ok((store, false, None))
}

pub(super) fn sync_registry_update(
    saved_registry: &mut Option<LocalRegistry>,
    store: &dyn LocalDocStore,
    workspaces: &[DesktopWorkspace],
) {
    let local = workspaces
        .iter()
        .filter(|workspace| workspace.kind == WorkspaceKind::Local)
        .map(|workspace| (workspace.id.as_str(), workspace.name.as_str()));
    if saved_registry.as_ref().is_some_and(|saved| {
        local
            .clone()
            .eq(saved.iter().map(|(id, name)| (id.as_str(), name.as_str())))
    }) {
        return;
    }
    let entries: Vec<_> = local
        .map(|(id, name)| RegisteredWorkspace {
            id,
            name,
            cloud: false,
        })
        .collect();
    if let Ok(bytes) = serde_json::to_vec(&entries) {
        store.push_update(LOCAL_REGISTRY_WORKSPACE_ID, LOCAL_REGISTRY_DOC_ID, bytes);
        *saved_registry = Some(
            entries
                .into_iter()
                .map(|entry| (entry.id.to_owned(), entry.name.to_owned()))
                .collect(),
        );
    }
}
