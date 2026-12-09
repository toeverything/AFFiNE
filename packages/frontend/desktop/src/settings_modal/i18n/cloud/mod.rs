//! Localized copy of the cloud settings pages: notification mails, the account profile and
//! security rows, account deletion, and the workspace storage, sharing, and role rows.

pub(super) mod cjk;
pub(super) mod european;

use crate::i18n::{Locale, LocaleCache, compact_pool, compact_strings};

compact_strings! {
    /// Localized strings of the cloud settings pages for one display language.
    #[derive(Clone, Copy)]
    pub(crate) struct CloudStrings {
        pub nav_notifications: str,
        pub notifications_desc: str,
        pub email_section: str,
        pub mention: str,
        pub mention_desc: str,
        pub invites: str,
        pub invites_desc: str,
        pub comments: str,
        pub comments_desc: str,
        pub retry: str,
        pub confirm: str,
        pub leave: str,
        pub members: str,
        pub loading: str,
        pub profile: str,
        pub profile_desc: str,
        pub display_name: str,
        pub name_placeholder: str,
        pub save: str,
        pub replace_photo: str,
        pub remove_photo: str,
        pub email: str,
        pub change_email: str,
        pub verify_email: str,
        pub password: str,
        pub password_desc: str,
        pub change_password: str,
        pub set_password: str,
        pub email_link_sent: str,
        pub reset_password_sent: str,
        pub set_password_sent: str,
        pub mail_failed: str,
        pub delete_from_server: str,
        pub delete_desc: str,
        pub team_warning_title: str,
        pub team_warning_desc: str,
        pub delete_title: str,
        pub delete_confirm_server: str,
        pub delete_confirm_warning: str,
        pub delete_placeholder: str,
        pub delete_button: str,
        pub deleted_title: str,
        pub deleted_server: str,
        pub deleted_local: str,
        pub sharing_section: str,
        pub url_preview: str,
        pub url_preview_desc: str,
        pub workspace_sharing: str,
        pub workspace_sharing_desc: str,
        pub workspace_storage: str,
        pub space_used: str,
        pub version_history: str,
        pub leave_workspace: str,
        pub leave_workspace_desc: str,
        pub reset_sync: str,
        pub reset_sync_desc: str,
        pub enable_cloud_desc: str,
        pub notifications_sign_in: str,
        pub name_required: str,
        pub saved: str,
        pub avatar_not_image: str,
        pub avatar_empty: str,
        pub avatar_too_large: str,
        pub avatar_unreadable: str,
        pub days: str,
        pub checking_role: str,
        pub checking_role_desc: str,
        pub role_failed: str,
        pub leave_title: str,
        pub err_busy: str,
        pub err_network: str,
        pub err_rate_limited: str,
        pub err_session: str,
        pub err_permission: str,
        pub err_unexpected: str,
    }
}

impl CloudStrings {
    /// `delete_from_server` and `delete_confirm_server` with the server name.
    pub(crate) fn with_server(template: &str, server: &str) -> String {
        template.replace("{server}", server)
    }

    pub(crate) fn days(&self, days: u64) -> String {
        self.days.replace("{n}", &days.to_string())
    }
}

pub(crate) const EN: CloudStrings = CloudStrings {
    nav_notifications: "Notifications",
    notifications_desc: "Choose the types of updates you want to receive and where to get them.",
    email_section: "Email notifications",
    mention: "Mention",
    mention_desc: "You will be notified through email when other members of the workspace @ you.",
    invites: "Invites",
    invites_desc: "Invitation related messages will be sent through emails.",
    comments: "Comments",
    comments_desc: "You will be notified through email when other members of the workspace comment on your docs.",
    retry: "Retry",
    confirm: "Confirm",
    leave: "Leave",
    members: "Members",
    loading: "Loading",
    profile: "My profile",
    profile_desc: "Your account profile will be displayed to everyone.",
    display_name: "Display name",
    name_placeholder: "Input account name",
    save: "Save",
    replace_photo: "Click to replace photo",
    remove_photo: "Remove photo",
    email: "Email",
    change_email: "Change email",
    verify_email: "Verify email",
    password: "Password",
    password_desc: "Set a password to sign in to your account",
    change_password: "Change password",
    set_password: "Set password",
    email_link_sent: "Verification link has been sent.",
    reset_password_sent: "Reset password link has been sent.",
    set_password_sent: "Set password link has been sent.",
    mail_failed: "The verification link failed to be sent, please try again later.",
    delete_from_server: "Delete your account from {server}",
    delete_desc: "Once deleted, your account will no longer be accessible, and all data in your personal space on the server will be permanently deleted.",
    team_warning_title: "Cannot delete account",
    team_warning_desc: "You’re the owner of a team workspace. To delete your account, please delete the workspace or transfer ownership first.",
    delete_title: "Delete your account?",
    delete_confirm_server: "Are you sure you want to delete your account from {server}?",
    delete_confirm_warning: "Your account will be inaccessible, and your personal space on the server will be permanently deleted. You can remove local data by uninstalling the app or clearing your browser storage. This action is irreversible.",
    delete_placeholder: "Please type your email to confirm",
    delete_button: "Delete",
    deleted_title: "Account deleted",
    deleted_server: "Your account and server-side data have been deleted.",
    deleted_local: "Local data can be deleted by uninstalling app and clearing browser data.",
    sharing_section: "Sharing",
    url_preview: "Always enable url preview",
    url_preview_desc: "Allow URL unfurling by Slack & other social apps, even if a doc is only accessible by workspace members.",
    workspace_sharing: "Allow workspace page sharing",
    workspace_sharing_desc: "Control whether pages in this workspace can be shared publicly. Turn off to block new shares and external access for existing shares.",
    workspace_storage: "Workspace storage",
    space_used: "Space used",
    version_history: "Version history",
    leave_workspace: "Leave workspace",
    leave_workspace_desc: "After you leave, you will not be able to access content within this workspace.",
    reset_sync: "Reset sync",
    reset_sync_desc: "This operation may fix some synchronization issues.",
    enable_cloud_desc: "AFFiNE Sync keeps your workspace backed up, available across devices, and ready for collaboration and publishing.",
    notifications_sign_in: "Sign in to AFFiNE Cloud to manage email notifications.",
    name_required: "Enter a display name.",
    saved: "Saved",
    avatar_not_image: "Choose a GIF, JPEG, PNG, WebP, or SVG image.",
    avatar_empty: "The image file is empty.",
    avatar_too_large: "Choose an image of 5 MB or less.",
    avatar_unreadable: "Could not read the image file.",
    days: "{n} days",
    checking_role: "Checking workspace role…",
    checking_role_desc: "Loading workspace permissions…",
    role_failed: "Could not check your role in this workspace.",
    leave_title: "Leave workspace?",
    err_busy: "Another account action is in progress. Try again in a moment.",
    err_network: "Network temporarily unavailable. Please try again.",
    err_rate_limited: "Too many requests. Please wait a moment and try again.",
    err_session: "Your session has expired. Please sign in again.",
    err_permission: "You do not have permission to perform this action.",
    err_unexpected: "The server returned an unexpected response. Please try again.",
};

/// Return the copy table of `locale`, falling back to English.
pub(super) fn strings(locale: Locale) -> &'static CloudStrings {
    static TABLES: LocaleCache<CloudStrings> = LocaleCache::new();
    TABLES.get(locale, &EN, pool, CloudStrings::decode)
}

fn pool(locale: Locale) -> Option<&'static str> {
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
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            CloudStrings::named_texts,
            pool,
            CloudStrings::decode,
            strings,
            &[],
        );
    }
}
