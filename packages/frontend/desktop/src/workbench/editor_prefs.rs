//! Persistence helpers for `EditorSettings` (preferences.json on native, localStorage on wasm32).

#[cfg(not(target_arch = "wasm32"))]
use super::preferences::prefs_file;
use crate::state::{
    EdgelessDefaultTheme, EditorFontPreferences, EditorSettings, NewDocDateTitleFormat,
    OpenLinkMode,
};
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
const DISPLAY_ADD_ICON_KEY: &str = "affine.desktop.displayAddIcon";
#[cfg(target_arch = "wasm32")]
const ASK_NEW_DOC_MODE_KEY: &str = "affine.desktop.askNewDocMode";
#[cfg(target_arch = "wasm32")]
const DISPLAY_BACKLINKS_KEY: &str = "affine.desktop.displayBiDirectionalLink";
#[cfg(target_arch = "wasm32")]
const EDGELESS_DEFAULTS_KEY: &str = "affine.desktop.edgelessDefaults";
#[cfg(target_arch = "wasm32")]
const EDGELESS_DEFAULT_THEME_KEY: &str = "affine.desktop.edgelessDefaultTheme";
#[cfg(target_arch = "wasm32")]
const EDGELESS_SCROLL_ZOOM_KEY: &str = "affine.desktop.edgelessScrollZoom";
#[cfg(target_arch = "wasm32")]
const DOC_CANVAS_VIEW_KEY: &str = "affine.desktop.docCanvasPreferView";
#[cfg(target_arch = "wasm32")]
const IMAGE_ANTIALIASING_KEY: &str = "affine.desktop.imageAntialiasing";
#[cfg(target_arch = "wasm32")]
const OPEN_LINK_MODE_KEY: &str = "global-state:open-link-mode";

#[cfg(not(target_arch = "wasm32"))]
const KEY_AUTO_TITLE: &str = "auto_title_new_doc";
#[cfg(not(target_arch = "wasm32"))]
const KEY_DATE_FORMAT: &str = "new_doc_date_title_format";
#[cfg(not(target_arch = "wasm32"))]
const KEY_CODE_LINE_NUMBERS: &str = "code_block_line_numbers";
#[cfg(not(target_arch = "wasm32"))]
const KEY_DISPLAY_DOC_INFO: &str = "display_doc_info";
#[cfg(not(target_arch = "wasm32"))]
const KEY_DISPLAY_ADD_ICON: &str = "display_add_icon";
#[cfg(not(target_arch = "wasm32"))]
const KEY_ASK_NEW_DOC_MODE: &str = "ask_new_doc_mode";
#[cfg(not(target_arch = "wasm32"))]
const KEY_DISPLAY_BACKLINKS: &str = "display_bi_directional_link";
#[cfg(not(target_arch = "wasm32"))]
const KEY_EDGELESS_DEFAULTS: &str = "edgeless_defaults";
#[cfg(not(target_arch = "wasm32"))]
const KEY_EDGELESS_DEFAULT_THEME: &str = "edgeless_default_theme";
#[cfg(not(target_arch = "wasm32"))]
const KEY_EDGELESS_SCROLL_ZOOM: &str = "edgeless_scroll_zoom";
#[cfg(not(target_arch = "wasm32"))]
const KEY_DOC_CANVAS_VIEW: &str = "doc_canvas_prefer_view";
#[cfg(not(target_arch = "wasm32"))]
const KEY_IMAGE_ANTIALIASING: &str = "image_antialiasing";
#[cfg(not(target_arch = "wasm32"))]
const KEY_OPEN_LINK_MODE: &str = "open_link_mode";

#[cfg(not(target_arch = "wasm32"))]
const KEY_FONT_STYLE: &str = "editor_font_style";
#[cfg(not(target_arch = "wasm32"))]
const KEY_FONT_SIZE: &str = "editor_font_size";
#[cfg(not(target_arch = "wasm32"))]
const KEY_CUSTOM_FONT_FAMILY: &str = "editor_custom_font_family";

pub(crate) fn load_editor_font_from(path: Option<&std::path::Path>) -> EditorFontPreferences {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        EditorFontPreferences::default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut font = EditorFontPreferences::default();
        if let Some(path) = path {
            let prefs = prefs_file::read(path);
            if let Some(style) = prefs
                .get(KEY_FONT_STYLE)
                .and_then(serde_json::Value::as_str)
            {
                font.style = playground::EditorFontStyle::from_key(style);
            }
            if let Some(size) = prefs
                .get(KEY_FONT_SIZE)
                .and_then(serde_json::Value::as_u64)
                .and_then(|size| u8::try_from(size).ok())
            {
                font.set_size(size);
            }
            font.custom_family = prefs
                .get(KEY_CUSTOM_FONT_FAMILY)
                .and_then(serde_json::Value::as_str)
                .filter(|family| !family.is_empty())
                .map(ui::SharedString::from);
        }
        font
    }
}

pub(crate) fn save_editor_font_to(
    path: Option<&std::path::Path>,
    before: &EditorFontPreferences,
    font: &EditorFontPreferences,
) {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        crate::wasm_entry::save_editor_font(before, font);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = path {
        let mut changes = Vec::with_capacity(3);
        if before.style != font.style {
            changes.push((KEY_FONT_STYLE, font.style.as_key().into()));
        }
        if before.size() != font.size() {
            changes.push((KEY_FONT_SIZE, font.size().into()));
        }
        if before.custom_family != font.custom_family {
            changes.push((KEY_CUSTOM_FONT_FAMILY, font.custom_family.as_deref().into()));
        }
        let _ = prefs_file::write(path, &changes);
    }
}

pub(crate) fn load_open_link_mode_from(path: Option<&std::path::Path>) -> Option<OpenLinkMode> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        let raw = crate::wasm_entry::web_local_storage_get(OPEN_LINK_MODE_KEY)?;
        let decoded = serde_json::from_str::<String>(&raw).unwrap_or(raw);
        OpenLinkMode::from_str(&decoded)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let path = path?;
        let prefs = prefs_file::read(path);
        prefs
            .get(KEY_OPEN_LINK_MODE)
            .and_then(serde_json::Value::as_str)
            .and_then(OpenLinkMode::from_str)
    }
}

pub(crate) fn save_open_link_mode_to(path: Option<&std::path::Path>, mode: OpenLinkMode) {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        if let Ok(encoded) = serde_json::to_string(mode.as_str()) {
            crate::wasm_entry::web_local_storage_set(OPEN_LINK_MODE_KEY, &encoded);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = path {
        let _ = prefs_file::write(path, &[(KEY_OPEN_LINK_MODE, mode.as_str().into())]);
    }
}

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
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(DISPLAY_ADD_ICON_KEY) {
            settings.display_add_icon = raw != "false";
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(ASK_NEW_DOC_MODE_KEY) {
            settings.ask_new_doc_mode = raw == "true";
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(DISPLAY_BACKLINKS_KEY) {
            settings.display_bi_directional_link = raw != "false";
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(EDGELESS_DEFAULTS_KEY)
            && let Ok(parsed) = serde_json::from_str::<EdgelessDefaults>(&raw)
        {
            settings.edgeless_defaults = parsed;
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(EDGELESS_DEFAULT_THEME_KEY)
            && let Some(theme) = EdgelessDefaultTheme::from_str(&raw)
        {
            settings.edgeless_default_theme = theme;
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(EDGELESS_SCROLL_ZOOM_KEY) {
            settings.edgeless_scroll_zoom = raw == "true";
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(DOC_CANVAS_VIEW_KEY)
            && let Some(view) = playground::DocCanvasView::from_flavour(&raw)
        {
            settings.doc_canvas_view = view;
        }
        if let Some(raw) = crate::wasm_entry::web_local_storage_get(IMAGE_ANTIALIASING_KEY) {
            settings.image_antialiasing = raw != "false";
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
        if let Some(v) = flag(KEY_DISPLAY_ADD_ICON) {
            settings.display_add_icon = v;
        }
        if let Some(v) = flag(KEY_ASK_NEW_DOC_MODE) {
            settings.ask_new_doc_mode = v;
        }
        if let Some(v) = flag(KEY_DISPLAY_BACKLINKS) {
            settings.display_bi_directional_link = v;
        }
        if let Some(raw) = prefs.get(KEY_EDGELESS_DEFAULTS)
            && let Ok(parsed) = serde_json::from_value::<EdgelessDefaults>(raw.clone())
        {
            settings.edgeless_defaults = parsed;
        }
        if let Some(raw) = prefs
            .get(KEY_EDGELESS_DEFAULT_THEME)
            .and_then(serde_json::Value::as_str)
            && let Some(theme) = EdgelessDefaultTheme::from_str(raw)
        {
            settings.edgeless_default_theme = theme;
        }
        if let Some(v) = flag(KEY_EDGELESS_SCROLL_ZOOM) {
            settings.edgeless_scroll_zoom = v;
        }
        if let Some(view) = prefs
            .get(KEY_DOC_CANVAS_VIEW)
            .and_then(serde_json::Value::as_str)
            .and_then(playground::DocCanvasView::from_flavour)
        {
            settings.doc_canvas_view = view;
        }
        if let Some(v) = flag(KEY_IMAGE_ANTIALIASING) {
            settings.image_antialiasing = v;
        }
    }
    if let Some(mode) = load_open_link_mode_from(path) {
        settings.open_link_mode = mode;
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
            DISPLAY_ADD_ICON_KEY,
            b(settings.display_add_icon),
        );
        crate::wasm_entry::web_local_storage_set(
            ASK_NEW_DOC_MODE_KEY,
            b(settings.ask_new_doc_mode),
        );
        crate::wasm_entry::web_local_storage_set(
            DISPLAY_BACKLINKS_KEY,
            b(settings.display_bi_directional_link),
        );
        let serialized = serde_json::to_string(&settings.edgeless_defaults.diff_json())
            .unwrap_or_else(|_| "{}".to_owned());
        crate::wasm_entry::web_local_storage_set(EDGELESS_DEFAULTS_KEY, &serialized);
        crate::wasm_entry::web_local_storage_set(
            EDGELESS_DEFAULT_THEME_KEY,
            settings.edgeless_default_theme.as_str(),
        );
        crate::wasm_entry::web_local_storage_set(
            EDGELESS_SCROLL_ZOOM_KEY,
            b(settings.edgeless_scroll_zoom),
        );
        crate::wasm_entry::web_local_storage_set(
            DOC_CANVAS_VIEW_KEY,
            settings.doc_canvas_view.flavour(),
        );
        crate::wasm_entry::web_local_storage_set(
            IMAGE_ANTIALIASING_KEY,
            b(settings.image_antialiasing),
        );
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
                (KEY_DISPLAY_ADD_ICON, settings.display_add_icon.into()),
                (KEY_ASK_NEW_DOC_MODE, settings.ask_new_doc_mode.into()),
                (
                    KEY_DISPLAY_BACKLINKS,
                    settings.display_bi_directional_link.into(),
                ),
                (KEY_EDGELESS_DEFAULTS, edgeless_value),
                (
                    KEY_EDGELESS_DEFAULT_THEME,
                    settings.edgeless_default_theme.as_str().into(),
                ),
                (
                    KEY_EDGELESS_SCROLL_ZOOM,
                    settings.edgeless_scroll_zoom.into(),
                ),
                (
                    KEY_DOC_CANVAS_VIEW,
                    settings.doc_canvas_view.flavour().into(),
                ),
                (KEY_IMAGE_ANTIALIASING, settings.image_antialiasing.into()),
            ],
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn saving_editor_toggles_roundtrips_values_and_preserves_persisted_open_link_mode() {
        static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);
        let seq = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "affine-editor-prefs-open-link-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let prefs_path = dir.join("preferences.json");

        // Banner writes `open-in-web` after startup while in-memory state still holds `AlwaysAsk`.
        save_open_link_mode_to(Some(&prefs_path), OpenLinkMode::OpenInWeb);
        let mut stale = EditorSettings::default();
        assert_eq!(stale.open_link_mode, OpenLinkMode::AlwaysAsk);
        stale.image_antialiasing = false;
        stale.display_add_icon = false;
        stale.ask_new_doc_mode = true;
        stale.doc_canvas_view = playground::DocCanvasView::Linked;
        save_editor_settings_to(Some(&prefs_path), &stale);

        assert_eq!(
            load_open_link_mode_from(Some(&prefs_path)),
            Some(OpenLinkMode::OpenInWeb)
        );
        let reloaded = load_editor_settings_from(Some(&prefs_path));
        assert!(!reloaded.image_antialiasing);
        assert!(!reloaded.display_add_icon);
        assert!(reloaded.ask_new_doc_mode);
        assert_eq!(reloaded.doc_canvas_view, playground::DocCanvasView::Linked);
        assert_eq!(reloaded.open_link_mode, OpenLinkMode::OpenInWeb);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
