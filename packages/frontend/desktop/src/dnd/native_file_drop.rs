//! Receive typed file paths from the native window and read them off the UI thread.

use std::{fs::File, io::Read, path::Path};

use ui::{Div, DragMoveEvent, ExternalPaths, InteractiveElement, WeakEntity};

use super::external::{ExternalBatch, MAX_FILES, file_limit};
use crate::workbench::DesktopShellView;

pub(super) fn receive(root: Div, shell: Option<WeakEntity<DesktopShellView>>) -> Div {
    let Some(hover) = shell else { return root };
    let drop = hover.clone();
    let exit = hover.clone();
    root.on_drag_move(move |event: &DragMoveEvent<ExternalPaths>, window, app| {
        let _ = hover.update(app, |shell, cx| {
            if !shell.dnd.native_drag_canceled {
                shell.dnd.native_hover_was_active |= window.is_window_active();
                shell.hover_external_drop(event.event.position, window, false, cx);
            }
        });
    })
    .on_file_drop_exit(move |_, _, app| {
        let _ = exit.update(app, |shell, cx| {
            shell.dnd.native_drag_canceled = false;
            shell.dnd.native_hover_was_active = false;
            // AppKit also sends Exited after a successful Submit.
            if shell.dnd.external_hover.is_some() {
                shell.cancel_external_drop(cx);
            }
        });
    })
    .on_drop(move |paths: &ExternalPaths, window, app| {
        let _ = drop.update(app, |shell, cx| {
            shell.dnd.native_hover_was_active = false;
            if std::mem::take(&mut shell.dnd.native_drag_canceled) {
                return;
            }
            let Some(token) = shell.begin_external_drop(
                window.mouse_position(),
                window,
                window.is_window_active(),
                cx,
            ) else {
                return;
            };
            let paths = paths.clone();
            let worker = cx
                .background_executor()
                .spawn(async move { read_paths(&paths) });
            let shell = cx.weak_entity();
            window
                .spawn(cx, async move |cx| {
                    let batch = worker.await;
                    let _ = cx.update(|window, app| {
                        let _ = shell.update(app, |shell, cx| {
                            shell.finish_external_drop(token, batch, window, cx);
                        });
                    });
                })
                .detach();
        });
    })
}

fn read_paths(paths: &ExternalPaths) -> ExternalBatch {
    let mut batch = ExternalBatch {
        rejected: paths.paths().len().saturating_sub(MAX_FILES),
        ..Default::default()
    };
    for path in paths.paths().iter().take(MAX_FILES) {
        if let Some((name, bytes)) = read_file(path) {
            batch.push_file(name, String::new(), bytes);
        } else {
            batch.rejected += 1;
        }
    }
    batch
}

fn read_file(path: &Path) -> Option<(String, Vec<u8>)> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let limit = file_limit(&name, "") as u64;
    // Check regular files before opening so a pipe or device does not block the reader.
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    Some((name, bytes))
}
