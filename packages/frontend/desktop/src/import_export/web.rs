use anyhow::{Result, anyhow};
use js_sys::{Array, Promise, Reflect, Uint8Array};
use ui::{App, Window};
use wasm_bindgen::{JsValue, prelude::wasm_bindgen};

use super::{ExportFile, ExportFormat, ImportFormat, MAX_FILE_BYTES, SourceFile, check_file_count};

#[wasm_bindgen(module = "/src/import_export/browser.js")]
extern "C" {
    fn pick_documents(accept: &str, max_size: usize) -> Promise;
    #[wasm_bindgen(catch)]
    fn download_document(name: &str, mime: &str, bytes: &[u8]) -> Result<(), JsValue>;
    #[wasm_bindgen(catch)]
    fn print_document(bytes: &[u8]) -> Result<(), JsValue>;
    fn download_document_png(name: &str, bytes: &[u8]) -> Promise;
    /// Picks one file and reads at most `max_bytes` of it: `{ name, bytes }`, or `null` when
    /// the picker is canceled.
    pub(crate) fn pick_file_head(accept: &str, max_bytes: usize) -> Promise;
}

pub(crate) fn choose_files(
    format: ImportFormat,
    window: &Window,
    cx: &App,
    done: impl FnOnce(Result<Vec<SourceFile>>, &mut Window, &mut App) + 'static,
) {
    let accept = match format {
        ImportFormat::Markdown => ".md,.markdown",
        ImportFormat::Html => ".html,.htm",
        ImportFormat::Snapshot => ".bs.zip,.zip,.affine",
    };
    let picked = pick_documents(accept, MAX_FILE_BYTES);
    window
        .spawn(cx, async move |cx| {
            let result = picked
                .await
                .map_err(|error| anyhow!(message(error)))
                .and_then(|files| read_files(Array::from(&files)));
            let _ = cx.update(|window, cx| done(result, window, cx));
        })
        .detach();
}

fn read_files(files: Array) -> Result<Vec<SourceFile>> {
    check_file_count(files.length() as usize)?;
    files
        .iter()
        .map(|file| {
            let name = Reflect::get(&file, &"name".into())
                .map_err(|e| anyhow!(message(e)))?
                .as_string()
                .ok_or_else(|| anyhow!("The file has no name."))?;
            let bytes = Reflect::get(&file, &"bytes".into()).map_err(|e| anyhow!(message(e)))?;
            Ok(SourceFile {
                name,
                bytes: Uint8Array::new(&bytes).to_vec(),
            })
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
    match format {
        ExportFormat::Png => {
            let stem = file.name.strip_suffix(".html").unwrap_or(&file.name);
            let exported = download_document_png(&format!("{stem}.png"), &file.bytes);
            window
                .spawn(cx, async move |cx| {
                    let ok = exported.await.is_ok();
                    let _ = cx.update(|_, cx| on_outcome(ok, cx));
                })
                .detach();
        }
        ExportFormat::Print | ExportFormat::Pdf => {
            on_outcome(print_document(&file.bytes).is_ok(), cx);
        }
        _ => {
            on_outcome(
                download_document(&file.name, file.mime, &file.bytes).is_ok(),
                cx,
            );
        }
    }
}

pub(crate) fn save_file_bytes(
    _suggested_name: &str,
    _bytes: Vec<u8>,
    _cx: &mut App,
) -> ui::Task<Result<crate::contributions::SaveFileOutcome, String>> {
    ui::Task::ready(Ok(crate::contributions::SaveFileOutcome::Unsupported))
}

fn message(error: JsValue) -> String {
    error
        .as_string()
        .or_else(|| {
            Reflect::get(&error, &"message".into())
                .ok()
                .and_then(|error| error.as_string())
        })
        .unwrap_or_else(|| "The browser could not access the file.".into())
}
