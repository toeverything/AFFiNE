//! Workspace storage, local storage use, and backup export.

use ui::{App, Div, InteractiveElement, ParentElement, Styled, Window, px};

use super::{
    MODAL_ID, SettingsModal, WorkspaceStorage, WorkspaceSummary,
    controls::{FocusStops, control_row, section},
    navigation::action,
    pages::setting_row,
};

#[cfg(not(target_arch = "wasm32"))]
use {
    super::{file_save::replace_file, i18n::SettingsStrings},
    ui::div,
};

const ENABLE_CLOUD: &str = "desktop.settings.storage.enable_cloud";
#[cfg(not(target_arch = "wasm32"))]
const EXPORT: &str = "desktop.settings.storage.export";

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct ExportFeedback {
    busy: bool,
    outcome: Option<Result<String, String>>,
}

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

#[cfg(not(target_arch = "wasm32"))]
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
        #[cfg(not(target_arch = "wasm32"))]
        if !self.shell.read(app).state().web_chrome {
            self.load_workspace_role(app);
        }
        let shell = self.shell.read(app);
        #[cfg(not(target_arch = "wasm32"))]
        let export_allowed = can_export_backup(shell);
        let state = shell.state();
        let workspace = state.store.active_workspace().clone();
        let storage = WorkspaceStorage::of(shell);
        let web = cfg!(target_family = "wasm") || state.web_chrome;
        let ls = crate::i18n::local_share(crate::i18n::Locale::parse(&state.display_language));
        #[cfg(not(target_arch = "wasm32"))]
        let settings_strings = super::i18n::strings_for(&state.display_language);
        let (title, detail) = WorkspaceSummary::of(shell).storage;
        let detail = if web && storage == WorkspaceStorage::Device {
            "This workspace is saved in IndexedDB in this browser. It does not sync to AFFiNE Cloud."
        } else {
            detail
        };
        let panel = setting_row(title.clone(), detail, palette)
            .snapshot("desktop.settings.storage.panel", Some(MODAL_ID))
            .snapshot_text(format!("{title}\n{detail}"));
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
            .snapshot_text(ls.enable_cloud)
            .h(px(32.0))
            .px(px(10.0))
            .flex_shrink(0.0)
            .bg(palette.accent_soft)
            .child(ls.enable_cloud);
            sections.push(section(
                None,
                [control_row(
                    ls.sync_affine_cloud,
                    "Access this workspace from your other devices.",
                    button,
                    stacked,
                    palette,
                )
                .snapshot("desktop.settings.storage.sync_cloud", Some(MODAL_ID))
                .snapshot_text(ls.sync_affine_cloud)],
                palette,
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !web {
            sections.push(self.native_usage(window, app));
            if export_allowed {
                sections.push(self.backup_section(
                    &workspace.id,
                    settings_strings,
                    stacked,
                    stops,
                    window,
                    app,
                ));
            }
        }
        sections
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn backup_section(
        &self,
        workspace_id: &str,
        t: &SettingsStrings,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        use std::io::Write as _;

        let palette = self.palette;
        let feedback = window.use_keyed_state(
            ui::SharedString::from(format!("{EXPORT}.{workspace_id}")),
            app,
            |_, _| ExportFeedback::default(),
        );
        let shell = self.shell.downgrade();
        let on_export = feedback.clone();
        let workspace_id = workspace_id.to_owned();
        let button = action(EXPORT, palette, stops, window, app, move |window, app| {
            if on_export.read(app).busy {
                return;
            }
            let Ok(Some(name)) = shell.read_with(app, |shell, _| {
                let ws = shell.state().store.active_workspace();
                (ws.id == workspace_id && can_export_backup(shell)).then(|| {
                    let name: String = ws
                        .name
                        .trim()
                        .chars()
                        .map(|ch| {
                            if ch.is_alphanumeric() || ch == '-' {
                                ch
                            } else {
                                '_'
                            }
                        })
                        .take(100)
                        .collect();
                    let stem = if name.is_empty() { "workspace" } else { &name };
                    format!("{stem}.affine")
                })
            }) else {
                return;
            };
            let directory =
                std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            let pick = app.prompt_for_new_path(&directory, Some(&name));
            let executor = app.background_executor().clone();
            on_export.update(app, |feedback, cx| {
                feedback.busy = true;
                feedback.outcome = None;
                cx.notify();
            });
            let feedback = on_export.clone();
            let shell = shell.clone();
            let workspace_id = workspace_id.clone();
            window
                .spawn(app, async move |cx| {
                    let outcome = match pick.await {
                        Ok(Ok(Some(path))) => {
                            let produced = cx.update(|_, app| {
                                shell.update(app, |shell, cx| {
                                    if shell.state().store.active_workspace().id != workspace_id
                                        || !can_export_backup(shell)
                                    {
                                        return Ok(None);
                                    }
                                    shell.export_active_workspace_backup(cx).map(Some)
                                })
                            });
                            match produced {
                                Ok(Ok(Ok(Some(backup)))) => {
                                    let saved = executor
                                        .spawn(async move {
                                            replace_file(&path, |file| {
                                                file.write_all(&backup.bytes)
                                            })
                                            .map(|()| {
                                                format!(
                                                    "Exported {} ({})",
                                                    path.display(),
                                                    format_bytes(backup.bytes.len())
                                                )
                                            })
                                            .map_err(
                                                |err| format!("Could not save the backup. {err}"),
                                            )
                                        })
                                        .await;
                                    Some(saved)
                                }
                                Ok(Ok(Err(err))) => Some(Err(err.to_string())),
                                _ => None,
                            }
                        }
                        Ok(Err(err)) => Some(Err(err.to_string())),
                        Ok(Ok(None)) | Err(_) => None,
                    };
                    let _ = cx.update(|_, app| {
                        feedback.update(app, |feedback, cx| {
                            feedback.busy = false;
                            feedback.outcome = outcome;
                            cx.notify();
                        });
                    });
                })
                .detach();
        })
        .h(px(32.0))
        .px(px(14.0))
        .flex_shrink(0.0)
        .bg(palette.accent_soft)
        .child(if feedback.read(app).busy {
            "Exporting…"
        } else {
            t.export_workspace
        });
        let status = feedback.read(app).outcome.as_ref().map(|result| {
            let (text, color) = match result {
                Ok(text) => (text, palette.text_secondary),
                Err(text) => (text, palette.danger),
            };
            div()
                .snapshot("desktop.settings.storage.export_status", Some(MODAL_ID))
                .snapshot_text(text.clone())
                .text_size(px(12.0))
                .text_color(color)
                .child(text.clone())
        });
        section(
            Some(t.backup_section),
            std::iter::once(control_row(
                t.full_backup,
                t.full_backup_desc,
                button,
                stacked,
                palette,
            ))
            .chain(status),
            palette,
        )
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
    backing: Option<(std::path::PathBuf, usize)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl SettingsModal {
    fn native_usage(&self, window: &mut Window, app: &mut App) -> Div {
        let shell = self.shell.read(app);
        let store = &shell.state().store;
        let workspace = store.active_workspace();
        let docs = store.docs.len();
        let key = UsageKey {
            workspace_id: workspace.id.clone(),
            root_revision: store.directory.db().root().revision(),
            documents: docs,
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
                                    let blobs = db.list_blobs().await?;
                                    let bytes = blobs
                                        .iter()
                                        .filter_map(|blob| usize::try_from(blob.size).ok())
                                        .sum();
                                    Ok::<_, anyhow::Error>((blobs.len(), bytes))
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
        let count = format!("{docs} documents");
        let label = if key_requires_disk(usage) {
            "Blobs"
        } else {
            "Loaded blobs"
        };
        let bytes = if usage.loading {
            "Loading…".to_owned()
        } else if !usage.complete && key_requires_disk(usage) {
            "Storage use unavailable".to_owned()
        } else {
            format!(
                "{} blobs, {}",
                usage.blob_count,
                format_bytes(usage.blob_bytes)
            )
        };
        section(
            Some("Storage use"),
            [
                setting_row("Workspace", count.clone(), palette)
                    .snapshot("desktop.settings.storage.documents", Some(MODAL_ID))
                    .snapshot_text(count),
                setting_row(label, bytes.clone(), palette)
                    .snapshot("desktop.settings.storage.blobs", Some(MODAL_ID))
                    .snapshot_text(bytes),
            ],
            palette,
        )
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn backup_requires_confirmed_ownership_for_cloud_workspaces() {
        use crate::WorkspaceKind::{Cloud, Local};
        for (kind, owner, expected) in [
            (Local, None, true),
            (Cloud, Some(true), true),
            (Cloud, Some(false), false),
            (Cloud, None, false),
        ] {
            assert_eq!(backup_allowed(kind, owner), expected);
        }
    }

    #[test]
    fn failed_backup_preserves_the_previous_file_and_removes_the_temp_file() {
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let dir = std::env::temp_dir().join(format!("affine-backup-test-{nonce:x}"));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("Demo.affine");
        std::fs::write(&path, b"old").unwrap();
        let result = replace_file(&path, |file| {
            file.write_all(b"partial")?;
            Err(std::io::Error::other("Injected write failure"))
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        replace_file(&path, |file| file.write_all(b"replacement")).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
