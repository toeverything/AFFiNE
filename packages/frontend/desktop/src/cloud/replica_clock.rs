//! Drive the host replicas of cloud workspaces on the UI scheduler clock and project the bound
//! replica into the shell.

#[cfg(not(target_arch = "wasm32"))]
use std::collections::BTreeMap;
use std::time::Duration;

use affine_store::workspace_db::WORKSPACE_DB_TABLE_NAMES;
use ui::Context;

use super::web_replica::web_cloud_bucket;
use crate::DesktopShellView;

/// The replica revisions that the native shell projected for the bound workspace.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(crate) struct ProjectedRevisions {
    shell_id: String,
    root: Option<(u64, Vec<Option<u64>>)>,
    docs: BTreeMap<String, u64>,
}

impl DesktopShellView {
    pub fn accepts_web_oauth(&self, state: &str) -> bool {
        matches!(&self.cloud.dialog, Some(super::CloudDialog::SignIn {
            step: affine_client::auth::SignInStep::WaitingOAuth { state: expected, .. }, ..
        }) if expected == state)
    }

    /// Whether the sign-in of this shell waits for a code or a magic link sent to `email`. The
    /// email matches as the sign-in checks it: trimmed, and in any letter case.
    pub fn accepts_magic_link(&self, email: &str) -> bool {
        use affine_client::auth::SignInStep;
        matches!(&self.cloud.dialog, Some(super::CloudDialog::SignIn {
            step: SignInStep::EnteringCode { email: expected, .. }
                | SignInStep::WaitingMagicLink { email: expected, .. },
            ..
        }) if expected.eq_ignore_ascii_case(email.trim()))
    }

    /// Tick the host replicas every 250 ms. `now` reads the host wall clock in Unix
    /// milliseconds.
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

    /// Read the catalogs again after the network came back.
    pub fn web_cloud_online(&mut self, cx: &mut Context<Self>) {
        if self.cloud.busy {
            self.cloud.retry_web_catalog = true;
            return;
        }
        self.cloud.retry_web_catalog = false;
        self.cloud.workspace_names.reset_fetches();
        let now = self.cloud_now_ms();
        self.run_cloud(
            async move |cloud| {
                cloud.reload_catalogs(now).await;
                Ok(())
            },
            |this, (), cx| {
                this.cloud.workspace_names.reset_fetches();
                this.sync_cloud_workspace_names(cx);
            },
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
        #[cfg(target_arch = "wasm32")]
        {
            let storage_failed = cloud.host.web_workspace_storage_failed();
            if std::mem::replace(&mut self.cloud.web_storage_failed, storage_failed)
                != storage_failed
            {
                cx.notify();
            }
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
        let session = binding.session.clone();
        let Ok(session) = session.lock() else {
            return false;
        };
        // Web Desktop keeps the marks on the binding; the native host keeps them per shell.
        #[cfg(target_arch = "wasm32")]
        let (root_mark, doc_marks) = (
            &mut binding.web_root_revision,
            &mut binding.web_doc_revisions,
        );
        #[cfg(not(target_arch = "wasm32"))]
        let (root_mark, doc_marks) = {
            let projected = &mut self.cloud.projected;
            if projected.shell_id != binding.shell_id {
                *projected = ProjectedRevisions {
                    shell_id: binding.shell_id.clone(),
                    ..Default::default()
                };
            }
            (&mut projected.root, &mut projected.docs)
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
        let mut root_updated = false;
        if root_mark.as_ref() != Some(&revision)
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
            store.load_navigation();
            store.sync_active_workspace_name_from_root();
            store.touch_meta();
            *root_mark = Some(revision);
            changed = true;
            root_updated = true;
        }
        for id in visible {
            let Some(revision) = session.doc_revision(id) else {
                continue;
            };
            if doc_marks.get(id) != Some(&revision)
                && store.hydrate_doc(id, session.doc_update_v1(id)).is_ok()
            {
                doc_marks.insert(id.clone(), revision);
                changed = true;
            }
        }
        drop(session);
        if root_updated {
            changed |= self.sync_active_cloud_workspace_name();
        }
        changed
    }
}
