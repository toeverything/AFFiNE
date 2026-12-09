//! Localized UI copy for the desktop settings modal.

#[cfg(not(target_arch = "wasm32"))]
mod backup;
mod billing;
mod cjk;
mod cloud;
mod european;
mod rows;
mod storage;
mod workspace;

use crate::i18n::{Locale, LocaleCache, compact_pool, compact_strings};

#[cfg(not(target_arch = "wasm32"))]
pub(super) use backup::{BackupStrings, backup_strings, enable_local_workspace};
pub(super) use billing::{BillingStrings, billing_strings};
pub(super) use cloud::CloudStrings;
pub(super) use rows::RowStrings;
pub(super) use storage::StorageStrings;
pub(super) use workspace::{PROPERTY_KINDS, WorkspaceStrings, workspace_strings};

compact_strings! {
    /// Localized strings rendered by the settings modal for a single display language.
    #[derive(Clone, Copy)]
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) struct SettingsStrings {
        refs {
            pub cloud: &'static CloudStrings,
            pub storage: &'static StorageStrings,
            pub rows: &'static RowStrings,
        }
        pub account: [str; 9],
        pub settings: str,
        pub general_group: str,
        pub workspace_group: str,
        pub nav_appearance: str,
        pub nav_editor: str,
        pub nav_shortcuts: str,
        pub nav_preference: str,
        pub nav_properties: str,
        pub nav_storage: str,
        pub nav_members: str,
        pub nav_about: str,

        pub appearance_title: str,
        pub appearance_desc: str,
        pub theme_section: str,
        pub color_scheme: str,
        pub color_scheme_desc: str,
        pub theme_light: str,
        pub theme_dark: str,
        pub theme_system: str,
        pub display_language: str,
        pub display_language_desc: str,
        pub sidebar_section: str,
        pub show_linked_doc: str,
        pub show_linked_doc_desc: str,

        pub editor_title: str,
        pub editor_desc: str,
        pub editor_general_section: str,
        pub new_doc_default_mode: str,
        pub new_doc_default_mode_desc: str,
        pub mode_page: str,
        pub mode_edgeless: str,
        pub font_style: str,
        pub font_style_desc: str,
        pub font_size: str,
        pub font_size_desc: str,
        pub page_section: str,
        pub default_page_width: str,
        pub default_page_width_desc: str,
        pub page_width_standard: str,
        pub page_width_full: str,

        pub shortcuts_title: str,
        pub shortcuts_desc: str,
        pub shortcuts_markdown_section: str,
        pub shortcut_quick_search: str,
        pub shortcut_new_page: str,
        pub shortcut_toggle_sidebar: str,
        pub shortcut_go_back: str,
        pub shortcut_go_forward: str,
        pub shortcut_copy_private_link: str,
        pub shortcut_new_tab: str,
        pub shortcut_new_window: str,
        pub shortcut_close_view: str,
        pub shortcut_reopen_closed_tab: str,
        pub shortcut_next_tab: str,
        pub shortcut_previous_tab: str,
        pub shortcut_switch_to_tab: str,
        pub shortcut_undo: str,
        pub shortcut_redo: str,
        pub shortcut_bold: str,
        pub shortcut_italic: str,
        pub shortcut_underline: str,
        pub shortcut_strikethrough: str,
        pub shortcut_inline_code: str,
        pub shortcut_code_block: str,
        pub shortcut_link: str,
        pub shortcut_body_text: str,
        pub shortcut_heading_template: str,
        pub shortcut_bulleted_list: str,
        pub shortcut_numbered_list: str,
        pub shortcut_divider: str,
        pub shortcut_increase_indent: str,
        pub shortcut_reduce_indent: str,
        pub shortcut_align_left: str,
        pub shortcut_align_center: str,
        pub shortcut_align_right: str,
        pub shortcut_move_block_up: str,
        pub shortcut_move_block_down: str,
        pub shortcut_switch_to_edgeless: str,
        pub shortcut_select_all: str,
        pub shortcut_zoom_in: str,
        pub shortcut_zoom_out: str,
        pub shortcut_zoom_100: str,
        pub shortcut_zoom_fit: str,
        pub shortcut_zoom_selection: str,
        pub shortcut_select: str,
        pub shortcut_text: str,
        pub shortcut_shape: str,
        pub shortcut_connector: str,
        pub shortcut_pen: str,
        pub shortcut_hand: str,
        pub shortcut_note: str,
        pub shortcut_frame: str,
        pub shortcut_bring_forward: str,
        pub shortcut_send_backward: str,
        pub shortcut_switch_to_page: str,
        pub shortcut_group: str,
        pub shortcut_ungroup: str,
        pub shortcut_settings: str,
        pub shortcut_find: str,
        pub shortcut_replace: str,
        pub shortcut_highlighter: str,
        pub shortcut_eraser: str,
        pub shortcut_quote: str,
        pub shortcut_todo_list: str,
        pub shortcut_inline_equation: str,

        pub preference_title: str,
        pub preference_desc: str,
        pub info_section: str,
        pub workspace_name: str,
        pub workspace_name_placeholder: str,
        pub save: str,
        pub cancel: str,
        pub close: str,
        pub delete: str,
        pub template_section: str,
        pub journal_template: str,
        pub journal_template_desc: str,
        pub page_template: str,
        pub page_template_desc: str,
        pub select_page_template: str,
        pub select_page_template_desc: str,
        pub none_option: str,
        pub remove_template: str,
        pub untitled: str,
        pub no_templates_yet: str,
        pub delete_workspace: str,
        pub delete_workspace_desc: str,
        pub delete_workspace_title: str,
        pub delete_workspace_confirm_prefix: str,
        pub delete_workspace_confirm_suffix: str,

        pub properties_title: str,
        pub properties_desc: str,

        pub storage_title: str,
        pub storage_desc: str,
        pub backup_section: str,
        pub full_backup: str,
        pub full_backup_desc: str,
        pub export_workspace: str,

        pub about_title: str,
        pub about_desc: str,
        pub version_section: str,
        pub editor_version: str,
    }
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
    delete: "Delete",
    template_section: "Template",
    journal_template: "Journal Template",
    journal_template_desc: "Template used when creating new journal entries.",
    page_template: "Page Template",
    page_template_desc: "Apply a default template to newly created pages.",
    select_page_template: "Select Page Template",
    select_page_template_desc: "Choose which template document new pages copy.",
    none_option: "None",
    remove_template: "Remove template",
    untitled: "Untitled",
    no_templates_yet: "No template documents marked yet.",
    delete_workspace: "Delete workspace",
    delete_workspace_desc: "Deleting this workspace removes its local data. This cannot be undone.",
    delete_workspace_title: "Delete workspace?",
    delete_workspace_confirm_prefix: "Deleting ",
    delete_workspace_confirm_suffix: " cannot be undone. All contents in this workspace will be lost.",

    properties_title: "Workspace properties",
    properties_desc: "Manage properties shown in documents across this workspace",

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
    static TABLES: LocaleCache<SettingsStrings> = LocaleCache::new();
    let locale = Locale::parse(language_code);
    TABLES.get(locale, &EN, strings_pool, |pool| {
        SettingsStrings::decode(
            pool,
            cloud::strings(locale),
            storage::strings(locale),
            rows::strings(locale),
        )
    })
}

fn strings_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::ZhHans => cjk::ZH_HANS,
        Locale::ZhHant => cjk::ZH_HANT,
        Locale::Ja => cjk::JA,
        Locale::Ko => cjk::KO,
        Locale::Fr => european::FR,
        Locale::De => european::DE,
        Locale::Es => european::ES,
        Locale::PtBr => european::PT_BR,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{assert_pools, locale_code};

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            SettingsStrings::named_texts,
            strings_pool,
            |pool| SettingsStrings::decode(pool, &cloud::EN, &storage::EN, &rows::EN),
            |locale| strings_for(locale_code(locale)),
            &[
                (Locale::Ja, "delete_workspace_confirm_prefix"),
                (Locale::Ko, "delete_workspace_confirm_prefix"),
            ],
        );
    }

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
            ("workspace/mod.rs", include_str!("workspace/mod.rs")),
            ("workspace/a.rs", include_str!("workspace/a.rs")),
            ("workspace/b.rs", include_str!("workspace/b.rs")),
            ("workspace/c.rs", include_str!("workspace/c.rs")),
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
    fn translated_languages_have_localized_delete_confirm_storage_and_row_copy() {
        for lang in super::super::language::supported_languages() {
            let t = strings_for(lang.code());
            if !has_translation(lang.code()) {
                assert_eq!(
                    t.settings,
                    EN.settings,
                    "settings fallback for {} must resolve to EN",
                    lang.code()
                );
                assert_eq!(t.close, EN.close);
                continue;
            }
            if !lang.code().eq_ignore_ascii_case("en") {
                assert_ne!(t.close, EN.close, "missing close label for {}", lang.code());
                assert_ne!(
                    t.cancel,
                    EN.cancel,
                    "missing cancel label for {}",
                    lang.code()
                );
                assert_ne!(t.settings, EN.settings, "missing title for {}", lang.code());
                assert_ne!(
                    t.delete_workspace_confirm_suffix,
                    EN.delete_workspace_confirm_suffix,
                    "missing delete confirm copy for {}",
                    lang.code()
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
                    (t.remove_template, EN.remove_template, "remove template"),
                ] {
                    assert_ne!(copy, en, "missing {what} copy for {}", lang.code());
                }
            }
        }
    }
}
