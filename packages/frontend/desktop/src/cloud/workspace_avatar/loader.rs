//! Async loading, editing, and local-root sync for workspace profile avatars.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use affine_client::{AccountAccess, remote::AuthorizedBlobSource};
use affine_store::{DocAddress, blob::matches_blob_sha256};
use ui::{App, Context, RenderImage};

use super::{
    AvatarEditTarget, ImageKey, PICK_BYTES, Request, WorkspaceAvatarRow, decode_profile_image,
};
use crate::{DesktopShellView, WorkspaceKind, doc_store::read_root_workspace_profile};

impl DesktopShellView {
    /// Committed roots from another window can change inactive workspaces' avatars.
    pub fn refresh_inactive_workspace_avatar_roots(
        &mut self,
        roots: &BTreeMap<String, Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        let store = &mut self.state.store;
        let mut changed = false;
        for (id, root) in roots {
            if &store.active_workspace().id == id {
                continue;
            }
            let Some(index) = store.workspaces.iter().position(|workspace| {
                workspace.kind == WorkspaceKind::Local && &workspace.id == id
            }) else {
                continue;
            };
            if let Some(bucket) = store.workspace_buckets.get_mut(&index)
                && bucket
                    .directory
                    .db_mut()
                    .apply_remote_root_update(root)
                    .is_ok()
            {
                let root = bucket.directory.db().root();
                let blob = read_root_workspace_profile(root).avatar;
                self.cloud
                    .workspace_avatars
                    .record_local_root(id, root.revision(), blob);
                changed = true;
            }
        }
        self.cloud.workspace_avatars.release_retired(cx);
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn avatar_edit_target(&self) -> Option<AvatarEditTarget> {
        let active = self.state.store.active_workspace();
        if self.state.modal != Some(crate::DesktopModal::Settings)
            || self.is_workspace_readonly()
            || self.state.store.frozen_workspace_id.as_deref() == Some(&active.id)
        {
            return None;
        }
        let (scope, workspace, epoch) = match active.kind {
            WorkspaceKind::Local => (None, active.id.clone(), None),
            WorkspaceKind::Cloud => {
                let binding = self.cloud.active_cloud_binding(&active.id)?;
                let owner = self.collab.members.workspace.as_ref()
                    == Some(&(binding.scope.clone(), binding.remote_id.clone()))
                    && self
                        .collab
                        .members
                        .capabilities()
                        .is_some_and(|caps| caps.is_owner);
                if !owner
                    || self.cloud.access(&binding.scope) != AccountAccess::Active
                    || self.state.store.directory.db().root().revision() == 0
                    || self.collab_runtime.workspace_profile_store.is_none()
                {
                    return None;
                }
                (
                    Some(binding.scope.clone()),
                    binding.remote_id.clone(),
                    self.cloud.auth_generations.get(&binding.scope).copied(),
                )
            }
        };
        Some(AvatarEditTarget {
            scope,
            workspace,
            shell_id: active.id.clone(),
            epoch,
            visit: self.cloud.nav_gen,
            generation: self.state.store.derived.workspace_avatar_generation,
        })
    }

    pub(crate) fn apply_workspace_avatar(
        &mut self,
        target: &AvatarEditTarget,
        key: &str,
        thumbnail: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.avatar_edit_target().as_ref() == Some(target),
            "The workspace profile changed."
        );
        self.state.store.set_workspace_avatar_key(key)?;
        self.cloud.workspace_avatars.retain_root_image(
            target.scope.as_ref(),
            &target.workspace,
            target.epoch,
            self.state
                .store
                .derived
                .active_workspace_avatar_key
                .as_deref(),
        );
        if let Some(image) = thumbnail {
            self.cloud.workspace_avatars.insert(
                ImageKey {
                    scope: target.scope.clone(),
                    workspace: target.workspace.clone(),
                    epoch: target.epoch,
                    blob: key.to_owned(),
                },
                image,
            );
        }
        if target.scope.is_none() {
            self.save_local_workspaces();
        } else {
            self.sync_active_cloud_workspace_name();
        }
        self.cloud.workspace_avatars.release_retired(cx);
        cx.notify();
        Ok(())
    }

    pub(super) fn refresh_local_avatar_roots(&mut self, visible: &[WorkspaceAvatarRow]) -> bool {
        let store = &self.state.store;
        let cache = &mut self.cloud.workspace_avatars;
        let mut changed = false;
        for row in visible {
            if let WorkspaceAvatarRow::Local(index, id) = row
                && *index != store.active_workspace_idx
                && store.workspaces.get(*index).is_some_and(|workspace| {
                    workspace.kind == WorkspaceKind::Local && workspace.id == *id
                })
                && let Some(bucket) = store.workspace_buckets.get(index)
            {
                let root = bucket.directory.db().root();
                let revision = root.revision();
                let previous = cache.local_roots.get(id);
                if previous.is_some_and(|entry| entry.revision == revision) {
                    continue;
                }
                let blob = read_root_workspace_profile(root).avatar;
                changed |= cache.record_local_root(id, revision, blob);
            }
        }
        changed
    }

    pub(crate) fn sync_mounted_local_avatar(&mut self, cx: &mut App) {
        let store = &self.state.store;
        let active = store.active_workspace();
        let cache = &mut self.cloud.workspace_avatars;
        if active.kind == WorkspaceKind::Local {
            let revision = store.directory.db().root().revision();
            let blob = &store.derived.active_workspace_avatar_key;
            if !cache
                .local_roots
                .get(&active.id)
                .is_some_and(|root| root.revision == revision && &root.blob == blob)
            {
                cache.record_local_root(&active.id, revision, blob.clone());
            }
        }
        cache.release_retired(cx);
    }

    /// The sidebar runs the request scheduler after the frame has rendered.
    pub(crate) fn load_workspace_avatars(
        &mut self,
        visible: &[WorkspaceAvatarRow],
        cx: &mut Context<Self>,
    ) {
        let changed = self.refresh_local_avatar_roots(visible);
        self.cloud.workspace_avatars.release_retired(cx);
        if changed {
            cx.notify();
        }
        for request in self.cloud.requests(&self.state.store, visible) {
            let store = self.collab_runtime.workspace_profile_store.clone();
            let mut port = self
                .collab_runtime
                .workspace_blob_ports
                .as_ref()
                .filter(|_| request.can_download)
                .map(|factory| factory());
            #[cfg(not(target_family = "wasm"))]
            let backup = self.state.store.sqlite_backing.clone().filter(|_| {
                request.image.scope.is_none()
                    && self.state.store.active_workspace().id == request.image.workspace
            });
            #[cfg(not(target_family = "wasm"))]
            let store = if backup.is_some() { None } else { store };
            let executor = cx.background_executor().clone();
            self.cloud
                .workspace_avatars
                .in_flight
                .insert(request.clone());
            cx.spawn(async move |shell, cx| {
                let Request { image: key, .. } = &request;
                let matches_key = |bytes: &[u8]| {
                    !bytes.is_empty()
                        && bytes.len() <= PICK_BYTES
                        && matches_blob_sha256(&key.blob, bytes)
                };
                #[cfg(not(target_family = "wasm"))]
                let mut bytes = if let Some(backup) = backup {
                    let blob = key.blob.clone();
                    executor
                        .spawn(async move { backup.load_blob(&blob).ok().flatten() })
                        .await
                } else {
                    None
                };
                #[cfg(target_family = "wasm")]
                let mut bytes = None;
                if bytes.is_none()
                    && let Some(store) = &store
                {
                    bytes = store
                        .read_blob(key.scope.as_ref(), &key.workspace, &key.blob)
                        .await
                        .ok()
                        .flatten();
                }
                bytes = bytes.filter(|bytes| matches_key(bytes));
                let mut fetched = false;
                if bytes.is_none()
                    && let (Some(port), Some(scope)) = (port.as_mut(), key.scope.as_ref())
                    && let Some(address) = DocAddress::from_workspace_storage_key(
                        scope.clone(),
                        &key.workspace,
                        &key.workspace,
                    )
                {
                    let source = AuthorizedBlobSource::Current(address);
                    bytes = port
                        .download(&source, &key.blob)
                        .await
                        .ok()
                        .filter(|bytes| matches_key(bytes));
                    fetched = bytes.is_some();
                }
                let Some(bytes) = bytes else {
                    Self::finish_avatar_request(&shell, cx, request, None, port.is_some());
                    return;
                };
                let downloaded = fetched.then(|| bytes.clone());
                let image = decode_profile_image(bytes, &executor).await.ok();
                let ready = Self::finish_avatar_request(&shell, cx, request.clone(), image, false);
                if ready
                    && let (Some(bytes), Some(store), Some(scope)) =
                        (downloaded, store, key.scope.as_ref())
                {
                    let mime = affine_client::space_sync::sniff_blob_mime(&bytes);
                    let _ = store
                        .write_blob(scope, &key.workspace, &key.blob, mime, &bytes, true)
                        .await;
                }
            })
            .detach();
        }
    }

    fn finish_avatar_request(
        shell: &ui::WeakEntity<Self>,
        cx: &mut ui::AsyncApp,
        request: Request,
        image: Option<Arc<RenderImage>>,
        retry: bool,
    ) -> bool {
        shell
            .update(cx, |this, cx| {
                let current = this
                    .cloud
                    .avatar_request(
                        &this.state.store,
                        request.image.scope.as_ref(),
                        &request.image.workspace,
                    )
                    .as_ref()
                    == Some(&request);
                let cache = &mut this.cloud.workspace_avatars;
                let ready = current && image.is_some();
                cache.in_flight.remove(&request);
                if current {
                    if let Some(image) = image {
                        cache.insert(request.image, image);
                    } else {
                        cache.failed.insert(request.clone());
                        if retry {
                            let timer = cx.background_executor().timer(Duration::from_secs(5));
                            cx.spawn(async move |shell, cx| {
                                timer.await;
                                let _ = shell.update(cx, |this, cx| {
                                    if this.cloud.workspace_avatars.failed.remove(&request) {
                                        cx.notify();
                                    }
                                });
                            })
                            .detach();
                        }
                    }
                }
                cache.release_retired(cx);
                cx.notify();
                ready
            })
            .unwrap_or(false)
    }
}
