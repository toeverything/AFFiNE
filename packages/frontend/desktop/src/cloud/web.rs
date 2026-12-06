//! Translate one-use Web navigation into the desktop sign-in intent.

use crate::WebDesktopSignInIntent;

// Peek at the intent kind before claiming it. Only the host that can exchange a callback
// may consume its payload. Navigation intents carry no session credentials.
pub(crate) fn sign_in_intent() -> (
    Option<WebDesktopSignInIntent>,
    Option<String>,
    Option<String>,
) {
    use wasm_bindgen::{JsCast as _, JsValue};

    fn read() -> Option<(WebDesktopSignInIntent, Option<String>, Option<String>)> {
        let global = js_sys::global();
        let property =
            |value: &JsValue, key: &str| js_sys::Reflect::get(value, &JsValue::from_str(key)).ok();
        let storage = property(&global, "sessionStorage")?;
        let get = property(&storage, "getItem")?
            .dyn_into::<js_sys::Function>()
            .ok()?;
        let raw = get
            .call1(&storage, &JsValue::from_str("affine:auth-intent"))
            .ok()?
            .as_string()?;
        let envelope = js_sys::JSON::parse(&raw).ok()?;
        let pending = property(&envelope, "payload")?;
        if !matches!(
            property(&pending, "kind")?.as_string()?.as_str(),
            "sign-in" | "oauth-login"
        ) {
            return None;
        }
        let bridge = property(&global, "__AFFINE_WEB_AUTH__")?;
        let take = property(&bridge, "takeIntent")?
            .dyn_into::<js_sys::Function>()
            .ok()?;
        let intent = take.call0(&bridge).ok()?;
        if intent.is_null() || intent.is_undefined() {
            return None;
        }
        let field = |key| property(&intent, key).and_then(|value| value.as_string());
        Some((
            WebDesktopSignInIntent {
                email: field("email"),
                provider: field("provider"),
                redirect_path: field("redirectUri"),
            },
            field("error"),
            field("client"),
        ))
    }

    match read() {
        Some((intent, error, client)) => (Some(intent), error, client),
        None => (None, None, None),
    }
}

use std::sync::{Arc, Mutex};

use affine_client::{ClientError, ClientResult, HostKind, WorkspaceSession};
use affine_store::workspace_db::{TableDocId, WorkspaceDb};
use blocksuite_playground_doc::{
    crdt_v1::merge_crdt_updates_v1, read::BlockContent, session::PageDocSession,
    try_random_client_id,
};

use super::{AccountScope, DesktopCloudWorkspace};
use crate::{
    StoredDocs,
    doc_store::{WorkspaceBucket, load_workspace},
};

fn store_error(error: impl std::fmt::Display) -> ClientError {
    ClientError::Store(error.to_string())
}

/// Decode the existing account-scoped workspace frames for the Web host.
pub fn web_cloud_workspace(
    scope: &AccountScope,
    id: &str,
    mut frames: StoredDocs,
    now: i64,
) -> ClientResult<DesktopCloudWorkspace> {
    let client = try_random_client_id().map_err(store_error)?;
    let merge = |frames: Vec<Vec<u8>>| {
        let slices: Vec<_> = frames.iter().map(Vec::as_slice).collect();
        merge_crdt_updates_v1(&slices).map_err(store_error)
    };
    let mut db = if let Some(root) = frames.remove(id) {
        WorkspaceDb::from_root_update_v1(id, &scope.user_id, client, &merge(root)?, &[])
            .map_err(store_error)?
    } else {
        WorkspaceDb::new(id, &scope.user_id, client)
    };
    let mut pages = Vec::new();
    for (doc, frames) in frames {
        let bytes = merge(frames)?;
        if let Some(table) = TableDocId::parse(&doc, &scope.user_id) {
            db.load_table_doc(table, &bytes).map_err(store_error)?;
        } else if !doc.starts_with("userdata$") {
            let mut page = PageDocSession::new(&doc, client).map_err(store_error)?;
            page.apply_remote_update_v1(&bytes).map_err(store_error)?;
            pages.push((doc, page));
        }
    }
    let mut session = WorkspaceSession::from_workspace_db(
        db,
        client,
        HostKind::Web,
        scope.origin.as_str(),
        scope.origin.as_str(),
        now,
    )?;
    for (id, page) in pages {
        session.register_loaded_doc(id, page);
    }
    let bucket = web_cloud_bucket(&session)?;
    Ok(DesktopCloudWorkspace {
        session: Arc::new(Mutex::new(session)),
        editor_updates: Default::default(),
        bucket,
    })
}

pub fn web_cloud_bucket(session: &WorkspaceSession) -> ClientResult<WorkspaceBucket> {
    let directory = session.directory().lock_directory();
    let db = directory.db();
    let root = db.root().encode_update_v1().map_err(store_error)?;
    let client = session.client_id();
    let mut tables = Vec::new();
    for &table in WORKSPACE_DB_TABLE_NAMES {
        if let Some(doc) = db.db_table(table) {
            tables.push((table, doc.encode_update_v1().map_err(store_error)?));
        }
    }
    let table_frames: Vec<_> = tables
        .iter()
        .map(|(table, bytes)| (*table, bytes.as_slice()))
        .collect();
    let shell_db =
        WorkspaceDb::from_root_update_v1(db.space_id(), db.user_id(), client, &root, &table_frames)
            .map_err(store_error)?;
    let loaded = load_workspace(shell_db, client).map_err(store_error)?;
    Ok(WorkspaceBucket {
        directory: loaded.directory,
        docs: loaded.docs,
        folder_rows: loaded.folder_rows,
        folder_cache: Default::default(),
        collections: Vec::new(),
        tag_colors: Default::default(),
        link_graph: Default::default(),
    })
}

/// The document that authorizes each attachment in the workspace copy.
pub fn web_copy_blob_sources(
    session: &WorkspaceSession,
) -> std::collections::BTreeMap<String, String> {
    let mut sources = std::collections::BTreeMap::new();
    for (id, _) in session.open_doc_revisions() {
        if let Some(snapshot) = session.doc_snapshot(id) {
            for node in snapshot.root.iter().chain(&snapshot.detached) {
                for block in node.walk() {
                    if let BlockContent::Image { source_id, .. }
                    | BlockContent::Attachment { source_id, .. } = &block.content
                        && !source_id.is_empty()
                    {
                        sources
                            .entry(source_id.clone())
                            .or_insert_with(|| id.to_owned());
                    }
                }
            }
        }
    }
    sources
}

use crate::DesktopShellView;
use affine_store::workspace_db::WORKSPACE_DB_TABLE_NAMES;
use std::time::Duration;
use ui::Context;

impl DesktopShellView {
    pub fn accepts_web_oauth(&self, state: &str) -> bool {
        matches!(&self.cloud.dialog, Some(super::CloudDialog::SignIn {
            step: affine_client::auth::SignInStep::WaitingOAuth { state: expected, .. }, ..
        }) if expected == state)
    }

    pub fn start_web_cloud_clock(
        &mut self,
        now: impl Fn() -> i64 + 'static,
        cx: &mut Context<Self>,
    ) {
        let clock = self.cloud_clock.0.clone();
        cx.spawn(async move |shell, cx| {
            loop {
                clock.timer(Duration::from_millis(250)).await;
                if shell
                    .update(cx, |shell, cx| shell.tick_web_cloud(now(), cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn web_cloud_online(&mut self, cx: &mut Context<Self>) {
        if self.cloud.busy {
            self.cloud.retry_web_catalog = true;
            return;
        }
        self.cloud.retry_web_catalog = false;
        let now = self.cloud_now_ms();
        self.run_cloud(
            async move |cloud| {
                cloud.reload_catalogs(now).await;
                Ok(())
            },
            |_, (), _| {},
            cx,
        );
    }

    fn tick_web_cloud(&mut self, now: i64, cx: &mut Context<Self>) {
        if self.cloud.retry_web_catalog && !self.cloud.busy {
            self.web_cloud_online(cx);
        }
        let Some(cloud) = self.cloud_runtime.as_mut() else {
            return;
        };
        for (scope, id) in std::mem::take(&mut self.cloud.web_closed_workspaces) {
            cloud.host.close_web_workspace(&scope, &id);
        }
        let binding = self.cloud.binding.as_ref();
        let visible: Vec<_> = self
            .state
            .split
            .panes
            .iter()
            .filter_map(|pane| pane.active_route().doc_id().map(str::to_owned))
            .collect();
        let errors = cloud.host.tick_web_workspace(
            binding.map(|binding| {
                (
                    &binding.scope,
                    binding.remote_id.as_str(),
                    visible.as_slice(),
                )
            }),
            now,
        );
        if self.project_web_cloud(&visible) {
            self.sync_editors(cx);
            cx.notify();
        }
        for (scope, workspace, error) in errors {
            self.cloud_remote_error(scope, workspace, error, cx);
        }
    }

    fn project_web_cloud(&mut self, visible: &[String]) -> bool {
        let Some(binding) = self.cloud.binding.as_mut() else {
            return false;
        };
        let Ok(session) = binding.session.lock() else {
            return false;
        };
        let revision = {
            let directory = session.directory().lock_directory();
            let db = directory.db();
            let tables = WORKSPACE_DB_TABLE_NAMES
                .iter()
                .map(|&table| db.db_table(table).map(|t| t.revision()))
                .collect();
            (db.root().revision(), tables)
        };
        let store = &mut self.state.store;
        let mut changed = false;
        if binding.web_root_revision.as_ref() != Some(&revision)
            && let Ok(mut bucket) = web_cloud_bucket(&session)
        {
            for (id, new) in &mut bucket.docs {
                if let Some(old) = store.docs.remove(id) {
                    let metadata = new.meta.clone();
                    *new = old;
                    new.meta.title = metadata.title;
                    new.meta.trashed = metadata.trashed;
                    new.meta.tags = metadata.tags;
                    new.meta.updated_at_ms = metadata.updated_at_ms;
                }
            }
            store.directory = bucket.directory;
            store.docs = bucket.docs;
            store.folder_rows = bucket.folder_rows;
            store.touch_meta();
            binding.web_root_revision = Some(revision);
            changed = true;
        }
        for id in visible {
            let Some(revision) = session.doc_revision(id) else {
                continue;
            };
            if binding.web_doc_revisions.get(id) != Some(&revision)
                && store.hydrate_doc(id, session.doc_update_v1(id)).is_ok()
            {
                binding.web_doc_revisions.insert(id.clone(), revision);
                changed = true;
            }
        }
        changed
    }
}

pub struct WebSignOutCopy {
    pub id: String,
    pub name: String,
    pub docs: Vec<(String, Vec<u8>)>,
    pub blobs: super::DesktopCopyBlobs,
    bucket: WorkspaceBucket,
}

pub fn web_sign_out_copy(
    session: &WorkspaceSession,
    blobs: super::DesktopCopyBlobs,
) -> ClientResult<WebSignOutCopy> {
    let id = web_local_copy_id(session.space_id())?;
    let workspace = session.space_id();
    let bucket = web_cloud_bucket(session)?;
    let mut store = crate::DesktopDocStore::showcase_shell(bucket.directory);
    store.workspaces = vec![crate::DesktopWorkspace {
        id: workspace.to_owned(),
        name: String::new(),
        kind: crate::WorkspaceKind::Cloud,
    }];
    store.sync_active_workspace_name_from_root();
    let source_name = &store.active_workspace().name;
    let name = if source_name.is_empty() {
        "Local copy".to_owned()
    } else {
        format!("{source_name} (Local copy)")
    };
    store.docs = bucket.docs;
    store.folder_rows = bucket.folder_rows;
    store.collections.clear();
    store.tag_colors.clear();
    store.load_navigation();
    let payloads = blobs
        .iter()
        .map(|(key, _, bytes)| (key.clone(), bytes.clone()))
        .collect();
    let mut snapshot = store
        .snapshot_workspace_for_local_copy(workspace, &id, session, payloads)
        .map_err(store_error)?;
    let mimes: std::collections::BTreeMap<_, _> = blobs
        .into_iter()
        .map(|(key, mime, _)| (key, mime))
        .collect();
    for (key, mime, _) in &mut snapshot.blobs {
        if let Some(value) = mimes.get(key) {
            mime.clone_from(value);
        }
    }
    Ok(WebSignOutCopy {
        id,
        name,
        docs: snapshot.docs,
        blobs: snapshot.blobs,
        bucket: snapshot.bucket,
    })
}

pub(crate) fn web_local_copy_id(workspace: &str) -> ClientResult<String> {
    let suffix = try_random_client_id().map_err(store_error)?;
    Ok(format!("{workspace}-local-{suffix:x}"))
}

impl DesktopShellView {
    pub(super) fn begin_web_sign_out(
        &mut self,
        scope: &AccountScope,
        choice: Option<affine_client::auth::SignOutChoice>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.cloud.busy || self.collab.members.is_busy() {
            return false;
        }
        if choice == Some(affine_client::auth::SignOutChoice::SaveLocalCopyThenSignOut)
            && let Some(shell_id) = self
                .cloud
                .binding
                .as_ref()
                .filter(|binding| &binding.scope == scope)
                .map(|binding| binding.shell_id.clone())
        {
            self.sync_editors(cx);
            self.state
                .store
                .set_workspace_frozen(Some(shell_id.clone()));
            self.cloud.web_sign_out_fence = Some(shell_id);
        }
        true
    }

    pub(super) fn bind_web_local_copy(&mut self) -> anyhow::Result<()> {
        let id = self.state.store.active_workspace().id.clone();
        if self.cloud.unbound_web_copies.contains(&id) {
            self.seed_new_local_workspace()?;
            self.cloud.unbound_web_copies.remove(&id);
        }
        Ok(())
    }

    pub(super) fn finish_web_sign_out(&mut self) {
        if let Some(id) = self.cloud.web_sign_out_fence.take()
            && self.state.store.frozen_workspace_id.as_ref() == Some(&id)
        {
            self.state.store.set_workspace_frozen(None);
        }
        let Some(cloud) = self.cloud_runtime.as_mut() else {
            return;
        };
        let copies = cloud.host.take_web_sign_out_copies();
        if copies.is_empty() {
            return;
        }
        for copy in copies {
            self.cloud.unbound_web_copies.insert(copy.id.clone());
            let blobs = copy
                .blobs
                .into_iter()
                .map(|(key, _, bytes)| (key, Arc::new(bytes)))
                .collect();
            self.editor_host.seed_workspace_blobs(&copy.id, &blobs);
            self.state
                .store
                .append_local_workspace_with_bucket(copy.id, copy.name, copy.bucket);
        }
        self.save_local_workspaces();
    }
}
