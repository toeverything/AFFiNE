//! Full and quick `.affine` backup export of the active workspace.

use std::io::Write as _;

use affine_i18n::Key;
use ui::{
    App, Context, Div, InteractiveElement, ParentElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{can_export_backup, format_bytes};
use crate::{
    doc_store::WorkspaceBackup,
    settings_modal::{
        MODAL_ID, SettingsModal,
        controls::{FocusStops, control_row, focus_stop, section},
        file_save::replace_file,
        navigation::{bind_action, button_with_snapshot},
    },
    workbench::DesktopShellView,
};

const EXPORT_FULL: &str = "desktop.settings.storage.export";
const EXPORT_FULL_KEY: &str = "settings-storage-export";
const EXPORT_QUICK: &str = "desktop.settings.storage.export_quick";
const EXPORT_QUICK_KEY: &str = "settings-storage-export-quick";

/// What a `.affine` backup holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BackupKind {
    /// Every document and every stored file.
    Full,
    /// Every document and no file.
    Quick,
}

#[derive(Default)]
struct ExportFeedback {
    busy: Option<BackupKind>,
    outcome: Option<Result<String, String>>,
}

/// The file name of a backup of the workspace `name`.
pub(super) fn backup_file_name(name: &str) -> String {
    let name: String = name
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
}

impl DesktopShellView {
    /// Merge the open editors into the store and copy what the memory holds of the active
    /// workspace. The returned step reads the rest from the store. Run it on a background thread.
    pub(super) fn export_active_workspace(
        &mut self,
        kind: BackupKind,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<impl FnOnce() -> anyhow::Result<WorkspaceBackup> + Send + use<>> {
        let mut export = self.start_active_workspace_export(cx)?;
        let blobs =
            (kind == BackupKind::Full).then(|| self.start_active_workspace_files(&mut export));
        let now_ms = self.state().logical_clock_ms;
        Ok(move || export.into_backup(blobs.as_ref(), now_ms))
    }
}

impl SettingsModal {
    pub(super) fn backup_section(
        &self,
        workspace_id: &str,
        locale: Locale,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Div {
        let palette = self.palette;
        let feedback =
            window.use_keyed_state((EXPORT_FULL_KEY, ui::hash(&workspace_id)), app, |_, _| {
                ExportFeedback::default()
            });
        let busy = feedback.read(app).busy;
        let rows = [
            (
                BackupKind::Full,
                EXPORT_FULL_KEY,
                ui::snap_id!("{EXPORT_FULL}"),
                Key::SettingsGeneralFullBackup.t(locale),
                Key::SettingsGeneralFullBackupDesc.t(locale),
            ),
            (
                BackupKind::Quick,
                EXPORT_QUICK_KEY,
                ui::snap_id!("{EXPORT_QUICK}"),
                Key::SettingsStorageQuickExport.t(locale),
                Key::SettingsStorageQuickExportDesc.t(locale),
            ),
        ]
        .map(|(kind, id, snapshot, label, description)| {
            let primary = kind == BackupKind::Full;
            let text = if busy == Some(kind) {
                Key::SettingsStorageExporting.t(locale)
            } else {
                label
            };
            let button = self
                .export_button(
                    kind,
                    id,
                    snapshot,
                    workspace_id,
                    locale,
                    &feedback,
                    stops,
                    window,
                    app,
                )
                .h(px(32.0))
                .px(px(12.0))
                .gap(px(4.0))
                .flex_shrink(0.0)
                .opacity(if busy.is_some_and(|busy| busy != kind) {
                    0.5
                } else {
                    1.0
                })
                .map(|button| {
                    if primary {
                        // The `primary` variant of the web `Button`, with its `ExportIcon` prefix.
                        button
                            .bg(palette.accent)
                            .border_color(palette.accent)
                            .text_color(ui::white())
                            .child(
                                svg()
                                    .data(icons::EXPORT.svg.as_bytes())
                                    .size(px(16.0))
                                    .flex_shrink(0.0)
                                    .text_color(ui::white()),
                            )
                    } else {
                        button.bg(palette.bg_surface).border_color(palette.border)
                    }
                })
                .snapshot_text(text)
                .child(text);
            control_row(label, description, button, stacked, palette)
        });
        let status = feedback.read(app).outcome.as_ref().map(|result| {
            let (text, color) = match result {
                Ok(text) => (text, palette.text_secondary),
                Err(text) => (text, palette.danger),
            };
            div()
                .snapshot(
                    ui::snap_id!("desktop.settings.storage.export_status"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(text.clone())
                .text_size(px(12.0))
                .text_color(color)
                .child(text.clone())
        });
        section(
            Some(Key::SettingsGeneralBackupSection.t(locale)),
            rows.into_iter().chain(status),
            palette,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn export_button(
        &self,
        kind: BackupKind,
        id: &'static str,
        snapshot: ui::SnapshotId,
        workspace_id: &str,
        locale: Locale,
        feedback: &ui::Entity<ExportFeedback>,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> ui::Stateful<Div> {
        let shell = self.shell.downgrade();
        let feedback = feedback.clone();
        let workspace_id = workspace_id.to_owned();
        let ButtonColors { hover, focus_ring } = ButtonColors::of(kind, self.palette);
        let stop = focus_stop(id, stops, window, app);
        let trigger = button_with_snapshot(id, snapshot)
            .border_1()
            .border_color(ui::transparent_black())
            .focus_visible(move |style| style.border_color(focus_ring))
            .hover(move |style| style.bg(hover));
        bind_action(trigger, stop, window, move |window, app| {
            if feedback.read(app).busy.is_some() {
                return;
            }
            let Ok(Some(name)) = shell.read_with(app, |shell, _| {
                let ws = shell.state().store.active_workspace();
                (ws.id == workspace_id && can_export_backup(shell))
                    .then(|| backup_file_name(&ws.name))
            }) else {
                return;
            };
            let directory =
                std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            let pick = app.prompt_for_new_path(&directory, Some(&name));
            let executor = app.background_executor().clone();
            feedback.update(app, |feedback, cx| {
                feedback.busy = Some(kind);
                feedback.outcome = None;
                cx.notify();
            });
            let feedback = feedback.clone();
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
                                    shell.export_active_workspace(kind, cx).map(Some)
                                })
                            });
                            match produced {
                                Ok(Ok(Ok(Some(export)))) => Some(
                                    executor
                                        .spawn(async move {
                                            let backup =
                                                export().map_err(|error| format!("{error:#}"))?;
                                            save_backup(locale, &path, &backup)
                                        })
                                        .await,
                                ),
                                Ok(Ok(Err(err))) => Some(Err(err.to_string())),
                                _ => None,
                            }
                        }
                        Ok(Err(err)) => Some(Err(err.to_string())),
                        Ok(Ok(None)) | Err(_) => None,
                    };
                    let _ = cx.update(|_, app| {
                        feedback.update(app, |feedback, cx| {
                            feedback.busy = None;
                            feedback.outcome = outcome;
                            cx.notify();
                        });
                    });
                })
                .detach();
        })
    }
}

/// The hover fill and the focus ring of a backup button.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ButtonColors {
    hover: ui::Hsla,
    focus_ring: ui::Hsla,
}

impl ButtonColors {
    /// The `primary` web `Button` of `Full Backup` darkens its brand fill on hover and rings
    /// its focus in the text color, which stands out on the brand fill. The other button takes
    /// the colors of the settings actions.
    fn of(kind: BackupKind, palette: crate::DesktopPalette) -> Self {
        match kind {
            BackupKind::Full => Self {
                hover: palette.accent.opacity(0.88),
                focus_ring: palette.text_primary,
            },
            BackupKind::Quick => Self {
                hover: palette.hover_color,
                focus_ring: palette.accent,
            },
        }
    }
}

/// Write `backup` to `path` in full or keep the previous file.
pub(super) fn save_backup(
    locale: Locale,
    path: &std::path::Path,
    backup: &WorkspaceBackup,
) -> Result<String, String> {
    replace_file(path, |file| file.write_all(&backup.bytes))
        .map(|()| {
            affine_i18n::settings_storage_exported(
                locale,
                &path.display(),
                &format_bytes(backup.bytes.len()),
            )
        })
        .map_err(|err| affine_i18n::settings_storage_save_failed(locale, &err))
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::{BackupKind, ButtonColors};

    #[test]
    fn full_backup_focus_ring_stands_out_on_the_brand_fill() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let palette = crate::palette_for(theme);
            let full = ButtonColors::of(BackupKind::Full, palette);
            assert_ne!(full.focus_ring, palette.accent, "{theme:?}");
            assert_eq!(full.focus_ring, palette.text_primary, "{theme:?}");
            let quick = ButtonColors::of(BackupKind::Quick, palette);
            assert_eq!(quick.focus_ring, palette.accent, "{theme:?}");
        }
    }
}
