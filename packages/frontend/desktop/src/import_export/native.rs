use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};
use ui::{App, PathPromptOptions, Window};

use super::{
    ExportFile, ExportFormat, ImportFormat, MAX_FILE_BYTES, SourceFile, check_file_count,
    show_error,
};

pub(crate) fn choose_files(
    format: ImportFormat,
    window: &Window,
    cx: &App,
    done: impl FnOnce(Result<Vec<SourceFile>>, &mut Window, &mut App) + 'static,
) {
    let description = match format {
        ImportFormat::Markdown => "Select Markdown files",
        ImportFormat::Html => "Select HTML files",
        ImportFormat::Snapshot => "Select AFFiNE snapshot or Yjs files",
    };
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(description.into()),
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
                ImportFormat::Snapshot => matches!(extension.as_str(), "json" | "yjs" | "bin"),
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
    mut file: ExportFile,
    window: &mut Window,
    cx: &mut App,
) {
    let directory = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let picked = cx.prompt_for_new_path(&directory, Some(&file.name));
    let executor = cx.background_executor().clone();
    let print = matches!(format, ExportFormat::Print | ExportFormat::Pdf);
    if print {
        file.bytes.extend_from_slice(
            b"<script>addEventListener('load', () => print(), { once: true })</script>",
        );
    }
    window
        .spawn(cx, async move |cx| {
            let path = match picked.await {
                Ok(Ok(Some(path))) => path,
                Ok(Err(error)) => {
                    let _ = cx.update(|window, cx| show_error("Export failed", error, window, cx));
                    return;
                }
                _ => return,
            };
            let result = executor
                .spawn(async move {
                    write_file(&path, &file)?;
                    Ok::<_, anyhow::Error>(path)
                })
                .await;
            let _ = cx.update(|window, cx| match result {
                Ok(path) if print => cx.open_with_system(&path),
                Err(error) => show_error("Export failed", error, window, cx),
                _ => {}
            });
        })
        .detach();
}

pub(super) fn write_file(path: &Path, file: &ExportFile) -> Result<()> {
    std::fs::write(path, &file.bytes).with_context(|| format!("Cannot write {}.", file.name))
}
