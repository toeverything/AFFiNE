use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context as _, Result, ensure};
use playground::{DownloadOrigin, DownloadedBlob, PlaygroundView};
use ui::{App, Entity, PathPromptOptions, Window};

use super::{
    ExportFile, ExportFormat, ImportFormat, MAX_FILE_BYTES, SourceFile, check_file_count,
    file_stem, pdf, show_error,
};

pub(crate) fn choose_files(
    format: ImportFormat,
    label: &'static str,
    window: &Window,
    cx: &App,
    done: impl FnOnce(Result<Vec<SourceFile>>, &mut Window, &mut App) + 'static,
) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        multiple: true,
        prompt: Some(label.into()),
        ..Default::default()
    });
    let executor = cx.background_executor().clone();
    window
        .spawn(cx, async move |cx| {
            let result = match picked.await {
                Ok(Ok(Some(paths))) => {
                    executor
                        .spawn(async move { read_files(paths, format) })
                        .await
                }
                Ok(Ok(None)) => Ok(Vec::new()),
                Ok(Err(error)) => Err(error),
                Err(_) => Ok(Vec::new()),
            };
            let _ = cx.update(|window, cx| done(result, window, cx));
        })
        .detach();
}

fn read_files(paths: Vec<PathBuf>, format: ImportFormat) -> Result<Vec<SourceFile>> {
    check_file_count(paths.len())?;
    let mut remaining = MAX_FILE_BYTES;
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .context("The file has no name.")?
                .to_string_lossy()
                .into_owned();
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let valid = match format {
                ImportFormat::Markdown => matches!(extension.as_str(), "md" | "markdown"),
                ImportFormat::Html => matches!(extension.as_str(), "html" | "htm"),
                ImportFormat::Snapshot => true,
            };
            ensure!(valid, "{name} has an unsupported file extension.");
            let mut bytes = Vec::new();
            File::open(&path)?
                .take(remaining as u64 + 1)
                .read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() <= remaining,
                "Select files totaling no more than 64 MB."
            );
            remaining -= bytes.len();
            Ok(SourceFile { name, bytes })
        })
        .collect()
}

pub(crate) fn deliver(
    format: ExportFormat,
    file: ExportFile,
    on_outcome: impl FnOnce(bool, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    save(format, file, |_| true, on_outcome, window, cx);
}

#[allow(clippy::too_many_arguments)]
fn run_visual_capture(
    format: ExportFormat,
    name: String,
    editor: Entity<PlaygroundView>,
    request_seq: u64,
    stamp: playground::CapturePreflightStamp,
    can_export: impl Fn(&App) -> bool + 'static,
    on_outcome: impl FnOnce(bool, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    if !can_export(cx)
        || editor.read(cx).visual_capture_request_seq() != request_seq
        || !editor.read(cx).matches_capture_stamp(&stamp)
    {
        return;
    }
    match format {
        ExportFormat::Png => match capture_png(&editor, window, cx) {
            Ok(bytes) => save(
                format,
                ExportFile { name, bytes },
                can_export,
                on_outcome,
                window,
                cx,
            ),
            Err(_) => on_outcome(false, cx),
        },
        ExportFormat::Pdf => {
            let capture = match PlaygroundView::capture_full_document_rgba(&editor, window, cx) {
                Ok(capture) => capture,
                Err(_) => return on_outcome(false, cx),
            };
            let executor = cx.background_executor().clone();
            window
                .spawn(cx, async move |cx| {
                    let result = executor
                        .spawn(async move { pdf::encode(capture.rgba()) })
                        .await;
                    let _ = cx.update(|window, cx| {
                        if !can_export(cx) {
                            return;
                        }
                        match result {
                            Ok(bytes) => save(
                                format,
                                ExportFile { name, bytes },
                                can_export,
                                on_outcome,
                                window,
                                cx,
                            ),
                            Err(_) => on_outcome(false, cx),
                        }
                    });
                })
                .detach();
        }
        _ => on_outcome(false, cx),
    }
}

pub(crate) fn deliver_visual(
    format: ExportFormat,
    title: &str,
    editor: Entity<PlaygroundView>,
    can_export: impl Fn(&App) -> bool + 'static,
    on_outcome: impl FnOnce(bool, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let extension = if format == ExportFormat::Png {
        "png"
    } else {
        "pdf"
    };
    let name = format!("{}.{extension}", file_stem(title));
    let (request_seq, stamp, waiter) = editor.update(cx, |view, _| {
        let request_seq = view.next_visual_capture_request_seq();
        let (stamp, waiter) = view.prepare_full_document_capture_images();
        (request_seq, stamp, waiter)
    });
    let weak_editor = editor.downgrade();
    drop(editor);
    if let Some(waiter) = waiter {
        window
            .spawn(cx, async move |cx| {
                let _ = waiter.await;
                let _ = cx.update(|window, cx| {
                    let Some(editor) = weak_editor.upgrade() else {
                        return;
                    };
                    run_visual_capture(
                        format,
                        name,
                        editor,
                        request_seq,
                        stamp,
                        can_export,
                        on_outcome,
                        window,
                        cx,
                    );
                });
            })
            .detach();
    } else {
        // Capture after the menu action releases the shell and restores focus.
        window.defer(cx, move |window, cx| {
            let Some(editor) = weak_editor.upgrade() else {
                return;
            };
            run_visual_capture(
                format,
                name,
                editor,
                request_seq,
                stamp,
                can_export,
                on_outcome,
                window,
                cx,
            );
        });
    }
}

/// Capture the document as PNG at the pixel density of `window`.
fn capture_png(
    editor: &Entity<PlaygroundView>,
    window: &Window,
    cx: &mut App,
) -> Result<Vec<u8>, playground::CaptureError> {
    PlaygroundView::capture_full_document_png_with_scale(editor, window, window.scale_factor(), cx)
}

fn choose_destination(
    name: &str,
    cx: &App,
) -> impl Future<Output = Result<Option<PathBuf>>> + use<> {
    let directory = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let picked = cx.prompt_for_new_path(&directory, Some(name));
    async move { picked.await.unwrap_or(Ok(None)) }
}

pub(crate) fn save_file_bytes(
    suggested_name: &str,
    bytes: Vec<u8>,
    cx: &mut App,
) -> ui::Task<Result<crate::contributions::SaveFileOutcome, String>> {
    let name = suggested_name.to_owned();
    let picked = choose_destination(&name, cx);
    cx.spawn(async move |cx| {
        let path = match picked.await {
            Ok(Some(path)) => path,
            Ok(None) => return Ok(crate::contributions::SaveFileOutcome::Cancelled),
            Err(error) => return Err(format!("{error:#}")),
        };
        cx.background_executor()
            .spawn(async move {
                write_atomic(&path, &bytes)
                    .with_context(|| format!("Cannot write {name}."))
                    .map_err(|error| format!("{error:#}"))
            })
            .await?;
        Ok(crate::contributions::SaveFileOutcome::Saved)
    })
}

pub(crate) fn save_blob(
    blob: DownloadedBlob,
    origin: DownloadOrigin,
    editor: ui::WeakEntity<PlaygroundView>,
    cx: &mut App,
) -> ui::Task<bool> {
    let task = save_file_bytes(&blob.filename, blob.bytes, cx);
    cx.spawn(async move |cx| match task.await {
        Ok(crate::contributions::SaveFileOutcome::Saved) => true,
        Ok(
            crate::contributions::SaveFileOutcome::Cancelled
            | crate::contributions::SaveFileOutcome::Unsupported,
        ) => false,
        Err(error) => {
            let _ = editor.update_in(cx, |view, window, cx| {
                if view.download_origin() == origin {
                    let title = affine_i18n::Key::DocExportExportFailed.t(view.locale());
                    show_error(title, anyhow::anyhow!(error), window, cx);
                }
            });
            false
        }
    })
}

fn save(
    format: ExportFormat,
    mut file: ExportFile,
    can_export: impl Fn(&App) -> bool + 'static,
    on_outcome: impl FnOnce(bool, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let picked = choose_destination(&file.name, cx);
    let executor = cx.background_executor().clone();
    let print = format == ExportFormat::Print;
    if print {
        file.bytes.extend_from_slice(
            b"<script>addEventListener('load', () => print(), { once: true })</script>",
        );
    }
    window
        .spawn(cx, async move |cx| {
            let path = match picked.await {
                Ok(Some(path)) => path,
                Err(_) => {
                    let _ = cx.update(|_, cx| on_outcome(false, cx));
                    return;
                }
                _ => return,
            };
            if !matches!(cx.update(|_, cx| can_export(cx)), Ok(true)) {
                return;
            }
            let result = executor
                .spawn(async move {
                    write_file(format, &path, &file)?;
                    Ok::<_, anyhow::Error>(path)
                })
                .await;
            let _ = cx.update(|_, cx| match result {
                Ok(path) => {
                    if print {
                        cx.open_with_system(&path);
                    }
                    on_outcome(true, cx);
                }
                Err(_) => on_outcome(false, cx),
            });
        })
        .detach();
}

fn write_file(format: ExportFormat, path: &Path, file: &ExportFile) -> Result<()> {
    let result = if matches!(format, ExportFormat::Png | ExportFormat::Pdf) {
        write_atomic(path, &file.bytes)
    } else {
        fs::write(path, &file.bytes)
    };
    result.with_context(|| format!("Cannot write {}.", file.name))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);
    let mut destination = path.to_path_buf();
    while fs::symlink_metadata(&destination).is_ok_and(|meta| meta.file_type().is_symlink()) {
        match fs::canonicalize(&destination) {
            Ok(target) => {
                destination = target;
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let target = fs::read_link(&destination)?;
                destination.set_file_name(target);
            }
            Err(error) => return Err(error),
        }
    }
    let path = destination.as_path();
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let (temp_path, mut temp_file) = loop {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let temp_path =
            path.with_file_name(format!(".affine-export-{}-{id}.tmp", std::process::id()));
        if temp_path == path {
            continue;
        }
        match options.open(&temp_path) {
            Ok(file) => break (temp_path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let written = (|| {
        temp_file.write_all(bytes)?;
        #[cfg(unix)]
        if let Ok(existing) = fs::metadata(path) {
            temp_file.set_permissions(existing.permissions())?;
        }
        temp_file.sync_all()
    })();
    drop(temp_file);
    let result = written.and_then(|()| fs::rename(&temp_path, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{schema::SurfaceElementSpec, session::PageDocSession};
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px,
        size,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState, DesktopShellView, DocViewMode,
        import_export::{
            ImportedDoc,
            tests::{TIME, TODAY, file},
        },
        register_desktop_fonts,
    };

    #[test]
    fn visual_exports_at_fractional_dpi_scale_the_png_preserve_editor_state_and_enforce_the_capture_limit()
    -> Result<()> {
        for mode in [DocViewMode::Page, DocViewMode::Edgeless] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
            let (id, late_block) = if mode == DocViewMode::Page {
                let markdown = format!(
                    "# Export test\n\n{}\n\nFinal paragraph",
                    "A line of text in the long document.\n\n".repeat(48),
                );
                let id = ImportedDoc::read(
                    ImportFormat::Markdown,
                    file("Long document.md", &markdown),
                    TIME,
                )?
                .install(&mut state.store, TIME)?;
                let entry = state.store.get_doc(&id).context("Page fixture")?;
                let last = entry
                    .snapshot()
                    .root
                    .as_ref()
                    .and_then(|root| root.children.iter().find(|block| block.id == entry.note_id))
                    .and_then(|note| note.children.last())
                    .context("Final paragraph")?;
                (id, Some(last.id.clone()))
            } else {
                let id = "doc-board".to_owned();
                let entry = state.store.get_doc(&id).context("Edgeless fixture")?;
                let mut edit = PageDocSession::new(&id, 999)?;
                edit.apply_remote_update_v1(&entry.try_session().unwrap().encode_update_v1()?)?;
                edit.add_surface_element(
                    "surface-board",
                    "offscreen-marker",
                    "zZ",
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: "[2050,1700,140,90]".into(),
                        seed: 1,
                        filled: true,
                        text: None,
                    },
                    TIME as u64,
                )?;
                assert!(
                    state
                        .store
                        .apply_remote_doc_update(&id, &edit.encode_update_v1()?)
                );
                (id, None)
            };
            state.open_doc_in_active_pane_with_mode(&id, Some(mode));
            let platform = HeadlessPlatform::new(960, 400, 1.25);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|app| {
                register_desktop_fonts(app)?;
                app.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(960.0), px(400.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
            })?;
            platform
                .windows()
                .first()
                .context("Source window")?
                .request_frame();
            platform.run_until_parked();
            let editor = app.update(|app| {
                handle.update(app, |shell, window, cx| {
                    let pane = shell.state().split.active().id;
                    let editor = shell.editor_host().pane_entity(pane).context("Pane")?;
                    editor.update(cx, |view, cx| {
                        if let Some(last) = &late_block {
                            use playground::editor_session::{DocPoint, DocumentSelection};
                            view.select_document_range(
                                DocumentSelection {
                                    anchor: DocPoint::new(last, 0),
                                    focus: DocPoint::new(last, 5),
                                },
                                window,
                                cx,
                            );
                            assert!(view.scroll_to_block(last, cx));
                        } else {
                            view.set_edgeless_camera(8000.0, 8000.0, 1.75, cx);
                            view.edgeless_set_selection(["offscreen-marker".into()], cx);
                        }
                    });
                    Ok::<_, anyhow::Error>(editor)
                })
            })??;
            let editor_state = |app: &App| {
                let view = editor.read(app);
                let camera = view.edgeless_camera();
                (
                    view.scroll_offset(),
                    (camera.pan_x, camera.pan_y, camera.zoom),
                    view.document_selection().cloned(),
                    view.edgeless_selection().clone(),
                    view.doc_rev(),
                )
            };
            let before = app.update(|app| editor_state(app));
            if mode == DocViewMode::Page {
                assert!(before.0 > 400.0, "the source pane is scrolled");
                assert!(before.2.is_some());
            } else {
                assert!(before.3.contains("offscreen-marker"));
            }
            let capture_rgba = || {
                app.update(|app| {
                    app.update_window(handle.into(), |_, window, app| {
                        assert_eq!(window.scale_factor(), 1.25);
                        PlaygroundView::capture_full_document_rgba(&editor, window, app)
                    })
                })
            };
            let png = app.update(|app| {
                app.update_window(handle.into(), |_, window, app| {
                    assert_eq!(window.scale_factor(), 1.25);
                    PlaygroundView::capture_full_document_png(&editor, window, app)
                })
            })??;
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
            let pixels = image::load_from_memory(&png)?.to_rgba8();
            let rgba = capture_rgba()??;
            assert_eq!(pixels.dimensions(), rgba.rgba().dimensions());
            assert_eq!(pixels.as_raw(), rgba.rgba().as_raw());
            let scaled = app.update(|app| {
                app.update_window(handle.into(), |_, window, app| {
                    capture_png(&editor, window, app)
                })
            })??;
            let scaled = image::load_from_memory(&scaled)?.to_rgba8();
            for (scaled, base) in [
                (scaled.width(), pixels.width()),
                (scaled.height(), pixels.height()),
            ] {
                assert!(
                    (scaled as f32 - base as f32 * 1.25).abs() <= 1.0,
                    "{mode:?}: the exported PNG has {scaled} px for {base} px at 1x"
                );
            }
            let bg = pixels.get_pixel(0, 0);
            if mode == DocViewMode::Page {
                assert!(pixels.height() > 800);
                assert!(
                    pixels
                        .enumerate_pixels()
                        .any(|(_, y, pixel)| y > 800 && pixel != bg)
                );
            } else {
                assert!(pixels.width() > 960 && pixels.height() > 400);
                assert!(pixels.enumerate_pixels().any(|(x, y, pixel)| {
                    x > pixels.width() - 160 && y > pixels.height() - 105 && pixel != bg
                }));
            }
            let pdf = pdf::encode(rgba.rgba())?;
            assert!(pdf.starts_with(b"%PDF-1.4\n") && pdf.ends_with(b"%%EOF\n"));
            let rows_per_page = (842 * pixels.width() / 595).max(1);
            let pages = pixels.height().div_ceil(rows_per_page);
            if mode == DocViewMode::Page {
                assert!(pages > 1);
            }
            assert_eq!(
                String::from_utf8_lossy(&pdf)
                    .matches("/Type /Page ")
                    .count(),
                pages as usize
            );
            assert_eq!(app.update(|app| editor_state(app)), before);
            app.update(|app| {
                app.update_window(handle.into(), |_, window, app| {
                    deliver_visual(
                        ExportFormat::Png,
                        "Cancelled export",
                        editor.clone(),
                        |_| false,
                        |_, _| {},
                        window,
                        app,
                    );
                })
            })?;
            platform.run_until_parked();
            assert_eq!(app.update(|app| editor_state(app)), before);
            if mode == DocViewMode::Edgeless {
                app.update(|app| {
                    editor.update(app, |view, cx| {
                        view.edit_document(cx, |doc| {
                            doc.workspace
                                .page_mut(&id)
                                .context("Edgeless page")?
                                .set_block_prop(
                                    "frame-notes",
                                    "prop:xywh",
                                    y_octo::SessionValue::Any(y_octo::Any::String(
                                        "[0,0,9000,9000]".into(),
                                    )),
                                    TIME as u64,
                                )?;
                            Ok::<_, anyhow::Error>(())
                        })
                    })
                })?;
                let error = capture_rgba()?.expect_err("Reject an oversized canvas");
                assert!(matches!(
                    error,
                    playground::CaptureError::CaptureLimitExceeded
                ));
                let png_error = app
                    .update(|app| {
                        app.update_window(handle.into(), |_, window, app| {
                            PlaygroundView::capture_full_document_png(&editor, window, app)
                        })
                    })?
                    .expect_err("Reject an oversized canvas for PNG");
                assert!(matches!(
                    png_error,
                    playground::CaptureError::CaptureLimitExceeded
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn failed_export_replacement_removes_its_temporary_file() -> Result<()> {
        static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("affine-export-test-{}-{id}", std::process::id()));
        fs::create_dir(&root)?;
        let result = (|| {
            let target = root.join("export.png");
            fs::create_dir(&target)?;
            let file = ExportFile {
                name: "export.png".into(),
                bytes: b"complete export".to_vec(),
            };
            assert!(write_file(ExportFormat::Png, &target, &file).is_err());
            assert!(
                write_file(
                    ExportFormat::Png,
                    &target.join("missing").join(&file.name),
                    &file
                )
                .is_err()
            );
            assert_eq!(fs::read_dir(&root)?.count(), 1);
            assert!(target.is_dir());
            fs::remove_dir(&target)?;
            write_file(ExportFormat::Png, &target, &file)?;
            assert_eq!(fs::read(&target)?, file.bytes);
            Ok::<_, anyhow::Error>(())
        })();
        fs::remove_dir_all(&root)?;
        result
    }
    #[cfg(unix)]
    #[test]
    fn saving_an_export_preserves_existing_permissions_and_creates_private_files() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let root =
            std::env::temp_dir().join(format!("affine-export-modes-test-{}", std::process::id()));
        fs::create_dir(&root)?;
        let result = (|| {
            let file = ExportFile {
                name: "Export.pdf".into(),
                bytes: b"complete export".to_vec(),
            };
            for (name, existing_mode, expected_mode) in [
                ("private.pdf", Some(0o600), 0o600),
                ("shared.pdf", Some(0o640), 0o640),
                ("new.pdf", None, 0o600),
            ] {
                let target = root.join(name);
                if let Some(mode) = existing_mode {
                    fs::write(&target, b"previous export")?;
                    fs::set_permissions(&target, fs::Permissions::from_mode(mode))?;
                }
                write_file(ExportFormat::Pdf, &target, &file)?;
                assert_eq!(
                    fs::metadata(&target)?.permissions().mode() & 0o777,
                    expected_mode
                );
                assert_eq!(fs::read(&target)?, file.bytes);
            }
            assert_eq!(fs::read_dir(&root)?.count(), 3);
            Ok::<_, anyhow::Error>(())
        })();
        fs::remove_dir_all(&root)?;
        result
    }
    #[cfg(unix)]
    #[test]
    fn markdown_and_png_exports_follow_existing_and_dangling_symlinks() -> Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

        let root =
            std::env::temp_dir().join(format!("affine-export-links-test-{}", std::process::id()));
        fs::create_dir(&root)?;
        let result = (|| {
            for (format, extension) in [(ExportFormat::Markdown, "md"), (ExportFormat::Png, "png")]
            {
                for exists in [true, false] {
                    let dir = root.join(format!("{extension}-{exists}"));
                    fs::create_dir(&dir)?;
                    let report = dir.join(format!("report.{extension}"));
                    let latest = dir.join(format!("latest.{extension}"));
                    if exists {
                        fs::write(&report, b"old export")?;
                        fs::set_permissions(&report, fs::Permissions::from_mode(0o600))?;
                    }
                    let before = fs::metadata(&report).ok();
                    symlink(report.file_name().context("Report name")?, &latest)?;
                    let file = ExportFile {
                        name: format!("latest.{extension}"),
                        bytes: b"complete export".to_vec(),
                    };
                    write_file(format, &latest, &file)?;
                    assert!(fs::symlink_metadata(&latest)?.file_type().is_symlink());
                    assert_eq!(fs::read(&report)?, file.bytes);
                    let after = fs::metadata(&report)?;
                    if let Some(before) = before {
                        assert_eq!(after.permissions().mode() & 0o777, 0o600);
                        if format == ExportFormat::Markdown {
                            assert_eq!(after.ino(), before.ino());
                        }
                    } else if format == ExportFormat::Png {
                        assert_eq!(after.permissions().mode() & 0o777, 0o600);
                    }
                }
            }
            Ok::<_, anyhow::Error>(())
        })();
        fs::remove_dir_all(&root)?;
        result
    }
}
