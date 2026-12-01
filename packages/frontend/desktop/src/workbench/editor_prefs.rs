//! Persistence helpers for `EditorSettings` (preferences.json on native, localStorage on wasm32).

#[cfg(not(target_arch = "wasm32"))]
use super::preferences::prefs_file;
use crate::state::{EditorSettings, NewDocDateTitleFormat};
use blocksuite_editor::edgeless::EdgelessDefaults;

#[cfg(target_arch = "wasm32")]
const AUTO_TITLE_NEW_DOC_KEY: &str = "affine.desktop.autoTitleNewDoc";
#[cfg(target_arch = "wasm32")]
const NEW_DOC_DATE_FORMAT_KEY: &str = "affine.desktop.newDocDateTitleFormat";
#[cfg(target_arch = "wasm32")]
const CODE_LINE_NUMBERS_KEY: &str = "affine.desktop.codeBlockLineNumbers";
#[cfg(target_arch = "wasm32")]
const DISPLAY_DOC_INFO_KEY: &str = "affine.desktop.displayDocInfo";
#[cfg(target_arch = "wasm32")]
const DISPLAY_BACKLINKS_KEY: &str = "affine.desktop.displayBiDirectionalLink";
#[cfg(target_arch = "wasm32")]
const EDGELESS_DEFAULTS_KEY: &str = "affine.desktop.edgelessDefaults";

#[cfg(not(target_arch = "wasm32"))]
const KEY_AUTO_TITLE: &str = "auto_title_new_doc";
#[cfg(not(target_arch = "wasm32"))]
const KEY_DATE_FORMAT: &str = "new_doc_date_title_format";
#[cfg(not(target_arch = "wasm32"))]
const KEY_CODE_LINE_NUMBERS: &str = "code_block_line_numbers";
#[cfg(not(target_arch = "wasm32"))]
const KEY_DISPLAY_DOC_INFO: &str = "display_doc_info";
#[cfg(not(target_arch = "wasm32"))]
const KEY_DISPLAY_BACKLINKS: &str = "display_bi_directional_link";
#[cfg(not(target_arch = "wasm32"))]
const KEY_EDGELESS_DEFAULTS: &str = "edgeless_defaults";

pub(crate) fn load_editor_settings_from(path: Option<&std::path::Path>) -> EditorSettings {
    let mut settings = EditorSettings::default();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(AUTO_TITLE_NEW_DOC_KEY) {
            settings.auto_title_new_doc = raw == "true";
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(NEW_DOC_DATE_FORMAT_KEY)
            && let Some(format) = NewDocDateTitleFormat::from_str(&raw)
        {
            settings.new_doc_date_title_format = format;
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(CODE_LINE_NUMBERS_KEY) {
            settings.code_block_line_numbers = raw != "false";
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(DISPLAY_DOC_INFO_KEY) {
            settings.display_doc_info = raw != "false";
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(DISPLAY_BACKLINKS_KEY) {
            settings.display_bi_directional_link = raw != "false";
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(EDGELESS_DEFAULTS_KEY)
            && let Ok(parsed) = serde_json::from_str::<EdgelessDefaults>(&raw)
        {
            settings.edgeless_defaults = parsed;
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = path {
        let prefs = prefs_file::read(path);
        let flag = |key| prefs.get(key).and_then(serde_json::Value::as_bool);
        if let Some(v) = flag(KEY_AUTO_TITLE) {
            settings.auto_title_new_doc = v;
        }
        if let Some(raw) = prefs
            .get(KEY_DATE_FORMAT)
            .and_then(serde_json::Value::as_str)
            && let Some(format) = NewDocDateTitleFormat::from_str(raw)
        {
            settings.new_doc_date_title_format = format;
        }
        if let Some(v) = flag(KEY_CODE_LINE_NUMBERS) {
            settings.code_block_line_numbers = v;
        }
        if let Some(v) = flag(KEY_DISPLAY_DOC_INFO) {
            settings.display_doc_info = v;
        }
        if let Some(v) = flag(KEY_DISPLAY_BACKLINKS) {
            settings.display_bi_directional_link = v;
        }
        if let Some(raw) = prefs.get(KEY_EDGELESS_DEFAULTS)
            && let Ok(parsed) = serde_json::from_value::<EdgelessDefaults>(raw.clone())
        {
            settings.edgeless_defaults = parsed;
        }
    }
    settings
}

pub(crate) fn save_editor_settings_to(path: Option<&std::path::Path>, settings: &EditorSettings) {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        let b = |v: bool| if v { "true" } else { "false" };
        crate::wasm_entry::web_local_storage_set(
            AUTO_TITLE_NEW_DOC_KEY,
            b(settings.auto_title_new_doc),
        );
        crate::wasm_entry::web_local_storage_set(
            NEW_DOC_DATE_FORMAT_KEY,
            settings.new_doc_date_title_format.as_str(),
        );
        crate::wasm_entry::web_local_storage_set(
            CODE_LINE_NUMBERS_KEY,
            b(settings.code_block_line_numbers),
        );
        crate::wasm_entry::web_local_storage_set(
            DISPLAY_DOC_INFO_KEY,
            b(settings.display_doc_info),
        );
        crate::wasm_entry::web_local_storage_set(
            DISPLAY_BACKLINKS_KEY,
            b(settings.display_bi_directional_link),
        );
        let serialized = serde_json::to_string(&settings.edgeless_defaults.diff_json())
            .unwrap_or_else(|_| "{}".to_owned());
        crate::wasm_entry::web_local_storage_set(EDGELESS_DEFAULTS_KEY, &serialized);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = path {
        let edgeless_value = settings.edgeless_defaults.diff_json();
        let _ = prefs_file::write(
            path,
            &[
                (KEY_AUTO_TITLE, settings.auto_title_new_doc.into()),
                (
                    KEY_DATE_FORMAT,
                    settings.new_doc_date_title_format.as_str().into(),
                ),
                (
                    KEY_CODE_LINE_NUMBERS,
                    settings.code_block_line_numbers.into(),
                ),
                (KEY_DISPLAY_DOC_INFO, settings.display_doc_info.into()),
                (
                    KEY_DISPLAY_BACKLINKS,
                    settings.display_bi_directional_link.into(),
                ),
                (KEY_EDGELESS_DEFAULTS, edgeless_value),
            ],
        );
    }
}
