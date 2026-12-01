//! Workspace profile blobs. A root document supplies the key and authorizes the cloud read.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use affine_client::{
    AccountAccess,
    enable_cloud::SourceFuture,
    remote::{AuthorizedBlobSource, RemoteWorkspace},
};
use affine_store::{AccountScope, DocAddress, blob::matches_blob_sha256};
use ui::{App, Context, IntoElement, RenderImage, Styled, canvas};

use super::{
    DesktopCloudState,
    profile_image::{PICK_BYTES, decode_profile_image},
};
use crate::{
    DesktopDocStore, DesktopShellView, WorkspaceKind, doc_store::read_root_workspace_profile,
};

const MAX_AVATAR_READS: usize = 4;
const MAX_AVATAR_IMAGES: usize = 128;

/// Workspace profile storage of the host. `None` is the local workspace namespace.
pub trait WorkspaceProfileStore {
    fn read_root<'a>(
        &'a self,
        scope: &'a AccountScope,
        workspace: &'a str,
    ) -> SourceFuture<'a, Vec<Vec<u8>>>;

    fn read_blob<'a>(
        &'a self,
        scope: Option<&'a AccountScope>,
        workspace: &'a str,
        key: &'a str,
    ) -> SourceFuture<'a, Option<Vec<u8>>>;

    /// Complete only after the bytes and their upload state are durable.
    /// A downloaded blob is already uploaded.
    fn write_blob<'a>(
        &'a self,
        scope: &'a AccountScope,
        workspace: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: &'a [u8],
        downloaded: bool,
    ) -> SourceFuture<'a, ()>;
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct ImageKey {
    scope: Option<AccountScope>,
    workspace: String,
    epoch: Option<u64>,
    blob: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Request {
    image: ImageKey,
    generation: RootGeneration,
    can_download: bool,
}

pub(crate) enum WorkspaceAvatarRow {
    Cloud(AccountScope, String),
    Local(usize, String),
}

#[derive(Default)]
pub(crate) struct VisibleWorkspaceAvatars(Rc<RefCell<Vec<WorkspaceAvatarRow>>>);

impl VisibleWorkspaceAvatars {
    pub(crate) fn probe(
        &self,
        row: WorkspaceAvatarRow,
        shell: ui::WeakEntity<DesktopShellView>,
    ) -> impl IntoElement + use<> {
        let visible = self.0.clone();
        canvas(
            move |bounds, window, app| {
                if bounds.intersect(&window.content_mask().bounds).is_empty() {
                    return;
                }
                let first = visible.borrow().is_empty();
                visible.borrow_mut().push(row);
                if first {
                    app.defer(move |app| {
                        let rows = visible.take();
                        let _ = shell.update(app, |view, cx| {
                            if view.state.sidebar.workspace_menu_open {
                                view.load_workspace_avatars(&rows, cx);
                            }
                        });
                    });
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

impl WorkspaceAvatarRow {
    fn address(&self) -> (Option<&AccountScope>, &str) {
        match self {
            Self::Cloud(scope, id) => (Some(scope), id),
            Self::Local(_, id) => (None, id),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum RootGeneration {
    Mounted(u64),
    Catalog(u64),
    Local(u64),
}

struct CatalogAvatar {
    epoch: Option<u64>,
    blob: Option<String>,
    generation: u64,
}

struct LocalAvatar {
    revision: u64,
    blob: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AvatarEditTarget {
    pub scope: Option<AccountScope>,
    pub workspace: String,
    shell_id: String,
    epoch: Option<u64>,
    visit: u64,
    generation: u64,
}

#[derive(Default)]
pub(crate) struct WorkspaceAvatarCache {
    roots: BTreeMap<(AccountScope, String), CatalogAvatar>,
    local_roots: BTreeMap<String, LocalAvatar>,
    images: VecDeque<(ImageKey, Arc<RenderImage>)>,
    retired: Vec<Arc<RenderImage>>,
    in_flight: BTreeSet<Request>,
    failed: BTreeSet<Request>,
    next_read: u64,
}

impl WorkspaceAvatarCache {
    pub(crate) fn root_generation(&self, scope: &AccountScope, id: &str) -> Option<u64> {
        self.roots
            .get(&(scope.clone(), id.to_owned()))
            .map(|root| root.generation)
    }

    pub(crate) fn clear_scope(&mut self, scope: &AccountScope, cx: &mut App) {
        self.roots.retain(|(account, _), _| account != scope);
        self.retain_images(|key| key.scope.as_ref() != Some(scope));
        self.failed
            .retain(|key| key.image.scope.as_ref() != Some(scope));
        self.release_retired(cx);
    }

    pub(crate) fn record_root(
        &mut self,
        scope: &AccountScope,
        id: &str,
        epoch: Option<u64>,
        avatar: Option<String>,
    ) -> bool {
        let identity = (scope.clone(), id.to_owned());
        if self
            .roots
            .get(&identity)
            .is_some_and(|root| root.epoch == epoch && root.blob == avatar)
        {
            return false;
        }
        self.retain_root_image(Some(scope), id, epoch, avatar.as_deref());
        self.next_read = self.next_read.wrapping_add(1);
        self.roots.insert(
            identity,
            CatalogAvatar {
                epoch,
                blob: avatar,
                generation: self.next_read,
            },
        );
        self.failed.retain(|request| {
            request.image.scope.as_ref() != Some(scope) || request.image.workspace != id
        });
        true
    }

    fn image(&self, key: &ImageKey) -> Option<Arc<RenderImage>> {
        self.images
            .iter()
            .find(|(cached, _)| cached == key)
            .map(|(_, image)| image.clone())
    }

    fn insert(&mut self, key: ImageKey, image: Arc<RenderImage>) {
        self.retain_images(|prior| prior.scope != key.scope || prior.workspace != key.workspace);
        if self.images.len() == MAX_AVATAR_IMAGES
            && let Some((_, image)) = self.images.pop_front()
        {
            self.retired.push(image);
        }
        self.images.push_back((key, image));
    }

    fn retain_root_image(
        &mut self,
        scope: Option<&AccountScope>,
        id: &str,
        epoch: Option<u64>,
        blob: Option<&str>,
    ) {
        self.retain_images(|key| {
            key.scope.as_ref() != scope
                || key.workspace != id
                || (key.epoch == epoch && Some(key.blob.as_str()) == blob)
        });
    }

    fn retain_images(&mut self, mut keep: impl FnMut(&ImageKey) -> bool) {
        self.images.retain(|(key, image)| {
            if keep(key) {
                return true;
            }
            self.retired.push(image.clone());
            false
        });
    }

    pub(crate) fn release_retired(&mut self, cx: &mut App) {
        for image in self.retired.drain(..) {
            if !self
                .images
                .iter()
                .any(|(_, current)| Arc::ptr_eq(current, &image))
            {
                cx.drop_image(image, None);
            }
        }
    }

    pub(crate) fn release(&mut self, cx: &mut App) {
        self.retired
            .extend(self.images.drain(..).map(|(_, image)| image));
        self.release_retired(cx);
    }

    fn record_local_root(&mut self, id: &str, revision: u64, blob: Option<String>) -> bool {
        let changed = self.local_roots.get(id).and_then(|root| root.blob.as_ref()) != blob.as_ref();
        self.retain_root_image(None, id, None, blob.as_deref());
        self.local_roots
            .insert(id.to_owned(), LocalAvatar { revision, blob });
        changed
    }

    pub(crate) fn remove_local_workspace(&mut self, id: &str, cx: &mut App) {
        self.local_roots.remove(id);
        self.retain_root_image(None, id, None, None);
        self.release_retired(cx);
    }
}

impl DesktopCloudState {
    fn avatar_request(
        &self,
        store: &DesktopDocStore,
        scope: Option<&AccountScope>,
        workspace: &str,
    ) -> Option<Request> {
        if let Some(scope) = scope
            && !self.is_mounted_avatar(store, scope, workspace)
            && !self
                .accounts
                .get(scope)?
                .workspaces
                .iter()
                .any(|entry| entry.id == workspace)
        {
            return None;
        }
        self.avatar_request_for_row(store, scope, workspace)
    }

    fn is_mounted_avatar(
        &self,
        store: &DesktopDocStore,
        scope: &AccountScope,
        workspace: &str,
    ) -> bool {
        self.active_cloud_binding(&store.active_workspace().id)
            .is_some_and(|binding| &binding.scope == scope && binding.remote_id == workspace)
    }

    fn avatar_request_for_row(
        &self,
        store: &DesktopDocStore,
        scope: Option<&AccountScope>,
        workspace: &str,
    ) -> Option<Request> {
        let active = store.active_workspace();
        let (epoch, blob, generation) = if let Some(scope) = scope {
            if !matches!(
                self.access(scope),
                AccountAccess::Active | AccountAccess::ReauthRequired
            ) || self
                .workspace_access
                .get(&(scope.clone(), workspace.to_owned()))
                == Some(&AccountAccess::Sealed)
            {
                return None;
            }
            let epoch = self.auth_generations.get(scope).copied();
            if self.is_mounted_avatar(store, scope, workspace) {
                (
                    epoch,
                    store.derived.active_workspace_avatar_key.as_ref()?,
                    RootGeneration::Mounted(store.derived.workspace_avatar_generation),
                )
            } else {
                let root = self
                    .workspace_avatars
                    .roots
                    .get(&(scope.clone(), workspace.to_owned()))?;
                if root.epoch != epoch {
                    return None;
                }
                (
                    epoch,
                    root.blob.as_ref()?,
                    RootGeneration::Catalog(root.generation),
                )
            }
        } else {
            if active.id == workspace && active.kind == WorkspaceKind::Local {
                (
                    None,
                    store.derived.active_workspace_avatar_key.as_ref()?,
                    RootGeneration::Mounted(store.derived.workspace_avatar_generation),
                )
            } else {
                let root = self.workspace_avatars.local_roots.get(workspace)?;
                (
                    None,
                    root.blob.as_ref()?,
                    RootGeneration::Local(root.revision),
                )
            }
        };
        Some(Request {
            image: ImageKey {
                scope: scope.cloned(),
                workspace: workspace.to_owned(),
                epoch,
                blob: blob.clone(),
            },
            generation,
            can_download: scope.is_some_and(|scope| self.access(scope) == AccountAccess::Active),
        })
    }

    pub(crate) fn workspace_avatar_image(
        &self,
        store: &DesktopDocStore,
        scope: Option<&AccountScope>,
        id: &str,
    ) -> Option<Arc<RenderImage>> {
        let request = self.avatar_request(store, scope, id)?;
        self.workspace_avatars.image(&request.image)
    }

    pub(crate) fn catalog_workspace_avatar_image(
        &self,
        store: &DesktopDocStore,
        scope: &AccountScope,
        row: &RemoteWorkspace,
    ) -> Option<Arc<RenderImage>> {
        let request = self.avatar_request_for_row(store, Some(scope), &row.id)?;
        self.workspace_avatars.image(&request.image)
    }

    pub(crate) fn prune_cloud_avatar_images(&mut self, store: &DesktopDocStore, cx: &mut App) {
        let active = self
            .binding
            .as_ref()
            .filter(|binding| binding.shell_id == store.active_workspace().id);
        let (access, workspace_access) = (&self.access, &self.workspace_access);
        let (epochs, accounts) = (&self.auth_generations, &self.accounts);
        self.workspace_avatars.retain_images(|key| {
            let Some(scope) = key.scope.as_ref() else {
                return true;
            };
            matches!(
                access.get(scope),
                Some(AccountAccess::Active | AccountAccess::ReauthRequired)
            ) && workspace_access.get(&(scope.clone(), key.workspace.clone()))
                != Some(&AccountAccess::Sealed)
                && epochs.get(scope).copied() == key.epoch
                && (active.is_some_and(|binding| {
                    &binding.scope == scope && binding.remote_id == key.workspace
                }) || accounts.get(scope).is_some_and(|account| {
                    account
                        .workspaces
                        .iter()
                        .any(|entry| entry.id == key.workspace)
                }))
        });
        self.workspace_avatars.release_retired(cx);
    }

    fn requests(&self, store: &DesktopDocStore, visible: &[WorkspaceAvatarRow]) -> Vec<Request> {
        let workspace = store.active_workspace();
        let active = match workspace.kind {
            WorkspaceKind::Local => self.avatar_request(store, None, &workspace.id),
            WorkspaceKind::Cloud => self
                .active_cloud_binding(&workspace.id)
                .and_then(|binding| {
                    self.avatar_request(store, Some(&binding.scope), &binding.remote_id)
                }),
        };
        let available = MAX_AVATAR_READS.saturating_sub(self.workspace_avatars.in_flight.len());
        if available == 0 {
            return Vec::new();
        }
        active
            .iter()
            .cloned()
            .chain(
                visible
                    .iter()
                    .filter_map(|row| {
                        let (scope, id) = row.address();
                        self.avatar_request(store, scope, id)
                    })
                    .filter(|request| active.as_ref() != Some(request)),
            )
            .filter(|request| {
                self.workspace_avatars.image(&request.image).is_none()
                    && !self.workspace_avatars.in_flight.contains(request)
                    && !self.workspace_avatars.failed.contains(request)
            })
            .take(available)
            .collect()
    }

    pub(crate) fn defer_workspace_avatars(
        &self,
        store: &DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) {
        if self.requests(store, &[]).is_empty() {
            return;
        }
        let weak = cx.weak_entity();
        cx.defer(move |app| {
            let _ = weak.update(app, |shell, cx| shell.load_workspace_avatars(&[], cx));
        });
    }
}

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
                let blob = read_root_workspace_profile(root).and_then(|profile| profile.avatar);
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

    fn refresh_local_avatar_roots(&mut self, visible: &[WorkspaceAvatarRow]) -> bool {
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
                let blob = read_root_workspace_profile(root).and_then(|profile| profile.avatar);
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

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]

    use super::*;
    use affine_client::remote::RemoteWorkspace;
    use affine_store::{CanonicalOrigin, blob::compute_blob_key};

    #[test]
    fn inactive_local_avatar_tracks_a_second_windows_committed_root() {
        use ui::{AppContext, Application, HeadlessPlatform};
        use ui_tokens::ThemeMode;

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform).run_embedded(|_| {});
        app.update(|app| {
            let make_window = |app: &mut ui::App| {
                app.new(|cx| {
                    DesktopShellView::new(
                        crate::DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-12"),
                        cx,
                    )
                })
            };
            let writer = make_window(app);
            let reader = make_window(app);
            let id = writer.read(app).state.store.active_workspace().id.clone();
            let original = reader.read(app).state.store.active_workspace_idx;
            reader.update(app, |view, _| {
                let other = view
                    .state
                    .store
                    .append_local_workspace("Other workspace".into());
                view.state.store.switch_workspace(other);
            });
            let rows = [WorkspaceAvatarRow::Local(original, id.clone())];
            let first = compute_blob_key(b"first photo");
            let second = compute_blob_key(b"second photo");
            for key in [first.as_str(), second.as_str(), ""] {
                let root = writer.update(app, |view, _| {
                    let store = &mut view.state.store;
                    store.set_workspace_avatar_key(key).unwrap();
                    store.directory.db().root().encode_update_v1().unwrap()
                });
                reader.update(app, |view, cx| {
                    view.refresh_inactive_workspace_avatar_roots(
                        &BTreeMap::from([(id.clone(), root)]),
                        cx,
                    );
                    view.refresh_local_avatar_roots(&rows);
                    let request = view.cloud.avatar_request(&view.state.store, None, &id);
                    assert_eq!(
                        request.as_ref().map(|request| request.image.blob.as_str()),
                        (!key.is_empty()).then_some(key)
                    );
                    assert_ne!(view.state.store.active_workspace().id, id);
                });
            }
        });
    }

    #[test]
    fn workspace_menu_requests_the_avatar_beyond_a_cached_prefix_after_scroll() {
        use ui::{
            AppContext, Application, HeadlessPlatform, MouseMoveEvent, PlatformInput, ScrollDelta,
            ScrollEvent, WindowOptions, point, px,
        };
        use ui_tokens::ThemeMode;

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://example.test").unwrap(),
            user_id: "lin".into(),
        };
        let id = format!("workspace-{MAX_AVATAR_IMAGES:03}");
        let shell = app.update(|cx| {
            crate::register_desktop_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let state =
                        crate::DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-12");
                    let mut view = DesktopShellView::new(state, cx);
                    let cloud = &mut view.cloud;
                    cloud.access.insert(scope.clone(), AccountAccess::Active);
                    cloud.auth_generations.insert(scope.clone(), 1);
                    let key = compute_blob_key(b"photo");
                    let image = Arc::new(RenderImage::new(vec![image::Frame::new(
                        image::RgbaImage::from_pixel(4, 4, image::Rgba([12, 32, 52, 255])),
                    )]));
                    for index in 0..=MAX_AVATAR_IMAGES {
                        let id = format!("workspace-{index:03}");
                        cloud
                            .accounts
                            .entry(scope.clone())
                            .or_default()
                            .workspaces
                            .push(RemoteWorkspace {
                                id: id.clone(),
                                name: id.clone(),
                                read_only: true,
                            });
                        cloud.workspace_avatars.record_root(
                            &scope,
                            &id,
                            Some(1),
                            Some(key.clone()),
                        );
                        if index < MAX_AVATAR_IMAGES {
                            let request = cloud
                                .avatar_request(&view.state.store, Some(&scope), &id)
                                .unwrap();
                            cloud.workspace_avatars.insert(request.image, image.clone());
                        }
                    }
                    view
                })
            })
            .unwrap()
        });
        let window = platform.windows().remove(0);
        let frame = || {
            window.request_frame();
            platform.run_until_parked();
        };
        frame();
        let trigger = app.update(|cx| {
            shell
                .update(cx, |_, window, _| {
                    let area =
                        window.frame_snapshot().elements["desktop.sidebar.workspace_switcher"]
                            .bounds;
                    point(px(area.x + area.width / 2.0), px(area.center_y()))
                })
                .unwrap()
        });
        window.simulate_click(trigger);
        frame();
        let position = app.update(|cx| {
            shell
                .update(cx, |view, window, _| {
                    let request = view
                        .cloud
                        .avatar_request(&view.state.store, Some(&scope), &id)
                        .unwrap();
                    assert!(!view.cloud.workspace_avatars.failed.contains(&request));
                    assert!(!view.cloud.workspace_avatars.in_flight.contains(&request));
                    let menu =
                        window.frame_snapshot().elements["desktop.sidebar.workspace_menu"].bounds;
                    point(px(menu.x + 20.0), px(menu.center_y()))
                })
                .unwrap()
        });
        window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Default::default(),
        }));
        window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-10_000.0))),
            ..Default::default()
        }));
        frame();
        app.update(|cx| {
            shell
                .update(cx, |view, _, _| {
                    let request = view
                        .cloud
                        .avatar_request(&view.state.store, Some(&scope), &id)
                        .unwrap();
                    // The test has no blob store, so the scheduled read finishes without an image.
                    assert!(view.cloud.workspace_avatars.failed.contains(&request));
                })
                .unwrap();
        });
    }

    #[test]
    fn a_workspace_id_and_blob_key_do_not_cross_an_account_or_root_epoch() {
        let store = DesktopDocStore::seed_showcase("2026-12-12");
        let origin = CanonicalOrigin::parse("https://app.example.test").unwrap();
        let one = AccountScope {
            origin: origin.clone(),
            user_id: "lin".into(),
        };
        let two = AccountScope {
            origin,
            user_id: "kai".into(),
        };
        let id = "workspace-1";
        let old_key = compute_blob_key(b"old photo");
        let new_key = compute_blob_key(b"new photo");
        let mut cloud = DesktopCloudState::default();
        for scope in [&one, &two] {
            cloud.access.insert(scope.clone(), AccountAccess::Active);
            cloud.auth_generations.insert(scope.clone(), 1);
            cloud
                .accounts
                .entry(scope.clone())
                .or_default()
                .workspaces
                .push(RemoteWorkspace {
                    id: id.into(),
                    name: "Same name".into(),
                    read_only: true,
                });
            cloud
                .workspace_avatars
                .record_root(scope, id, Some(1), Some(old_key.clone()));
        }
        let old = cloud.avatar_request(&store, Some(&one), id).unwrap();
        let image = Arc::new(RenderImage::new(Vec::<image::Frame>::new()));
        cloud
            .workspace_avatars
            .insert(old.image.clone(), image.clone());
        assert_eq!(
            cloud.workspace_avatar_image(&store, Some(&one), id),
            Some(image)
        );
        assert!(
            cloud
                .workspace_avatar_image(&store, Some(&two), id)
                .is_none()
        );

        cloud
            .workspace_avatars
            .record_root(&one, id, Some(1), Some(new_key));
        let new = cloud.avatar_request(&store, Some(&one), id).unwrap();
        assert_ne!(old, new);
        assert!(
            cloud
                .workspace_avatar_image(&store, Some(&one), id)
                .is_none()
        );
        cloud
            .workspace_avatars
            .record_root(&one, id, Some(1), Some(old_key.clone()));
        assert_ne!(old, cloud.avatar_request(&store, Some(&one), id).unwrap());

        cloud.auth_generations.insert(one.clone(), 2);
        assert!(cloud.avatar_request(&store, Some(&one), id).is_none());
        cloud
            .workspace_avatars
            .record_root(&one, id, Some(2), Some(old_key));
        assert!(
            cloud
                .workspace_avatar_image(&store, Some(&one), id)
                .is_none()
        );
        cloud.workspace_avatars.record_root(&one, id, Some(2), None);
        assert!(cloud.avatar_request(&store, Some(&one), id).is_none());
    }
}
