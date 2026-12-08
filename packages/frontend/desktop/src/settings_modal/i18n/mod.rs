//! Localized UI copy for the desktop settings modal.

#[cfg(not(target_arch = "wasm32"))]
mod backup;
mod billing;
mod cjk;
mod cloud;
mod european;
mod rows;
mod storage;

#[cfg(not(target_arch = "wasm32"))]
pub(super) use backup::{BackupStrings, backup_strings};
pub(super) use billing::{BillingStrings, billing_strings};
pub(super) use cloud::CloudStrings;
pub(super) use rows::RowStrings;
pub(super) use storage::StorageStrings;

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
    pub nav_members: &'static str,
    pub account: [&'static str; 9],
    pub cloud: &'static CloudStrings,
    pub storage: &'static StorageStrings,
    pub rows: &'static RowStrings,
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
    pub sidebar_section: &'static str,
    pub show_linked_doc: &'static str,
    pub show_linked_doc_desc: &'static str,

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
    pub shortcuts_markdown_section: &'static str,
    pub shortcut_quick_search: &'static str,
    pub shortcut_new_page: &'static str,
    pub shortcut_toggle_sidebar: &'static str,
    pub shortcut_go_back: &'static str,
    pub shortcut_go_forward: &'static str,
    pub shortcut_copy_private_link: &'static str,
    pub shortcut_new_tab: &'static str,
    pub shortcut_new_window: &'static str,
    pub shortcut_close_view: &'static str,
    pub shortcut_reopen_closed_tab: &'static str,
    pub shortcut_next_tab: &'static str,
    pub shortcut_previous_tab: &'static str,
    pub shortcut_switch_to_tab: &'static str,
    pub shortcut_undo: &'static str,
    pub shortcut_redo: &'static str,
    pub shortcut_bold: &'static str,
    pub shortcut_italic: &'static str,
    pub shortcut_underline: &'static str,
    pub shortcut_strikethrough: &'static str,
    pub shortcut_inline_code: &'static str,
    pub shortcut_code_block: &'static str,
    pub shortcut_link: &'static str,
    pub shortcut_body_text: &'static str,
    pub shortcut_heading_template: &'static str,
    pub shortcut_bulleted_list: &'static str,
    pub shortcut_numbered_list: &'static str,
    pub shortcut_divider: &'static str,
    pub shortcut_increase_indent: &'static str,
    pub shortcut_reduce_indent: &'static str,
    pub shortcut_align_left: &'static str,
    pub shortcut_align_center: &'static str,
    pub shortcut_align_right: &'static str,
    pub shortcut_move_block_up: &'static str,
    pub shortcut_move_block_down: &'static str,
    pub shortcut_switch_to_edgeless: &'static str,
    pub shortcut_select_all: &'static str,
    pub shortcut_zoom_in: &'static str,
    pub shortcut_zoom_out: &'static str,
    pub shortcut_zoom_100: &'static str,
    pub shortcut_zoom_fit: &'static str,
    pub shortcut_zoom_selection: &'static str,
    pub shortcut_select: &'static str,
    pub shortcut_text: &'static str,
    pub shortcut_shape: &'static str,
    pub shortcut_connector: &'static str,
    pub shortcut_pen: &'static str,
    pub shortcut_hand: &'static str,
    pub shortcut_note: &'static str,
    pub shortcut_frame: &'static str,
    pub shortcut_bring_forward: &'static str,
    pub shortcut_send_backward: &'static str,
    pub shortcut_switch_to_page: &'static str,
    pub shortcut_group: &'static str,
    pub shortcut_ungroup: &'static str,
    pub shortcut_settings: &'static str,
    pub shortcut_find: &'static str,
    pub shortcut_replace: &'static str,
    pub shortcut_highlighter: &'static str,
    pub shortcut_eraser: &'static str,
    pub shortcut_quote: &'static str,
    pub shortcut_todo_list: &'static str,
    pub shortcut_inline_equation: &'static str,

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
    pub property_visibility: [&'static str; 3],
    pub custom_properties_section: &'static str,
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
    account: [
        "Account",
        "Manage your AFFiNE Cloud account.",
        "Sign in to sync your workspaces across devices.",
        "Sign in",
        "Sign out",
        "Signed in",
        "The system credential store is locked. Unlock it to resume sync.",
        "Your session expired. Sign in to resume sync.",
        "Server",
    ],
    cloud: &cloud::EN,
    storage: &storage::EN,
    rows: &rows::EN,
    settings: "Settings",
    general_group: "General",
    workspace_group: "Workspace",
    nav_appearance: "Appearance",
    nav_editor: "Editor",
    nav_shortcuts: "Shortcuts",
    nav_preference: "Preference",
    nav_properties: "Properties",
    nav_storage: "Storage",
    nav_members: "Members",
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
    sidebar_section: "Sidebar",
    show_linked_doc: "Show linked doc in sidebar",
    show_linked_doc_desc: "Control whether to show the structure of linked docs in the sidebar.",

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
    shortcuts_markdown_section: "Markdown syntax",
    shortcut_quick_search: "Quick Search",
    shortcut_new_page: "New doc",
    shortcut_toggle_sidebar: "Expand/collapse sidebar",
    shortcut_go_back: "Go back",
    shortcut_go_forward: "Go forward",
    shortcut_copy_private_link: "Copy private link",
    shortcut_new_tab: "New tab",
    shortcut_new_window: "New window",
    shortcut_close_view: "Close view",
    shortcut_reopen_closed_tab: "Reopen closed tab",
    shortcut_next_tab: "Next tab",
    shortcut_previous_tab: "Previous tab",
    shortcut_switch_to_tab: "Switch to tab 1–8 / last",
    shortcut_undo: "Undo",
    shortcut_redo: "Redo",
    shortcut_bold: "Bold",
    shortcut_italic: "Italic",
    shortcut_underline: "Underline",
    shortcut_strikethrough: "Strikethrough",
    shortcut_inline_code: "Inline code",
    shortcut_code_block: "Code block",
    shortcut_link: "Hyperlink (with selected text)",
    shortcut_body_text: "Body text",
    shortcut_heading_template: "Heading {{number}}",
    shortcut_bulleted_list: "Bulleted list",
    shortcut_numbered_list: "Numbered list",
    shortcut_divider: "Divider",
    shortcut_increase_indent: "Increase indent",
    shortcut_reduce_indent: "Reduce indent",
    shortcut_align_left: "Align left",
    shortcut_align_center: "Align center",
    shortcut_align_right: "Align right",
    shortcut_move_block_up: "Move block up",
    shortcut_move_block_down: "Move block down",
    shortcut_switch_to_edgeless: "Switch to Edgeless",
    shortcut_select_all: "Select all",
    shortcut_zoom_in: "Zoom in",
    shortcut_zoom_out: "Zoom out",
    shortcut_zoom_100: "Zoom to 100%",
    shortcut_zoom_fit: "Zoom to fit",
    shortcut_zoom_selection: "Zoom to selection",
    shortcut_select: "Select",
    shortcut_text: "Text",
    shortcut_shape: "Shape",
    shortcut_connector: "Connector",
    shortcut_pen: "Pen",
    shortcut_hand: "Hand",
    shortcut_note: "Note",
    shortcut_frame: "Frame",
    shortcut_bring_forward: "Bring forward",
    shortcut_send_backward: "Send backward",
    shortcut_switch_to_page: "Switch to Page",
    shortcut_group: "Group",
    shortcut_ungroup: "Ungroup",
    shortcut_settings: "Settings",
    shortcut_find: "Find",
    shortcut_replace: "Replace",
    shortcut_highlighter: "Highlighter",
    shortcut_eraser: "Eraser",
    shortcut_quote: "Quote",
    shortcut_todo_list: "To-do list",
    shortcut_inline_equation: "Inline equation",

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
    property_visibility: ["Always show", "Hide when empty", "Always hide"],
    custom_properties_section: "Custom properties",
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

use crate::i18n::Locale;

/// Return `true` when `language_code` maps to a complete translated table in `strings_for`.
#[cfg(test)]
pub(super) fn has_translation(language_code: &str) -> bool {
    Locale::parse_exact(language_code).is_some_and(Locale::has_settings_translation)
}

pub(crate) fn confirmation_labels(language_code: &str) -> (&'static str, &'static str) {
    let strings = strings_for(language_code);
    (strings.cancel, strings.close)
}

/// Return the localized copy table for `language_code` (falling back to English).
pub(super) fn strings_for(language_code: &str) -> &'static SettingsStrings {
    match Locale::parse(language_code) {
        Locale::ZhHans => &cjk::ZH_HANS,
        Locale::ZhHant => &cjk::ZH_HANT,
        Locale::Ja => &cjk::JA,
        Locale::Ko => &cjk::KO,
        Locale::Fr => &european::FR,
        Locale::De => &european::DE,
        Locale::Es => &european::ES,
        Locale::PtBr => &european::PT_BR,
        _ => &EN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_copy_has_no_html_entities() {
        let sources = [
            ("mod.rs", include_str!("mod.rs")),
            ("backup.rs", include_str!("backup.rs")),
            ("cjk.rs", include_str!("cjk.rs")),
            ("european.rs", include_str!("european.rs")),
            ("cloud/mod.rs", include_str!("cloud/mod.rs")),
            ("cloud/cjk.rs", include_str!("cloud/cjk.rs")),
            ("cloud/european.rs", include_str!("cloud/european.rs")),
            ("rows/mod.rs", include_str!("rows/mod.rs")),
            ("rows/cjk.rs", include_str!("rows/cjk.rs")),
            ("rows/european.rs", include_str!("rows/european.rs")),
            ("storage/mod.rs", include_str!("storage/mod.rs")),
            ("storage/cjk.rs", include_str!("storage/cjk.rs")),
            ("storage/european.rs", include_str!("storage/european.rs")),
        ];
        // Built at run time, so that this test does not find its own patterns.
        let entities = ["#", "amp;", "lt;", "gt;", "quot;", "apos;"].map(|tail| format!("&{tail}"));
        for (file, source) in sources {
            for entity in &entities {
                assert!(!source.contains(entity.as_str()), "{entity} in {file}");
            }
        }
    }

    #[test]
    fn translated_languages_have_localized_delete_confirm_sync_storage_and_row_copy() {
        for lang in super::super::language::supported_languages() {
            let t = strings_for(lang.code);
            if !has_translation(lang.code) {
                assert_eq!(
                    t.settings, EN.settings,
                    "settings fallback for {} must resolve to EN",
                    lang.code
                );
                assert_eq!(t.close, EN.close);
                continue;
            }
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
                for (copy, en, what) in [
                    (t.storage.unused_blobs, EN.storage.unused_blobs, "storage"),
                    (
                        t.storage.docs_missing,
                        EN.storage.docs_missing,
                        "storage check",
                    ),
                    (t.rows.auto_title, EN.rows.auto_title, "editor rows"),
                    (t.rows.devices, EN.rows.devices, "account devices"),
                ] {
                    assert_ne!(copy, en, "missing {what} copy for {}", lang.code);
                }
            }
        }
    }
}
