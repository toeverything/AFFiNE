//! Zero-allocation static localization tables and runtime lookup for the main desktop workbench.

mod cjk;
mod collab_surfaces;
mod collab_surfaces_a;
mod collab_surfaces_b;
mod comments_notifications;
mod comments_notifications_a;
mod comments_notifications_b;
mod eu_east;
mod eu_west;
mod export_menu;
mod filters;
mod filters_a;
mod filters_b;
mod global_a;
mod global_b;
mod header_menu;
mod helpers;
pub(crate) mod history;
mod history_a;
mod history_b;
mod labels;
mod labels_a;
mod labels_b;
mod live_surfaces;
mod nordic_med;
mod page_header;
mod page_header_a;
mod page_header_b;
mod share;
mod shell_menu;
mod sign_in;
mod sign_in_a;
mod sign_in_b;

pub use collab_surfaces::*;
pub use comments_notifications::*;
pub use export_menu::*;
pub use filters::*;
pub use header_menu::*;
pub use helpers::*;
pub use labels::*;
pub(crate) use live_surfaces::*;
pub use page_header::*;
pub use share::*;
pub(crate) use shell_menu::shell_menu;
pub use sign_in::*;
use ui::SharedString;

/// Supported canonical workbench locales.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Locale {
    #[default]
    En,
    ZhHans,
    ZhHant,
    Ja,
    Ko,
    De,
    Fr,
    Es,
    PtBr,
    Ru,
    Pl,
    Uk,
    It,
    Ca,
    Da,
    NbNo,
    SvSe,
    Ar,
    Fa,
    Tr,
    Hi,
    Kk,
    Ur,
}

impl Locale {
    /// Parse a BCP-47 language tag using pure ASCII byte comparisons (zero heap allocations).
    pub fn parse(language_code: &str) -> Self {
        Self::parse_exact(language_code).unwrap_or(Self::En)
    }

    /// Parse a recognized BCP-47 language tag, returning `None` for empty or unknown tags.
    pub fn parse_exact(language_code: &str) -> Option<Self> {
        let code = language_code.trim();
        if code.is_empty() {
            return None;
        }
        if tag_eq(code, "en") || tag_starts_with_prefix(code, "en-") {
            return Some(Self::En);
        }
        if tag_eq(code, "zh-hant")
            || tag_starts_with_prefix(code, "zh-hant-")
            || tag_eq(code, "zh-tw")
            || tag_starts_with_prefix(code, "zh-tw-")
            || tag_eq(code, "zh-hk")
            || tag_starts_with_prefix(code, "zh-hk-")
            || tag_eq(code, "zh-mo")
            || tag_starts_with_prefix(code, "zh-mo-")
        {
            return Some(Self::ZhHant);
        }
        if tag_eq(code, "zh") || tag_starts_with_prefix(code, "zh-") {
            return Some(Self::ZhHans);
        }
        if tag_eq(code, "ja") || tag_starts_with_prefix(code, "ja-") {
            return Some(Self::Ja);
        }
        if tag_eq(code, "ko") || tag_starts_with_prefix(code, "ko-") {
            return Some(Self::Ko);
        }
        if tag_eq(code, "fr") || tag_starts_with_prefix(code, "fr-") {
            return Some(Self::Fr);
        }
        if tag_eq(code, "de") || tag_starts_with_prefix(code, "de-") {
            return Some(Self::De);
        }
        if tag_eq(code, "es") || tag_starts_with_prefix(code, "es-") {
            return Some(Self::Es);
        }
        if tag_eq(code, "pt") || tag_starts_with_prefix(code, "pt-") {
            return Some(Self::PtBr);
        }
        if tag_eq(code, "ru") || tag_starts_with_prefix(code, "ru-") {
            return Some(Self::Ru);
        }
        if tag_eq(code, "pl") || tag_starts_with_prefix(code, "pl-") {
            return Some(Self::Pl);
        }
        if tag_eq(code, "uk") || tag_starts_with_prefix(code, "uk-") {
            return Some(Self::Uk);
        }
        if tag_eq(code, "it") || tag_starts_with_prefix(code, "it-") {
            return Some(Self::It);
        }
        if tag_eq(code, "ca") || tag_starts_with_prefix(code, "ca-") {
            return Some(Self::Ca);
        }
        if tag_eq(code, "da") || tag_starts_with_prefix(code, "da-") {
            return Some(Self::Da);
        }
        if tag_eq(code, "nb")
            || tag_starts_with_prefix(code, "nb-")
            || tag_eq(code, "no")
            || tag_starts_with_prefix(code, "no-")
        {
            return Some(Self::NbNo);
        }
        if tag_eq(code, "sv") || tag_starts_with_prefix(code, "sv-") {
            return Some(Self::SvSe);
        }
        if tag_eq(code, "ar") || tag_starts_with_prefix(code, "ar-") {
            return Some(Self::Ar);
        }
        if tag_eq(code, "fa") || tag_starts_with_prefix(code, "fa-") {
            return Some(Self::Fa);
        }
        if tag_eq(code, "tr") || tag_starts_with_prefix(code, "tr-") {
            return Some(Self::Tr);
        }
        if tag_eq(code, "hi") || tag_starts_with_prefix(code, "hi-") {
            return Some(Self::Hi);
        }
        if tag_eq(code, "kk") || tag_starts_with_prefix(code, "kk-") {
            return Some(Self::Kk);
        }
        if tag_eq(code, "ur") || tag_starts_with_prefix(code, "ur-") {
            return Some(Self::Ur);
        }
        None
    }

    /// Return `true` when settings modal has a dedicated localized copy table for this locale.
    pub const fn has_settings_translation(self) -> bool {
        matches!(
            self,
            Self::En
                | Self::ZhHans
                | Self::ZhHant
                | Self::Ja
                | Self::Ko
                | Self::Fr
                | Self::De
                | Self::Es
                | Self::PtBr
        )
    }
}

#[inline]
fn normalize_tag_byte(b: u8) -> u8 {
    match b {
        b'_' => b'-',
        _ => b.to_ascii_lowercase(),
    }
}

#[inline]
fn tag_eq(code: &str, expected_lower: &str) -> bool {
    let a = code.as_bytes();
    let b = expected_lower.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .all(|(&x, &y)| normalize_tag_byte(x) == y)
}

#[inline]
fn tag_starts_with_prefix(code: &str, prefix_lower_dash: &str) -> bool {
    let a = code.as_bytes();
    let p = prefix_lower_dash.as_bytes();
    if a.len() < p.len() {
        return false;
    }
    a[..p.len()]
        .iter()
        .zip(p.iter())
        .all(|(&x, &y)| normalize_tag_byte(x) == y)
}

/// Static translation table for all primary desktop workbench UI surfaces.
pub struct WorkbenchStrings {
    pub search: &'static str,
    pub all_docs: &'static str,
    pub all_docs_header: &'static str,
    pub journals: &'static str,
    pub favorites: &'static str,
    pub organize: &'static str,
    pub tags: &'static str,
    pub collections: &'static str,
    pub others: &'static str,
    pub trash: &'static str,
    pub settings: &'static str,
    pub import: &'static str,
    pub collection: &'static str,
    pub untitled: &'static str,
    pub share: &'static str,
    pub read_only: &'static str,
    pub template: &'static str,
    pub loading_doc: &'static str,
    pub doc_not_found: &'static str,
    pub local_workspaces: &'static str,
    pub sign_in: &'static str,
    pub add_account: &'static str,
    pub new_workspace: &'static str,
    pub add_server: &'static str,
    pub enable_cloud: &'static str,
    pub new_page: &'static str,
    pub new_edgeless: &'static str,
    pub no_favorites: &'static str,
    pub no_folders: &'static str,
    pub no_collections: &'static str,
    pub no_tags: &'static str,
    pub empty_folder: &'static str,
    pub empty_collection: &'static str,
    pub no_docs: &'static str,
    pub no_linked_docs: &'static str,
    pub new_folder: &'static str,
    pub new_collection: &'static str,
    pub new_doc: &'static str,
    pub new_tag: &'static str,
    pub name_label: &'static str,
    pub open: &'static str,
    pub edit_collection: &'static str,
    pub add_docs: &'static str,
    pub view_info: &'static str,
    pub open_in_new_tab: &'static str,
    pub open_in_split_view: &'static str,
    pub add_to_favourites: &'static str,
    pub remove_from_favourites: &'static str,
    pub add_to_favorites: &'static str,
    pub remove_from_favorites: &'static str,
    pub add_linked_doc: &'static str,
    pub duplicate: &'static str,
    pub rename: &'static str,
    pub remove_from_folder: &'static str,
    pub move_to_trash: &'static str,
    pub delete_folder: &'static str,
    pub delete: &'static str,
    pub qs_placeholder: &'static str,
    pub qs_group_recent: &'static str,
    pub qs_group_docs: &'static str,
    pub qs_group_collections: &'static str,
    pub qs_group_tags: &'static str,
    pub qs_group_actions: &'static str,
    pub qs_no_matches: &'static str,
    pub qs_filter_tag_placeholder: &'static str,
    pub qs_switch_on: &'static str,
    pub qs_switch_off: &'static str,
    pub cmd_new_page: &'static str,
    pub cmd_new_edgeless: &'static str,
    pub cmd_page_width_standard: &'static str,
    pub cmd_page_width_full: &'static str,
    pub cmd_split_view: &'static str,
    pub cmd_close_pane: &'static str,
    pub cmd_goto_all: &'static str,
    pub cmd_goto_journals: &'static str,
    pub cmd_goto_trash: &'static str,
    pub cmd_open_settings: &'static str,
    pub cmd_toggle_sidebar: &'static str,
    pub create_new_page_prefix: &'static str,
    pub create_new_edgeless_prefix: &'static str,
    pub page: &'static str,
    pub edgeless: &'static str,
    pub all: &'static str,
    pub restore: &'static str,
    pub restore_it: &'static str,
    pub delete_permanently: &'static str,
    pub trash_empty: &'static str,
    pub clear: &'static str,
    pub clear_selection: &'static str,
    pub select_all: &'static str,
    pub delete_doc_title: &'static str,
    pub cancel: &'static str,
    pub confirm: &'static str,
    pub create: &'static str,
    pub edit: &'static str,
    pub save: &'static str,
    pub preview: &'static str,
    pub reset: &'static str,
    pub add_tag: &'static str,
    pub filter: &'static str,
    pub add_filter_rule: &'static str,
    pub rules: &'static str,
    pub pages: &'static str,
    pub selected: &'static str,
    pub selected_docs: &'static str,
    pub search_doc_placeholder: &'static str,
    pub doc_label: &'static str,
    pub is_label: &'static str,
    pub is_not_label: &'static str,
    pub include_tips_title: &'static str,
    pub include_tips: &'static str,
    pub collection_new_page: &'static str,
    pub collection_add_doc_title: &'static str,
    pub collection_add_doc_desc: &'static str,
    pub edit_collection_rules: &'static str,
    pub no_results: &'static str,
    pub display_view: &'static str,
    pub view_list: &'static str,
    pub view_grid: &'static str,
    pub display_properties: &'static str,
    pub property: &'static str,
    pub body: &'static str,
    pub grouping: &'static str,
    pub no_grouping: &'static str,
    pub remove_group: &'static str,
    pub updated: &'static str,
    pub created: &'static str,
    pub title: &'static str,
    pub doc_mode: &'static str,
    pub page_width: &'static str,
    pub full_width: &'static str,
    pub standard_width: &'static str,
    pub today: &'static str,
    pub yesterday: &'static str,
    pub last_7_days: &'static str,
    pub last_30_days: &'static str,
    pub earlier: &'static str,
    pub no_date: &'static str,
    pub never_updated: &'static str,
    pub untagged: &'static str,
    pub favourited: &'static str,
    pub not_favourited: &'static str,
    pub checked: &'static str,
    pub unchecked: &'static str,
    pub empty_value: &'static str,
    pub no_value: &'static str,
    pub favorite_action: &'static str,
    pub select_checkbox: &'static str,
    pub updated_ascending: &'static str,
    pub updated_descending: &'static str,
    pub created_ascending: &'static str,
    pub created_descending: &'static str,
    pub all_types: &'static str,
    pub local_scratchpad_draft: &'static str,
    pub create_folder_default: &'static str,
    pub add_tags: &'static str,
    pub add_collections: &'static str,
}

pub(super) static EN: WorkbenchStrings = WorkbenchStrings {
    search: "Search",
    all_docs: "All docs",
    all_docs_header: "All docs",
    journals: "Journals",
    favorites: "Favorites",
    organize: "Organize",
    tags: "Tags",
    collections: "Collections",
    others: "Others",
    trash: "Trash",
    settings: "Settings",
    import: "Import",
    collection: "Collection",
    untitled: "Untitled",
    share: "Share",
    read_only: "Read-only",
    template: "Template",
    loading_doc: "Loading document…",
    doc_not_found: "Document not found",
    local_workspaces: "Local workspaces",
    sign_in: "Sign in",
    add_account: "Add account",
    new_workspace: "New workspace",
    add_server: "Add self-hosted server",
    enable_cloud: "Enable AFFiNE Cloud",
    new_page: "New Page",
    new_edgeless: "New Edgeless",
    no_favorites: "No favorites",
    no_folders: "No folders",
    no_collections: "No collections",
    no_tags: "No tags",
    empty_folder: "Empty folder",
    empty_collection: "Empty collection",
    no_docs: "No docs",
    no_linked_docs: "No linked docs",
    new_folder: "New Folder",
    new_collection: "New collection",
    new_doc: "New doc",
    new_tag: "New tag",
    name_label: "Name",
    open: "Open",
    edit_collection: "Edit collection",
    add_docs: "Add docs",
    view_info: "View info",
    open_in_new_tab: "Open in new tab",
    open_in_split_view: "Open in split view",
    add_to_favourites: "Add to favorites",
    remove_from_favourites: "Remove from favorites",
    add_to_favorites: "Add to favorites",
    remove_from_favorites: "Remove from favorites",
    add_linked_doc: "New linked doc",
    duplicate: "Duplicate",
    rename: "Rename",
    remove_from_folder: "Remove from folder",
    move_to_trash: "Move to trash",
    delete_folder: "Delete folder",
    delete: "Delete",
    qs_placeholder: "Type a command or search anything...",
    qs_group_recent: "Recent",
    qs_group_docs: "Docs",
    qs_group_collections: "Collections",
    qs_group_tags: "Tags",
    qs_group_actions: "Actions",
    qs_no_matches: "No matches",
    qs_filter_tag_placeholder: "Filter docs by tag...",
    qs_switch_on: "ON",
    qs_switch_off: "OFF",
    cmd_new_page: "New Page",
    cmd_new_edgeless: "New Edgeless Whiteboard",
    cmd_page_width_standard: "Change current page width to standard",
    cmd_page_width_full: "Change current page width to full width",
    cmd_split_view: "Toggle Split View",
    cmd_close_pane: "Close Active Pane",
    cmd_goto_all: "Go to all docs",
    cmd_goto_journals: "Go to Journals",
    cmd_goto_trash: "Go to trash",
    cmd_open_settings: "Go to Settings",
    cmd_toggle_sidebar: "Expand/collapse sidebar",
    create_new_page_prefix: "Create new doc: ",
    create_new_edgeless_prefix: "Create new edgeless: ",
    page: "Page",
    edgeless: "Edgeless",
    all: "All",
    restore: "Restore",
    restore_it: "Restore it",
    delete_permanently: "Delete permanently",
    trash_empty: "Trash is empty.",
    clear: "Clear",
    clear_selection: "Clear selection",
    select_all: "Select all",
    delete_doc_title: "Delete doc?",
    cancel: "Cancel",
    confirm: "Confirm",
    create: "Create",
    edit: "Edit",
    save: "Save",
    preview: "Preview",
    reset: "Reset",
    add_tag: "Add tag",
    filter: "Filter",
    add_filter_rule: "Add Filter Rule",
    rules: "Rules",
    pages: "Docs",
    selected: "Selected",
    selected_docs: "Selected docs",
    search_doc_placeholder: "Search doc...",
    doc_label: "Doc",
    is_label: "is",
    is_not_label: "is-not",
    include_tips_title: "What is \"Selected docs\"？",
    include_tips: "“Selected docs” refers to manually adding docs rather than automatically adding them through rule matching. You can manually add docs through the “Add selected docs” option or by dragging and dropping.",
    collection_new_page: "New doc",
    collection_add_doc_title: "Add new doc to this collection",
    collection_add_doc_desc: "Do you want to add a document to the current collection? If it is filtered based on rules, this will add a set of included rules.",
    edit_collection_rules: "Edit collection rules",
    no_results: "No results",
    display_view: "View",
    view_list: "List",
    view_grid: "Grid",
    display_properties: "Display Properties",
    property: "Property",
    body: "Body",
    grouping: "Grouping",
    no_grouping: "No grouping",
    remove_group: "Remove group",
    updated: "Updated",
    created: "Created",
    title: "Title",
    doc_mode: "Doc mode",
    page_width: "Page width",
    full_width: "Full width",
    standard_width: "Standard",
    today: "Today",
    yesterday: "Yesterday",
    last_7_days: "Last 7 days",
    last_30_days: "Last 30 days",
    earlier: "Earlier",
    no_date: "No Date",
    never_updated: "Never updated",
    untagged: "Untagged",
    favourited: "Favourited",
    not_favourited: "Not favourited",
    checked: "Checked",
    unchecked: "Unchecked",
    empty_value: "Empty",
    no_value: "No value",
    favorite_action: "Favorite",
    select_checkbox: "Select checkbox",
    updated_ascending: "Updated ascending",
    updated_descending: "Updated descending",
    created_ascending: "Created ascending",
    created_descending: "Created descending",
    all_types: "All types",
    local_scratchpad_draft: "Local scratchpad draft",
    create_folder_default: "New Folder",
    add_tags: "Add tags",
    add_collections: "Add Collections",
};

/// Return the static workbench copy table for `language_code` with zero heap allocations.
pub fn workbench(language_code: &str) -> &'static WorkbenchStrings {
    workbench_for(Locale::parse(language_code))
}

/// Return the static workbench copy table for a resolved [`Locale`].
pub const fn workbench_for(locale: Locale) -> &'static WorkbenchStrings {
    match locale {
        Locale::En => &EN,
        Locale::ZhHans => &cjk::ZH_HANS,
        Locale::ZhHant => &cjk::ZH_HANT,
        Locale::Ja => &cjk::JA,
        Locale::Ko => &cjk::KO,
        Locale::De => &eu_west::DE,
        Locale::Fr => &eu_west::FR,
        Locale::Es => &eu_west::ES,
        Locale::PtBr => &eu_west::PT_BR,
        Locale::Ru => &eu_east::RU,
        Locale::Pl => &eu_east::PL,
        Locale::Uk => &eu_east::UK,
        Locale::It => &eu_east::IT,
        Locale::Ca => &nordic_med::CA,
        Locale::Da => &nordic_med::DA,
        Locale::NbNo => &nordic_med::NB_NO,
        Locale::SvSe => &nordic_med::SV_SE,
        Locale::Ar => &global_a::AR,
        Locale::Fa => &global_a::FA,
        Locale::Tr => &global_a::TR,
        Locale::Hi => &global_b::HI,
        Locale::Kk => &global_b::KK,
        Locale::Ur => &global_b::UR,
    }
}

/// Borrow a `&str` static label as a zero-allocation `SharedString`.
#[inline]
pub fn static_shared(text: &'static str) -> SharedString {
    SharedString::new_static(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_parse_matches_bcp47_and_fallback_tags() {
        assert_eq!(Locale::parse("en"), Locale::En);
        assert_eq!(Locale::parse("en-US"), Locale::En);
        assert_eq!(Locale::parse("zh-Hans"), Locale::ZhHans);
        assert_eq!(Locale::parse("zh_CN"), Locale::ZhHans);
        assert_eq!(Locale::parse("zh-TW"), Locale::ZhHant);
        assert_eq!(Locale::parse("zh-Hant"), Locale::ZhHant);
        assert_eq!(Locale::parse("pt-BR"), Locale::PtBr);
        assert_eq!(Locale::parse("pt-PT"), Locale::PtBr);
        assert_eq!(Locale::parse("es-AR"), Locale::Es);
        assert_eq!(Locale::parse("ru-RU"), Locale::Ru);
        assert_eq!(Locale::parse("unknown"), Locale::En);
        assert_eq!(Locale::parse_exact(""), None);
    }

    #[test]
    fn core_locales_localize_workbench_key_surfaces() {
        let en = workbench("en");
        for code in [
            "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru",
        ] {
            let t = workbench(code);
            assert_ne!(t.all_docs, en.all_docs, "all_docs {code}");
            assert_ne!(t.favorites, en.favorites, "favorites {code}");
            assert_ne!(t.trash, en.trash, "trash {code}");
            assert_ne!(t.settings, en.settings, "settings {code}");
            assert_ne!(t.share, en.share, "share {code}");
            assert_ne!(t.untitled, en.untitled, "untitled {code}");
            assert_ne!(t.restore_it, en.restore_it, "restore_it {code}");
            assert_ne!(
                t.delete_permanently, en.delete_permanently,
                "delete_permanently {code}"
            );
        }
    }

    #[test]
    fn all_23_locales_cover_workbench_and_helper_copy() {
        let en = workbench("en");
        for code in [
            "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk",
            "it", "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
        ] {
            let locale = Locale::parse_exact(code).expect("canonical locale");
            let t = workbench(code);
            assert!(!t.all_docs.is_empty(), "all_docs empty for {code}");
            assert!(
                !t.all_docs_header.is_empty(),
                "all_docs_header empty for {code}"
            );
            assert!(!select_label(locale).is_empty(), "select empty for {code}");
            assert!(
                !trash_delete_confirm_title(locale).is_empty(),
                "trash_delete_confirm_title empty for {code}"
            );
            if code != "en" {
                assert_ne!(
                    select_label(locale),
                    select_label(Locale::En),
                    "select fallback to EN for {code}"
                );
                assert_ne!(
                    trash_delete_confirm_title(locale),
                    trash_delete_confirm_title(Locale::En),
                    "trash_delete_confirm_title fallback to EN for {code}"
                );
                assert_ne!(
                    n_selected(locale, 2),
                    n_selected(Locale::En, 2),
                    "n_selected fallback to EN for {code}"
                );
                assert_ne!(
                    open_in_center_peek(locale),
                    open_in_center_peek(Locale::En),
                    "open_in_center_peek fallback to EN for {code}"
                );
                assert_ne!(
                    permanent_delete_desc(locale, 2),
                    permanent_delete_desc(Locale::En, 2),
                    "permanent_delete_desc fallback to EN for {code}"
                );
            }
        }
        assert_eq!(workbench("en").all_docs_header, "All docs");
        assert_eq!(trash_delete_confirm_title(Locale::En), "Permanently delete");
        assert_eq!(workbench("zh-Hans").all_docs_header, "全部文档");
        assert_eq!(n_selected(Locale::ZhHans, 2), "已选择 2 篇文档");
        assert_eq!(trash_delete_confirm_title(Locale::ZhHans), "永久删除");
        assert_eq!(workbench("zh-Hant").all_docs_header, "所有頁面");
        assert_eq!(n_selected(Locale::ZhHant, 2), "2 已選擇");
        assert_eq!(trash_delete_confirm_title(Locale::ZhHant), "永久刪除");
        assert_eq!(n_selected(Locale::Ja, 2), "2 件選択されました");
        assert_eq!(trash_delete_confirm_title(Locale::Ja), "永久削除");
        assert_eq!(trash_delete_confirm_title(Locale::Ko), "영구 삭제");
        assert_eq!(trash_delete_confirm_title(Locale::De), "Dauerhaft löschen");
        assert_eq!(workbench("fr").all_docs, "Toutes les pages");
        assert_eq!(workbench("fr").all_docs_header, "Tous les documents");
        assert_eq!(n_selected(Locale::Fr, 2), "2 sélectionnés");
        assert_eq!(
            trash_delete_confirm_title(Locale::Fr),
            "Supprimer définitivement"
        );
        assert_eq!(workbench("es").all_docs_header, "Todas las páginas");
        assert_eq!(n_selected(Locale::Es, 2), "2 seleccionado");
        assert_eq!(
            trash_delete_confirm_title(Locale::Es),
            "Borrar permanentemente"
        );
        assert_eq!(
            trash_delete_confirm_title(Locale::PtBr),
            "Excluir permanentemente"
        );
        assert_eq!(n_selected(Locale::Ru, 2), "2 выбрано");
        assert_eq!(
            trash_delete_confirm_title(Locale::Ru),
            "Окончательно удалить"
        );
        assert_eq!(workbench("uk").all_docs_header, "Всі документи");
        assert_eq!(workbench("ca").all_docs_header, "Totes les pàgines");
        assert_eq!(workbench("ar").all_docs_header, "جميع المستندات");
        assert_eq!(workbench("tr").all_docs_header, "Tüm belgeler");
        assert_eq!(select_label(Locale::It), "Seleziona");
        assert_eq!(n_selected(Locale::It, 2), "2 selezionato");
        assert_eq!(
            trash_delete_confirm_title(Locale::It),
            "Elimina definitivamente"
        );
        assert_ne!(en.all_docs_header, "");
    }

    #[test]
    fn all_23_locales_cover_local_share_sync_and_recent_group() {
        for code in [
            "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk",
            "it", "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
        ] {
            let locale = Locale::parse_exact(code).expect("canonical locale");
            let t = workbench_for(locale);
            let ls = local_share(locale);
            for field in [
                t.qs_group_recent,
                ls.local_cloud_description,
                ls.enable_cloud,
                ls.choose_server,
                ls.cancel,
                ls.copy_link,
                ls.copied_link,
                ls.copy_page_link,
                ls.copy_edgeless_link,
                ls.copy_block_link,
                ls.copied_toast,
                settings_sign(locale),
                sync_affine_cloud(locale),
            ] {
                assert!(!field.is_empty(), "empty field for {code}");
            }
        }
        assert_eq!(workbench("en").qs_group_recent, "Recent");
        assert_eq!(workbench("zh-Hans").qs_group_recent, "最近");
        assert_eq!(workbench("fr").qs_group_recent, "Récent");
        assert_eq!(settings_sign(Locale::ZhHans), "登录 / 注册");
        assert_eq!(sync_affine_cloud(Locale::ZhHans), "通过 AFFiNE Cloud 同步");
    }
}
