//! Localized UI copy for the desktop settings modal.

mod cjk;
mod european;

/// Localized strings rendered by the settings modal for a single display language.
#[derive(Clone, Copy)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(super) struct SettingsStrings {
    pub settings: &'static str,
    pub general_group: &'static str,
    pub workspace_group: &'static str,
    pub nav_appearance: &'static str,
    pub nav_editor: &'static str,
    pub nav_shortcuts: &'static str,
    pub nav_preference: &'static str,
    pub nav_properties: &'static str,
    pub nav_storage: &'static str,
    pub nav_about: &'static str,

    pub appearance_title: &'static str,
    pub appearance_desc: &'static str,
    pub theme_section: &'static str,
    pub color_scheme: &'static str,
    pub color_scheme_desc: &'static str,
    pub theme_light: &'static str,
    pub theme_dark: &'static str,
    pub theme_system: &'static str,
    pub display_language: &'static str,
    pub display_language_desc: &'static str,

    pub editor_title: &'static str,
    pub editor_desc: &'static str,
    pub editor_general_section: &'static str,
    pub new_doc_default_mode: &'static str,
    pub new_doc_default_mode_desc: &'static str,
    pub mode_page: &'static str,
    pub mode_edgeless: &'static str,
    pub font_style: &'static str,
    pub font_style_desc: &'static str,
    pub font_size: &'static str,
    pub font_size_desc: &'static str,
    pub page_section: &'static str,
    pub default_page_width: &'static str,
    pub default_page_width_desc: &'static str,
    pub page_width_standard: &'static str,
    pub page_width_full: &'static str,

    pub shortcuts_title: &'static str,
    pub shortcuts_desc: &'static str,
    pub shortcuts_editor_section: &'static str,
    pub shortcut_quick_search: &'static str,

    pub preference_title: &'static str,
    pub preference_desc: &'static str,
    pub info_section: &'static str,
    pub workspace_name: &'static str,
    pub workspace_name_placeholder: &'static str,
    pub save: &'static str,
    pub cancel: &'static str,
    pub close: &'static str,
    pub create: &'static str,
    pub delete: &'static str,
    pub sync_status: &'static str,
    pub sync_readonly: &'static str,
    pub sync_server: &'static str,
    pub sync_local: &'static str,
    pub sync_memory: &'static str,
    pub template_section: &'static str,
    pub journal_template: &'static str,
    pub journal_template_desc: &'static str,
    pub page_template: &'static str,
    pub page_template_desc: &'static str,
    pub select_page_template: &'static str,
    pub select_page_template_desc: &'static str,
    pub current_doc_as_template: &'static str,
    pub current_doc_as_template_desc: &'static str,
    pub none_option: &'static str,
    pub untitled: &'static str,
    pub no_templates_yet: &'static str,
    pub delete_workspace: &'static str,
    pub delete_workspace_desc: &'static str,
    pub delete_workspace_title: &'static str,
    pub delete_workspace_confirm_prefix: &'static str,
    pub delete_workspace_confirm_suffix: &'static str,

    pub properties_title: &'static str,
    pub properties_desc: &'static str,
    pub system_properties_section: &'static str,
    pub custom_properties_section: &'static str,
    pub system_badge: &'static str,
    pub add_property: &'static str,
    pub property_name_placeholder: &'static str,
    pub no_custom_properties: &'static str,

    pub storage_title: &'static str,
    pub storage_desc: &'static str,
    pub backup_section: &'static str,
    pub full_backup: &'static str,
    pub full_backup_desc: &'static str,
    pub export_workspace: &'static str,

    pub about_title: &'static str,
    pub about_desc: &'static str,
    pub version_section: &'static str,
    pub editor_version: &'static str,
}

impl SettingsStrings {
    pub(super) fn delete_workspace_confirm_desc(&self, ws_name: &str) -> String {
        format!(
            "{}({ws_name}){}",
            self.delete_workspace_confirm_prefix, self.delete_workspace_confirm_suffix
        )
    }
}

pub(super) const EN: SettingsStrings = SettingsStrings {
    settings: "Settings",
    general_group: "General",
    workspace_group: "Workspace",
    nav_appearance: "Appearance",
    nav_editor: "Editor",
    nav_shortcuts: "Shortcuts",
    nav_preference: "Preference",
    nav_properties: "Properties",
    nav_storage: "Storage",
    nav_about: "About",

    appearance_title: "Appearance settings",
    appearance_desc: "Customize your AFFiNE appearance",
    theme_section: "Theme",
    color_scheme: "Color Scheme",
    color_scheme_desc: "Choose the color scheme used by AFFiNE.",
    theme_light: "Light",
    theme_dark: "Dark",
    theme_system: "System",
    display_language: "Display language",
    display_language_desc: "Select the language for the interface.",

    editor_title: "Editor settings",
    editor_desc: "Preferences for creating and editing documents",
    editor_general_section: "General",
    new_doc_default_mode: "New Doc Default Mode",
    new_doc_default_mode_desc: "Choose how new documents open.",
    mode_page: "Page",
    mode_edgeless: "Edgeless",
    font_style: "Font Style",
    font_style_desc: "Choose the typeface for document text.",
    font_size: "Font Size",
    font_size_desc: "Choose the base size for document text.",
    page_section: "Page",
    default_page_width: "Default page width",
    default_page_width_desc: "Choose the default width for pages.",
    page_width_standard: "Standard",
    page_width_full: "Full width",

    shortcuts_title: "Keyboard shortcuts",
    shortcuts_desc: "Shortcuts for the workbench and editor",
    shortcuts_editor_section: "Editor",
    shortcut_quick_search: "Quick Search",

    preference_title: "Workspace preference",
    preference_desc: "Customize workspace name, document templates, and lifecycle",
    info_section: "Info",
    workspace_name: "Workspace Name",
    workspace_name_placeholder: "Workspace name",
    save: "Save",
    cancel: "Cancel",
    close: "Close",
    create: "Create",
    delete: "Delete",
    sync_status: "Sync status",
    sync_readonly: "Read-only",
    sync_server: "Server sync configured",
    sync_local: "Local",
    sync_memory: "In memory only",
    template_section: "Template",
    journal_template: "Journal Template",
    journal_template_desc: "Template used when creating new journal entries.",
    page_template: "Page Template",
    page_template_desc: "Apply a default template to newly created pages.",
    select_page_template: "Select Page Template",
    select_page_template_desc: "Choose which template document new pages copy.",
    current_doc_as_template: "Current doc as template",
    current_doc_as_template_desc: "Mark the open document as a reusable workspace template.",
    none_option: "None",
    untitled: "Untitled",
    no_templates_yet: "No template documents marked yet.",
    delete_workspace: "Delete workspace",
    delete_workspace_desc: "Deleting this workspace removes its local data. This cannot be undone.",
    delete_workspace_title: "Delete workspace?",
    delete_workspace_confirm_prefix: "Deleting ",
    delete_workspace_confirm_suffix: " cannot be undone. All contents in this workspace will be lost.",

    properties_title: "Workspace properties",
    properties_desc: "Manage properties shown in documents across this workspace",
    system_properties_section: "System properties",
    custom_properties_section: "Custom properties",
    system_badge: "System",
    add_property: "Add property",
    property_name_placeholder: "Property name",
    no_custom_properties: "No custom properties yet. Click Add property to create one.",

    storage_title: "Storage",
    storage_desc: "View current workspace storage and export a local backup",
    backup_section: "Backup",
    full_backup: "Full Backup",
    full_backup_desc: "Export all workspace documents and local assets as an .affine backup file.",
    export_workspace: "Export Workspace",

    about_title: "About AFFiNE",
    about_desc: "Information about AFFiNE",
    version_section: "Version",
    editor_version: "Editor version",
};

/// Return `true` when `language_code` maps to a complete translated table in `strings_for`.
pub(super) fn has_translation(language_code: &str) -> bool {
    language_code.eq_ignore_ascii_case("en")
        || language_code.eq_ignore_ascii_case("zh-Hans")
        || language_code.eq_ignore_ascii_case("zh-Hant")
        || language_code.eq_ignore_ascii_case("ja")
        || language_code.eq_ignore_ascii_case("ko")
        || language_code.eq_ignore_ascii_case("fr")
        || language_code.eq_ignore_ascii_case("de")
        || language_code.eq_ignore_ascii_case("es")
        || language_code.to_ascii_lowercase().starts_with("es-")
        || language_code.eq_ignore_ascii_case("pt-BR")
        || language_code.to_ascii_lowercase().starts_with("pt-")
}

pub(crate) fn confirmation_labels(language_code: &str) -> (&'static str, &'static str) {
    let strings = strings_for(language_code);
    (strings.cancel, strings.close)
}

/// Return the localized copy table for `language_code` (falling back to English).
pub(super) fn strings_for(language_code: &str) -> &'static SettingsStrings {
    if language_code.eq_ignore_ascii_case("zh-Hans") {
        &cjk::ZH_HANS
    } else if language_code.eq_ignore_ascii_case("zh-Hant") {
        &cjk::ZH_HANT
    } else if language_code.eq_ignore_ascii_case("ja") {
        &cjk::JA
    } else if language_code.eq_ignore_ascii_case("ko") {
        &cjk::KO
    } else if language_code.eq_ignore_ascii_case("fr") {
        &european::FR
    } else if language_code.eq_ignore_ascii_case("de") {
        &european::DE
    } else if language_code.eq_ignore_ascii_case("es")
        || language_code.to_ascii_lowercase().starts_with("es-")
    {
        &european::ES
    } else if language_code.eq_ignore_ascii_case("pt-BR")
        || language_code.to_ascii_lowercase().starts_with("pt-")
    {
        &european::PT_BR
    } else {
        &EN
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translated_languages_have_localized_delete_confirm_and_sync_copy() {
        for lang in super::super::language::supported_languages() {
            assert!(
                has_translation(lang.code),
                "untranslated language {} must not be listed in selector",
                lang.code
            );
            let t = strings_for(lang.code);
            if !lang.code.eq_ignore_ascii_case("en") {
                assert_ne!(t.close, EN.close, "missing close label for {}", lang.code);
                assert_ne!(
                    t.cancel, EN.cancel,
                    "missing cancel label for {}",
                    lang.code
                );
                assert_ne!(t.settings, EN.settings, "missing title for {}", lang.code);
                assert_ne!(
                    t.sync_memory, EN.sync_memory,
                    "missing sync status for {}",
                    lang.code
                );
                assert_ne!(
                    t.delete_workspace_confirm_suffix, EN.delete_workspace_confirm_suffix,
                    "missing delete confirm copy for {}",
                    lang.code
                );
            }
        }
    }
}
