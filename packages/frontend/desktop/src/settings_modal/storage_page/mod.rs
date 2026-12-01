//! Workspace storage, local storage use, and backup export.

use affine_i18n::Key;
use ui::{App, Div, InteractiveElement, ParentElement, Styled, Window, px};

use super::{
    MODAL_ID, SettingsModal, WorkspaceStorage, WorkspaceSummary,
    controls::{FocusStops, control_row, section},
    navigation::action,
    pages::setting_row,
};

mod blob_list;
mod blobs;
#[cfg(test)]
mod cloud_tests;
#[cfg(not(target_arch = "wasm32"))]
mod export;
#[cfg(test)]
mod tests;

const ENABLE_CLOUD: &str = "desktop.settings.storage.enable_cloud";

#[cfg(not(target_arch = "wasm32"))]
fn backup_allowed(kind: crate::WorkspaceKind, owner: Option<bool>) -> bool {
    kind == crate::WorkspaceKind::Local || owner == Some(true)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn can_export_backup(shell: &crate::DesktopShellView) -> bool {
    !shell.state().web_chrome
        && backup_allowed(
            shell.state().store.active_workspace().kind,
            super::workspace_profile::workspace_owner(shell),
        )
}

fn format_bytes(len: usize) -> String {
    if len >= 1024 * 1024 {
        format!("{:.1} MB", len as f64 / (1024.0 * 1024.0))
    } else if len >= 1024 {
        format!("{:.1} KB", len as f64 / 1024.0)
    } else {
        format!("{len} B")
    }
}

impl SettingsModal {
    pub(super) fn workspace_storage_sections(
        &self,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let palette = self.palette;
        let cloud = self.shell.read(app).state().store.active_workspace().kind
            == crate::WorkspaceKind::Cloud;
        if cloud || (cfg!(not(target_arch = "wasm32")) && !self.shell.read(app).state().web_chrome)
        {
            self.load_workspace_role(app);
        }
        let shell = self.shell.read(app);
        #[cfg(not(target_arch = "wasm32"))]
        let export_allowed = can_export_backup(shell);
        let state = shell.state();
        let workspace = state.store.active_workspace().clone();
        let storage = WorkspaceStorage::of(shell);
        let web = cfg!(target_family = "wasm") || state.web_chrome;
        let locale = state.locale();
        let (title, detail) = WorkspaceSummary::of(shell).storage;
        let detail = if web && storage == WorkspaceStorage::Device {
            Key::SettingsStorageBrowserStorage.t(locale)
        } else {
            detail
        };
        let panel = setting_row(title.clone(), detail, palette)
            .snapshot(
                ui::snap_id!("desktop.settings.storage.panel"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .snapshot_text(ui::snap_id!("{title}\n{detail}"));
        let mut sections = vec![section(None, [panel], palette)];
        if workspace.kind == crate::WorkspaceKind::Local
            && storage != WorkspaceStorage::Backup
            && storage != WorkspaceStorage::Server
        {
            let shell = self.shell.downgrade();
            let workspace_id = workspace.id.clone();
            let button = action(ENABLE_CLOUD, palette, stops, window, app, move |_, app| {
                let _ = shell.update(app, |shell, cx| {
                    if shell.state().store.active_workspace().id == workspace_id {
                        shell.open_enable_cloud(cx);
                    }
                });
            })
            .snapshot_text(Key::CollabLocalShareEnableCloud.t(locale))
            .h(px(32.0))
            .px(px(10.0))
            .flex_shrink(0.0)
            .bg(palette.accent_soft)
            .child(Key::CollabLocalShareEnableCloud.t(locale));
            sections.push(section(
                None,
                [control_row(
                    Key::CollabLocalShareSyncAffineCloud.t(locale),
                    Key::SettingsStorageSyncCloudDesc.t(locale),
                    button,
                    stacked,
                    palette,
                )
                .snapshot(
                    ui::snap_id!("desktop.settings.storage.sync_cloud"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(Key::CollabLocalShareSyncAffineCloud.t(locale))],
                palette,
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !web {
            sections.push(self.native_usage(locale, window, app));
            if export_allowed {
                sections.push(self.backup_section(
                    &workspace.id,
                    locale,
                    stacked,
                    stops,
                    window,
                    app,
                ));
            }
        }
        sections.extend(self.unused_blobs_section(stops, window, app));
        sections
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct NativeUsage {
    key: Option<UsageKey>,
    generation: u64,
    blob_count: usize,
    blob_bytes: usize,
    complete: bool,
    loading: bool,
}

#[cfg(not(target_arch = "wasm32"))]
fn key_requires_disk(usage: &NativeUsage) -> bool {
    usage.key.as_ref().is_some_and(|key| key.backing.is_some())
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, PartialEq, Eq)]
struct UsageKey {
    workspace_id: String,
    root_revision: u64,
    documents: usize,
    editor_blobs: usize,
    backing: Option<(std::path::PathBuf, usize)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl SettingsModal {
    fn native_usage(&self, locale: ui_i18n::Locale, window: &mut Window, app: &mut App) -> Div {
        let shell = self.shell.read(app);
        let store = &shell.state().store;
        let workspace = store.active_workspace();
        let docs = store.docs.len();
        let key = UsageKey {
            workspace_id: workspace.id.clone(),
            root_revision: store.directory.db().root().revision(),
            documents: docs,
            editor_blobs: shell.editor_host().workspace_blob_revision(&workspace.id),
            backing: store
                .sqlite_backing
                .as_ref()
                .map(|backing| (backing.path.clone(), backing.blob_count)),
        };
        let state = window.use_keyed_state("desktop.settings.storage.usage", app, |_, _| {
            NativeUsage::default()
        });
        if state.read(app).key.as_ref() != Some(&key) {
            let (blob_count, blob_bytes) = if key.backing.is_some() {
                (0, 0)
            } else {
                self.shell
                    .read(app)
                    .editor_host()
                    .workspace_blob_stats(&key.workspace_id)
            };
            let generation = state.update(app, |usage, _| {
                let generation = usage.generation.wrapping_add(1);
                *usage = NativeUsage {
                    key: Some(key.clone()),
                    generation,
                    blob_count,
                    blob_bytes,
                    complete: false,
                    loading: key.backing.is_some(),
                };
                generation
            });
            if let Some((path, _)) = key.backing.clone() {
                let executor = app.background_executor().clone();
                let stats = state.downgrade();
                window
                    .spawn(app, async move |cx| {
                        let result = executor
                            .spawn(async move {
                                let runtime = tokio::runtime::Builder::new_current_thread()
                                    .enable_all()
                                    .build()?;
                                runtime.block_on(async move {
                                    let db = affine_store::sqlite::SqliteDocStorage::open_read_only(
                                        path.to_string_lossy(),
                                    );
                                    let stats = db.get_blob_stats().await?;
                                    Ok::<_, anyhow::Error>((
                                        usize::try_from(stats.count)?,
                                        usize::try_from(stats.total_bytes)?,
                                    ))
                                })
                            })
                            .await;
                        let _ = cx.update(|_, app| {
                            let _ = stats.update(app, |usage, cx| {
                                if usage.generation == generation {
                                    usage.loading = false;
                                    if let Ok((count, bytes)) = result {
                                        usage.blob_count = count;
                                        usage.blob_bytes = bytes;
                                        usage.complete = true;
                                    }
                                    cx.notify();
                                }
                            });
                        });
                    })
                    .detach();
            }
        }
        let usage = state.read(app);
        let palette = self.palette;
        let count = affine_i18n::settings_storage_documents(locale, &docs);
        let label = if key_requires_disk(usage) {
            Key::SettingsStorageBlobs.t(locale)
        } else {
            Key::SettingsStorageLoadedBlobs.t(locale)
        };
        let bytes = if usage.loading {
            Key::SettingsStorageLoading.t(locale).to_owned()
        } else if !usage.complete && key_requires_disk(usage) {
            Key::SettingsStorageUsageUnavailable.t(locale).to_owned()
        } else {
            affine_i18n::settings_storage_blob_usage(
                locale,
                &usage.blob_count,
                &format_bytes(usage.blob_bytes),
            )
        };
        section(
            Some(Key::SettingsStorageStorageUse.t(locale)),
            [
                setting_row(
                    Key::SettingsStorageWorkspace.t(locale),
                    count.clone(),
                    palette,
                )
                .snapshot(
                    ui::snap_id!("desktop.settings.storage.documents"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(count),
                setting_row(label, bytes.clone(), palette)
                    .snapshot(
                        ui::snap_id!("desktop.settings.storage.blobs"),
                        Some(ui::snap_id!("{MODAL_ID}")),
                    )
                    .snapshot_text(bytes),
            ],
            palette,
        )
    }
}
