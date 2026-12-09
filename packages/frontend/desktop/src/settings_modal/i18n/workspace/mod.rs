//! Localized copy of the `Properties` and `Members` workspace settings pages in all 23 shell
//! languages.
//!
//! A template marks each value that the page puts in with `{name}`, `{count}`, or `{limit}`.

mod a;
mod b;
mod c;

use crate::i18n::{Locale, LocaleCache, compact_pool, compact_strings};

/// The workspace property types in the order of the `0.27.5` `WorkspacePropertyTypes` table.
pub(in crate::settings_modal) const PROPERTY_KINDS: [&str; 14] = [
    "tags",
    "text",
    "number",
    "checkbox",
    "date",
    "createdBy",
    "updatedBy",
    "updatedAt",
    "createdAt",
    "docPrimaryMode",
    "journal",
    "edgelessTheme",
    "pageWidth",
    "template",
];

compact_strings! {
    /// Localized strings of the `Properties` and `Members` workspace settings pages for one display
    /// language.
    pub(in crate::settings_modal) struct WorkspaceStrings {
        pub add_property: str,
        /// The heading of the property type list in the create and edit menus.
        pub property_type: str,
        /// The mark of a property type that a workspace can hold once and already holds.
        pub added: str,
        /// The names of `PROPERTY_KINDS`, in the same order.
        pub property_kinds: [str; 14],
        /// `always-show`, `hide-when-empty`, and `always-hide`.
        pub visibility: [str; 3],
        pub unnamed: str,
        pub delete_property: str,
        pub delete_property_desc: str,
        pub confirm: str,

        pub members_title: str,
        pub members_desc: str,
        pub local_notice: str,
        pub loading_summary: str,
        pub connect_summary: str,
        pub seats: str,
        pub member_count: str,
        pub invite_members: str,
        pub invite: str,
        /// One day, three days, one week, and one month.
        pub link_ttl: [str; 4],
        pub copy_link: str,
        pub copied: str,
        pub revoke_link: str,
        pub create_invite_link: str,
        pub invited: str,
        pub filter_members: str,
        pub loading_members: str,
        pub no_members: str,
        pub load_more: str,
        pub member: str,
        /// Owner, admin, collaborator, and external.
        pub roles: [str; 4],
        /// Pending, under review, needs a seat, needs a seat and review, and allocating a seat.
        pub statuses: [str; 5],
        pub approve: str,
        pub make_admin: str,
        pub demote: str,
        pub transfer: str,
        pub remove: str,
        pub transfer_title: str,
        pub transfer_desc: str,
        pub confirm_transfer: str,
        pub remove_title: str,
        pub remove_desc: str,
        pub confirm_remove: str,
        pub cancel: str,
        pub wait_until_synced: str,
        pub save_copy_and_leave: str,
        pub discard_and_leave: str,
        pub unsynced_title: str,
        pub waiting_for_sync: str,
        pub unsynced_desc: str,
    }
}

impl WorkspaceStrings {
    /// The localized name of property type `kind`, or `None` for a type that `0.27.5` does not
    /// know.
    pub(in crate::settings_modal) fn kind_name(&self, kind: &str) -> Option<&'static str> {
        PROPERTY_KINDS
            .iter()
            .position(|known| *known == kind)
            .map(|index| self.property_kinds[index])
    }

    /// The localized label of visibility `show` (`always-show` for a missing or unknown value).
    pub(in crate::settings_modal) fn visibility_label(&self, show: Option<&str>) -> &'static str {
        match show {
            Some("hide-when-empty") => self.visibility[1],
            Some("always-hide") => self.visibility[2],
            _ => self.visibility[0],
        }
    }
}

pub(in crate::settings_modal) const EN: WorkspaceStrings = WorkspaceStrings {
    add_property: "Add property",
    property_type: "Type",
    added: "Added",
    property_kinds: [
        "Tags",
        "Text",
        "Number",
        "Checkbox",
        "Date",
        "Created by",
        "Last edited by",
        "Updated",
        "Created",
        "Doc mode",
        "Journal",
        "Edgeless theme",
        "Page width",
        "Template",
    ],
    visibility: ["Always show", "Hide when empty", "Always hide"],
    unnamed: "unnamed",
    delete_property: "Delete property",
    delete_property_desc: "The \"{name}\" property will be removed. This action cannot be undone.",
    confirm: "Confirm",

    members_title: "Members",
    members_desc: "Invite collaborators, manage roles, and control workspace access",
    local_notice: "Members are available in cloud workspaces. Move this workspace to AFFiNE Cloud to invite collaborators.",
    loading_summary: "Loading workspace members...",
    connect_summary: "Connect to manage workspace members.",
    seats: "{count} of {limit} seats",
    member_count: "{count} members",
    invite_members: "Invite members",
    invite: "Invite",
    link_ttl: ["1 day", "3 days", "1 week", "1 month"],
    copy_link: "Copy link",
    copied: "Copied",
    revoke_link: "Revoke link",
    create_invite_link: "Create invite link",
    invited: "Invited",
    filter_members: "Filter members by name or email",
    loading_members: "Loading members...",
    no_members: "No members found.",
    load_more: "Load more",
    member: "Member",
    roles: ["Owner", "Admin", "Collaborator", "External"],
    statuses: [
        "Pending",
        "Under review",
        "Needs seat",
        "Needs seat & review",
        "Allocating seat",
    ],
    approve: "Approve",
    make_admin: "Make admin",
    demote: "Demote",
    transfer: "Transfer",
    remove: "Remove",
    transfer_title: "Transfer workspace ownership",
    transfer_desc: "Make {name} the owner of this workspace? Your role will change to Admin.",
    confirm_transfer: "Confirm transfer",
    remove_title: "Remove member",
    remove_desc: "Remove {name} from this workspace? They will lose access immediately.",
    confirm_remove: "Confirm remove",
    cancel: "Cancel",
    wait_until_synced: "Wait until synced",
    save_copy_and_leave: "Save local copy & leave",
    discard_and_leave: "Discard unsynced changes & leave",
    unsynced_title: "Unsynced local edits",
    waiting_for_sync: "Waiting for {count} local changes to sync...",
    unsynced_desc: "{count} local changes have not synced yet. Choose how to proceed before leaving.",
};

/// Return the workspace page copy for `language_code` (falling back to English).
pub(in crate::settings_modal) fn workspace_strings(
    language_code: &str,
) -> &'static WorkspaceStrings {
    static TABLES: LocaleCache<WorkspaceStrings> = LocaleCache::new();
    TABLES.get(
        Locale::parse(language_code),
        &EN,
        workspace_strings_pool,
        WorkspaceStrings::decode,
    )
}

fn workspace_strings_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => a::ZH_HANS,
        Locale::ZhHant => a::ZH_HANT,
        Locale::Ja => a::JA,
        Locale::Ko => a::KO,
        Locale::De => a::DE,
        Locale::Fr => a::FR,
        Locale::Es => a::ES,
        Locale::PtBr => a::PT_BR,
        Locale::Ru => b::RU,
        Locale::Pl => b::PL,
        Locale::Uk => b::UK,
        Locale::It => b::IT,
        Locale::Ca => b::CA,
        Locale::Da => b::DA,
        Locale::NbNo => b::NB_NO,
        Locale::SvSe => c::SV_SE,
        Locale::Ar => c::AR,
        Locale::Fa => c::FA,
        Locale::Tr => c::TR,
        Locale::Hi => c::HI,
        Locale::Kk => c::KK,
        Locale::Ur => c::UR,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{assert_pools, locale_code};

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            WorkspaceStrings::named_texts,
            workspace_strings_pool,
            WorkspaceStrings::decode,
            |locale| workspace_strings(locale_code(locale)),
            &[],
        );
    }

    #[test]
    fn every_locale_translates_the_workspace_pages_and_keeps_their_placeholders() {
        let locales = [
            "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk", "it",
            "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
        ];
        for code in locales {
            let t = workspace_strings(code);
            assert!(!std::ptr::eq(t, &EN), "{code} falls back to English");
            for (copy, en) in [
                (t.add_property, EN.add_property),
                (t.delete_property, EN.delete_property),
                (t.members_title, EN.members_title),
                (t.local_notice, EN.local_notice),
            ] {
                assert_ne!(copy, en, "{code} keeps English copy");
            }
            for (copy, en, markers) in [
                (
                    t.delete_property_desc,
                    EN.delete_property_desc,
                    &["{name}"][..],
                ),
                (t.seats, EN.seats, &["{count}", "{limit}"][..]),
                (t.member_count, EN.member_count, &["{count}"][..]),
                (t.transfer_desc, EN.transfer_desc, &["{name}"][..]),
                (t.remove_desc, EN.remove_desc, &["{name}"][..]),
                (t.waiting_for_sync, EN.waiting_for_sync, &["{count}"][..]),
                (t.unsynced_desc, EN.unsynced_desc, &["{count}"][..]),
            ] {
                for marker in markers {
                    assert!(en.contains(marker));
                    assert!(copy.contains(marker), "{code} drops {marker} in {copy:?}");
                }
            }
            for text in t.property_kinds.iter().chain(&t.visibility).chain(&t.roles) {
                assert!(!text.trim().is_empty(), "{code} has empty copy");
            }
        }
    }
}
