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

use affine_client::WorkspaceSession;
use blocksuite_playground_doc::read::BlockContent;

use super::AccountScope;
pub(crate) use super::web_replica::local_copy_id as web_local_copy_id;
pub use super::web_replica::{
    WebSignOutCopy, web_acknowledged_deletes, web_acknowledged_docs, web_cloud_bucket,
    web_cloud_workspace, web_sign_out_copy,
};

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
        let storage_failed = cloud.host.web_workspace_storage_failed();
        if std::mem::replace(&mut self.cloud.web_storage_failed, storage_failed) != storage_failed {
            cx.notify();
        }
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
        self.register_web_sign_out_copies(copies);
    }
}
