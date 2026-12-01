//! Storage summary and native local `.affine` backup export for `Settings -> Storage`.

#[cfg(not(target_arch = "wasm32"))]
use std::rc::Rc;

use ui::{App, InteractiveElement, Window};
#[cfg(not(target_arch = "wasm32"))]
use ui::{FontWeight, MouseButton, ParentElement, StatefulInteractiveElement, Styled, div, px};

use super::{
    MODAL_ID, SettingsModal, WorkspaceSummary,
    controls::{FocusStops, section},
    pages::setting_row,
};
#[cfg(not(target_arch = "wasm32"))]
use super::{
    controls::{control_row, focus_stop},
    i18n::strings_for,
};

#[cfg(not(target_arch = "wasm32"))]
const EXPORT_WORKSPACE_RUNTIME_ID: &str = "settings-storage-export";
#[cfg(not(target_arch = "wasm32"))]
const EXPORT_STATE_RUNTIME_ID: &str = "settings-storage-export-state";

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
struct ExportFeedback {
    status: Option<String>,
    error: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
struct UnpublishedBackup(Option<std::path::PathBuf>);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for UnpublishedBackup {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn write_unique_backup_in(
    dir: &std::path::Path,
    filename: &str,
    bytes: &[u8],
) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write as _;

    publish_backup(dir, filename, |file| file.write_all(bytes))
}

#[cfg(not(target_arch = "wasm32"))]
fn publish_backup(
    dir: &std::path::Path,
    filename: &str,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<std::path::PathBuf> {
    use std::{
        fs::{File, OpenOptions},
        io::ErrorKind,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(dir)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }

    let (temp, mut file) = loop {
        let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let temp = dir.join(format!(".affine-export-{pid}-{serial}.tmp"));
        match options.open(&temp) {
            Ok(file) => break (temp, file),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    };
    let _temp_cleanup = UnpublishedBackup(Some(temp.clone()));
    let result = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    result?;

    #[cfg(unix)]
    let mut try_link = true;
    let stem = filename.strip_suffix(".affine").unwrap_or(filename);
    for index in 0usize.. {
        let dest = dir.join(if index == 0 {
            format!("{stem}.affine")
        } else {
            format!("{stem}-{index}.affine")
        });
        #[cfg(unix)]
        if try_link {
            match std::fs::hard_link(&temp, &dest) {
                Ok(()) => return Ok(dest),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::Unsupported | ErrorKind::CrossesDevices
                    ) =>
                {
                    try_link = false;
                }
                Err(err) => return Err(err),
            }
        }

        let mut source = File::open(&temp)?;
        match options.open(&dest) {
            Ok(mut file) => {
                let mut cleanup = UnpublishedBackup(Some(dest.clone()));
                let result = std::io::copy(&mut source, &mut file).and_then(|_| file.sync_all());
                drop(file);
                result?;
                cleanup.0 = None;
                return Ok(dest);
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::other("No backup name is available"))
}

#[cfg(not(target_arch = "wasm32"))]
fn deliver_backup(filename: &str, bytes: &[u8]) -> anyhow::Result<(String, usize)> {
    let dest = write_unique_backup_in(&std::env::temp_dir(), filename, bytes)?;
    Ok((dest.display().to_string(), bytes.len()))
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
    ) -> Vec<ui::Div> {
        let palette = self.palette;
        let shell_read = self.shell.read(app);
        let (storage, detail) = WorkspaceSummary::of(shell_read).storage;
        let snapshot_text = format!("{storage}\n{detail}");
        let panel = setting_row(storage, detail, palette)
            .snapshot(
                ui::snap_id!("desktop.settings.storage.panel"),
                Some(MODAL_ID),
            )
            .snapshot_text(snapshot_text);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (stacked, stops, window);
            vec![section(None, [panel], palette)]
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut sections = vec![section(None, [panel], palette)];
            if !shell_read.state().web_chrome {
                let t = strings_for(&shell_read.state().display_language);
                let export_state = window.use_keyed_state(EXPORT_STATE_RUNTIME_ID, app, |_, _| {
                    ExportFeedback::default()
                });
                let export_snapshot = export_state.read(app).clone();

                let stop = focus_stop(EXPORT_WORKSPACE_RUNTIME_ID, stops, window, app);
                let focused = stop.handle.is_focused(window);
                let keyboard = window.last_input_was_keyboard();
                let click_focus = stop.handle.clone();
                let run_export: Rc<dyn Fn(&mut App)> = {
                    let shell = self.shell.downgrade();
                    let export_state = export_state.clone();
                    Rc::new(move |app: &mut App| {
                        let result = shell.update(app, |view, cx| {
                            let backup = view.export_active_workspace_backup(cx)?;
                            deliver_backup(&backup.filename, &backup.bytes)
                        });
                        if let Ok(outcome) = result {
                            match outcome {
                                Ok((target, len)) => {
                                    let summary =
                                        format!("Exported {target} ({})", format_bytes(len));
                                    export_state.update(app, |state, cx| {
                                        state.status = Some(summary);
                                        state.error = None;
                                        cx.notify();
                                    });
                                }
                                Err(err) => {
                                    export_state.update(app, |state, cx| {
                                        state.status = None;
                                        state.error = Some(err.to_string());
                                        cx.notify();
                                    });
                                }
                            }
                        }
                    })
                };
                let click_export = run_export.clone();
                let key_export = run_export;
                let key_stop = stop.clone();

                let export_button = div()
                    .id(EXPORT_WORKSPACE_RUNTIME_ID)
                    .snapshot(
                        ui::snap_id!("desktop.settings.storage.export"),
                        Some(MODAL_ID),
                    )
                    .snapshot_focused(focused)
                    .track_focus(&stop.handle)
                    .relative()
                    .h(px(32.0))
                    .px(px(14.0))
                    .rounded(px(8.0))
                    .bg(palette.accent)
                    .hover(move |s| s.bg(palette.accent.opacity(0.88)))
                    .border_1()
                    .border_color(if focused && keyboard {
                        palette.text_primary
                    } else {
                        ui::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink(0.0)
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::white())
                    .on_mouse_down(MouseButton::Left, move |_, window, app| {
                        window.focus(&click_focus, app);
                    })
                    .on_click(move |_, _, app| {
                        click_export(app);
                    })
                    .on_key_down(move |event, window, app| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space")
                            && !event.keystroke.modifiers.modified()
                        {
                            key_stop.reveal(window);
                            key_export(app);
                            window.prevent_default();
                            app.stop_propagation();
                        }
                    })
                    .child(stop.probe())
                    .child(t.export_workspace);

                let mut backup_rows = vec![control_row(
                    t.full_backup,
                    t.full_backup_desc,
                    export_button,
                    stacked,
                    palette,
                )];
                if let Some(status) = export_snapshot.status {
                    backup_rows.push(
                        div().child(
                            div()
                                .id("settings-storage-export-status")
                                .snapshot(
                                    ui::snap_id!("desktop.settings.storage.export_status"),
                                    Some(MODAL_ID),
                                )
                                .snapshot_text(status.clone())
                                .text_size(px(12.0))
                                .text_color(palette.accent)
                                .child(status),
                        ),
                    );
                } else if let Some(err) = export_snapshot.error {
                    backup_rows.push(
                        div().child(
                            div()
                                .id("settings-storage-export-status")
                                .snapshot(
                                    ui::snap_id!("desktop.settings.storage.export_status"),
                                    Some(MODAL_ID),
                                )
                                .snapshot_text(err.clone())
                                .text_size(px(12.0))
                                .text_color(palette.danger)
                                .child(err),
                        ),
                    );
                }
                sections.push(section(Some(t.backup_section), backup_rows, palette));
            }
            sections
        }
    }
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_arch = "wasm32"))]
    use super::*;
    use std::io::Write as _;

    #[test]
    fn failed_backup_write_leaves_the_directory_empty() {
        let dir = backup_test_directory();
        let result = publish_backup(&dir, "Demo.affine", |file| {
            file.write_all(&[0; 4096])?;
            Err(std::io::Error::other("Injected write failure"))
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn backup_publishes_complete_bytes_at_the_first_free_name() {
        let dir = backup_test_directory();
        std::fs::write(dir.join("Demo.affine"), b"original").unwrap();
        for (name, bytes) in [("Demo-1.affine", b"first"), ("Demo-2.affine", b"other")] {
            let path = write_unique_backup_in(&dir, "Demo.affine", bytes).unwrap();
            assert_eq!(path, dir.join(name));
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
        assert_eq!(std::fs::read(dir.join("Demo.affine")).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn backup_test_directory() -> std::path::PathBuf {
        let nonce = blocksuite_playground_doc::try_random_client_id().unwrap();
        let dir = std::env::temp_dir().join(format!("affine-backup-test-{nonce:x}"));
        std::fs::create_dir(&dir).unwrap();
        dir
    }
}
