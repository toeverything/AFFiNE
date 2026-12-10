use anyhow::{Result, anyhow};
use js_sys::{Array, Promise, Reflect, Uint8Array};
use ui::{App, Window};
use wasm_bindgen::{JsValue, prelude::wasm_bindgen};

use super::{
    ExportFile, ExportFormat, ImportFormat, MAX_FILE_BYTES, SourceFile, check_file_count,
    show_error,
};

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
    failed_title: &'static str,
    window: &mut Window,
    cx: &mut App,
) {
    let result = match format {
        ExportFormat::Print | ExportFormat::Pdf => print_document(&file.bytes),
        ExportFormat::Png => {
            let stem = file.name.strip_suffix(".html").unwrap_or(&file.name);
            let exported = download_document_png(&format!("{stem}.png"), &file.bytes);
            window
                .spawn(cx, async move |cx| {
                    if let Err(error) = exported.await {
                        let _ = cx.update(|window, cx| {
                            show_error(failed_title, anyhow!(message(error)), window, cx)
                        });
                    }
                })
                .detach();
            Ok(())
        }
        _ => download_document(&file.name, file.mime, &file.bytes),
    };
    if let Err(error) = result {
        show_error(failed_title, anyhow!(message(error)), window, cx);
    }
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
