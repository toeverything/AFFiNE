//! Unused blob management of the workspace storage settings.
//!
//! The list holds the blobs of a local workspace that no document refers to. Each delete of the
//! selected blobs checks the references once more before its first blob goes, so a blob that a
//! document took up after the list stays. The check fails closed: when the content of a
//! document is not known in full, the list shows the reason and offers nothing to delete.
//!
//! A cloud workspace lists and deletes nothing. A synced replica holds the server state of the
//! documents that this run opened only, so a copy of another document can miss a reference that
//! a collaborator added, and a delete would remove a blob that is in use.

use std::collections::BTreeSet;

use affine_i18n::Key;
use ui::{App, AsyncWindowContext, Entity, WeakEntity, Window};
use ui_i18n::Locale;

use crate::{
    WorkspaceKind,
    doc_store::{BlobCheckBlocked, DesktopDocStore},
    workbench::DesktopShellView,
};

pub(super) const PAGE_SIZE: usize = 9;

/// The workspace whose blobs the list shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BlobOwner {
    Local(String),
    /// A cloud workspace, whose blobs the list never shows.
    Cloud,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UnusedBlob {
    pub(super) key: String,
    pub(super) mime: String,
    pub(super) size: u64,
}

impl UnusedBlob {
    /// The short file type that the list shows, as `0.27.5` does.
    pub(super) fn kind(&self) -> &str {
        if self.mime.starts_with("text/") {
            return "txt";
        }
        self.mime
            .split_once('/')
            .map(|(_, kind)| kind)
            .filter(|kind| !kind.is_empty() && *kind != "octet-stream")
            .unwrap_or("")
    }
}

#[derive(Default)]
pub(super) struct UnusedBlobs {
    pub(super) owner: Option<BlobOwner>,
    request: u64,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
    pub(super) blobs: Vec<UnusedBlob>,
    pub(super) selected: BTreeSet<String>,
    pub(super) confirming: bool,
    pub(super) deleting: bool,
    pub(super) notice: Option<Result<String, String>>,
    pub(super) page: usize,
}

impl UnusedBlobs {
    /// Forget the list, the selection, and the notice, and ignore the answers of the reads and
    /// deletes that run.
    pub(super) fn reset(&mut self) {
        *self = Self {
            request: self.request.wrapping_add(1),
            ..Self::default()
        };
    }

    pub(super) fn page_count(&self) -> usize {
        self.blobs.len().div_ceil(PAGE_SIZE).max(1)
    }

    pub(super) fn page_blobs(&self) -> &[UnusedBlob] {
        let start = (self.page * PAGE_SIZE).min(self.blobs.len());
        let end = (start + PAGE_SIZE).min(self.blobs.len());
        &self.blobs[start..end]
    }
}

/// Formats the combined deleted + kept-in-use notice using independent plural forms.
pub(super) fn format_deleted_kept(locale: Locale, deleted: u64, kept: u64) -> String {
    let deleted_msg = affine_i18n::settings_storage_deleted(locale, deleted);
    let kept_msg = affine_i18n::settings_storage_blobs_kept_in_use(locale, kept);
    let sep = if matches!(
        locale,
        Locale::Ja | Locale::ZhHans | Locale::ZhHk | Locale::ZhTw
    ) {
        ""
    } else {
        " "
    };
    format!("{deleted_msg}{sep}{kept_msg}")
}

/// The message of a failed blob reference check: the reason that the workspace content is not
/// known in full, or the error with `template` around it.
fn check_message(locale: Locale, error: &anyhow::Error) -> String {
    match error.downcast_ref::<BlobCheckBlocked>() {
        Some(BlobCheckBlocked::NotSynced) => Key::SettingsStorageNotSynced.t(locale).to_owned(),
        Some(BlobCheckBlocked::Loading(count)) => {
            affine_i18n::settings_storage_docs_loading(locale, *count as u64)
        }
        Some(BlobCheckBlocked::Missing(count)) => {
            affine_i18n::settings_storage_docs_missing(locale, *count as u64)
        }
        None => affine_i18n::settings_storage_check_failed(locale, error),
    }
}

impl DesktopShellView {
    /// The workspace whose blobs the storage settings manage.
    pub(super) fn blob_owner(&self) -> Option<BlobOwner> {
        let workspace = self.state().store.active_workspace();
        match workspace.kind {
            WorkspaceKind::Local => Some(BlobOwner::Local(workspace.id.clone())),
            WorkspaceKind::Cloud => Some(BlobOwner::Cloud),
        }
    }

    /// Why the list cannot show the blobs of `owner`, if it cannot.
    pub(super) fn blob_list_blocker(
        &self,
        locale: Locale,
        owner: &BlobOwner,
    ) -> Option<&'static str> {
        match owner {
            BlobOwner::Local(_) => None,
            BlobOwner::Cloud => Some(Key::SettingsStorageCloudUnavailable.t(locale)),
        }
    }

    /// Why the blobs of `owner` cannot be deleted now, if they cannot.
    pub(super) fn blob_delete_blocker(
        &self,
        locale: Locale,
        owner: &BlobOwner,
    ) -> Option<&'static str> {
        if self.blob_owner().as_ref() != Some(owner) {
            return Some(Key::SettingsStorageChanged.t(locale));
        }
        if self.state().store.is_readonly_sqlite() {
            return Some(Key::SettingsStorageReadOnly.t(locale));
        }
        match owner {
            BlobOwner::Local(_) => {
                (!self.has_local_store()).then_some(Key::SettingsStorageCannotDelete.t(locale))
            }
            BlobOwner::Cloud => Some(Key::SettingsStorageCloudUnavailable.t(locale)),
        }
    }

    /// The key and size of each blob that the local store and the editors keep for
    /// `workspace_id`. It reads no blob bytes.
    fn local_blobs(&self, locale: Locale, workspace_id: &str) -> Result<Vec<UnusedBlob>, String> {
        let stored = self
            .stored_blob_metadata(workspace_id)
            .map_err(|error| affine_i18n::settings_storage_list_failed(locale, &error))?;
        let mut blobs = std::collections::BTreeMap::new();
        let editors = self.editor_host().workspace_blob_sizes(workspace_id);
        for (key, size) in editors
            .into_iter()
            .map(|(key, size)| (key, size as u64))
            .chain(stored)
        {
            blobs.insert(
                key.clone(),
                UnusedBlob {
                    key,
                    mime: String::new(),
                    size,
                },
            );
        }
        Ok(blobs.into_values().collect())
    }
}

/// Read the blobs of the local workspace `owner` from the local store.
async fn list_blobs(
    locale: Locale,
    shell: &WeakEntity<DesktopShellView>,
    owner: &BlobOwner,
    cx: &mut AsyncWindowContext,
) -> Result<Vec<UnusedBlob>, String> {
    let BlobOwner::Local(workspace_id) = owner else {
        return Err(Key::SettingsStorageCloudUnavailable.t(locale).to_owned());
    };
    cx.update(|_, app| shell.read_with(app, |shell, _| shell.local_blobs(locale, workspace_id)))
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| Err(Key::SettingsStorageChanged.t(locale).to_owned()))
}

/// Keep the blobs of `blobs` that no document of the workspace of `owner` refers to.
///
/// The shell syncs the editors and reads every document at once; the decode runs on the
/// background executor.
async fn keep_unused(
    locale: Locale,
    shell: &WeakEntity<DesktopShellView>,
    owner: &BlobOwner,
    blobs: Vec<UnusedBlob>,
    cx: &mut AsyncWindowContext,
) -> Result<Vec<UnusedBlob>, String> {
    if blobs.is_empty() {
        return Ok(blobs);
    }
    let sources = cx
        .update(|_, app| {
            shell.update(app, |shell, cx| {
                if shell.blob_owner().as_ref() != Some(owner) {
                    return Err(Key::SettingsStorageChanged.t(locale).to_owned());
                }
                shell.sync_editors(cx);
                shell
                    .state_mut()
                    .store
                    .blob_reference_sources()
                    .map_err(|error| check_message(locale, &error))
            })
        })
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| Key::SettingsStorageChanged.t(locale).to_owned())??;
    let candidates: BTreeSet<String> = blobs.iter().map(|blob| blob.key.clone()).collect();
    let executor = cx
        .update(|_, app| app.background_executor().clone())
        .map_err(|_| Key::SettingsStorageChanged.t(locale).to_owned())?;
    let referenced = executor
        .spawn(async move { DesktopDocStore::referenced_blob_keys(&sources, &candidates) })
        .await
        .map_err(|error| check_message(locale, &error))?;
    Ok(blobs
        .into_iter()
        .filter(|blob| !referenced.contains(&blob.key))
        .collect())
}

/// Delete the blob `key` of the local workspace `owner` for good.
async fn purge(
    locale: Locale,
    shell: &WeakEntity<DesktopShellView>,
    owner: &BlobOwner,
    key: &str,
    cx: &mut AsyncWindowContext,
) -> Result<(), String> {
    let blocker = cx
        .update(|_, app| shell.read_with(app, |shell, _| shell.blob_delete_blocker(locale, owner)))
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Some(Key::SettingsStorageChanged.t(locale)));
    if let Some(blocker) = blocker {
        return Err(blocker.to_owned());
    }
    // The delete blocker refuses a cloud workspace first.
    let BlobOwner::Local(workspace_id) = owner else {
        return Err(Key::SettingsStorageCloudUnavailable.t(locale).to_owned());
    };
    cx.update(|_, app| {
        shell.update(app, |shell, _| {
            shell
                .delete_stored_blob(workspace_id, key)
                .map_err(|error| error.to_string())
        })
    })
    .ok()
    .and_then(Result::ok)
    .unwrap_or_else(|| Err(Key::SettingsStorageChanged.t(locale).to_owned()))
}

/// Read the unused blobs of `owner` again and show them in `state`.
pub(super) fn reload(
    locale: Locale,
    state: &Entity<UnusedBlobs>,
    shell: &Entity<DesktopShellView>,
    owner: BlobOwner,
    window: &mut Window,
    app: &mut App,
) {
    let request = state.update(app, |blobs, cx| {
        if blobs.owner.as_ref() != Some(&owner) {
            *blobs = UnusedBlobs {
                request: blobs.request,
                ..UnusedBlobs::default()
            };
        }
        blobs.owner = Some(owner.clone());
        // The answer of a delete that runs is dropped from here on.
        blobs.request = blobs.request.wrapping_add(1);
        blobs.loading = true;
        blobs.deleting = false;
        blobs.error = None;
        cx.notify();
        blobs.request
    });
    let target = state.downgrade();
    let shell = shell.downgrade();
    window
        .spawn(app, async move |cx| {
            let listed = list_blobs(locale, &shell, &owner, cx).await;
            let result = match listed {
                Ok(blobs) => keep_unused(locale, &shell, &owner, blobs, cx).await,
                Err(error) => Err(error),
            };
            let _ = cx.update(|_, app| {
                let current = shell
                    .read_with(app, |shell, _| shell.blob_owner())
                    .ok()
                    .flatten();
                let _ = target.update(app, |blobs, cx| {
                    if blobs.request != request {
                        return;
                    }
                    blobs.loading = false;
                    if current.as_ref() != Some(&owner) {
                        // The next frame reads the blobs of the workspace that shows now.
                        cx.notify();
                        return;
                    }
                    match result {
                        Ok(unused) => {
                            let keys: BTreeSet<&str> =
                                unused.iter().map(|blob| blob.key.as_str()).collect();
                            blobs.selected.retain(|key| keys.contains(key.as_str()));
                            blobs.blobs = unused;
                            blobs.page = blobs.page.min(blobs.page_count() - 1);
                        }
                        Err(error) => {
                            blobs.blobs.clear();
                            blobs.selected.clear();
                            blobs.error = Some(error);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
}

/// Delete the selected blobs that a fresh check still finds unused.
pub(super) fn delete_selected(
    locale: Locale,
    state: &Entity<UnusedBlobs>,
    shell: &Entity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    let Some((owner, request, selected)) = state.update(app, |blobs, cx| {
        let owner = blobs.owner.clone()?;
        if blobs.deleting || blobs.loading {
            return None;
        }
        let selected: Vec<UnusedBlob> = blobs
            .blobs
            .iter()
            .filter(|blob| blobs.selected.contains(&blob.key))
            .cloned()
            .collect();
        blobs.confirming = false;
        if selected.is_empty() {
            cx.notify();
            return None;
        }
        blobs.deleting = true;
        blobs.notice = None;
        cx.notify();
        Some((owner, blobs.request, selected))
    }) else {
        return;
    };
    let target = state.downgrade();
    let shell = shell.downgrade();
    window
        .spawn(app, async move |cx| {
            let requested: BTreeSet<String> =
                selected.iter().map(|blob| blob.key.clone()).collect();
            let mut deleted = BTreeSet::new();
            let mut failed = BTreeSet::new();
            let mut error = None;
            match keep_unused(locale, &shell, &owner, selected, cx).await {
                Ok(unused) => {
                    for blob in unused {
                        match purge(locale, &shell, &owner, &blob.key, cx).await {
                            Ok(()) => {
                                deleted.insert(blob.key);
                            }
                            Err(message) => {
                                error.get_or_insert(message);
                                failed.insert(blob.key);
                            }
                        }
                    }
                }
                Err(message) => {
                    error = Some(message);
                    failed.clone_from(&requested);
                }
            }
            let kept = requested.len() - deleted.len() - failed.len();
            let _ = cx.update(|_, app| {
                let _ = target.update(app, |blobs, cx| {
                    // A reset or a list of another workspace or sign-in replaced this one
                    // meanwhile.
                    if blobs.owner.as_ref() != Some(&owner) || blobs.request != request {
                        return;
                    }
                    blobs.deleting = false;
                    blobs.blobs.retain(|blob| {
                        !deleted.contains(&blob.key)
                            && (failed.contains(&blob.key) || !requested.contains(&blob.key))
                    });
                    blobs.page = blobs.page.min(blobs.page_count() - 1);
                    blobs.notice = Some(match error {
                        Some(message) => Err(affine_i18n::settings_storage_delete_failed(
                            locale,
                            failed.len() as u64,
                            &message,
                        )),
                        None if kept > 0 => Ok(format_deleted_kept(
                            locale,
                            deleted.len() as u64,
                            kept as u64,
                        )),
                        None => Ok(affine_i18n::settings_storage_deleted(
                            locale,
                            deleted.len() as u64,
                        )),
                    });
                    blobs.selected = failed;
                    cx.notify();
                });
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_kind_follows_the_listed_mime_type() {
        for (mime, kind) in [
            ("image/png", "png"),
            ("text/markdown", "txt"),
            ("application/octet-stream", ""),
            ("", ""),
        ] {
            let blob = UnusedBlob {
                key: "k".into(),
                mime: mime.into(),
                size: 1,
            };
            assert_eq!(blob.kind(), kind, "{mime}");
        }
    }
}
