//! Localized copy of the billing pages: the read-only account `Billing` page and workspace
//! `Billing` page, and the workspace `License` page with its license changes.
//!
//! A template marks each value that the page puts in with `{date}`, `{n}`, `{start}`, `{end}`,
//! or `{total}`.

mod cjk;
mod european;

use crate::i18n::Locale;

/// Localized strings of the billing pages for one display language.
#[derive(Clone, Copy)]
pub(crate) struct BillingStrings {
    pub nav_billing: &'static str,
    pub nav_license: &'static str,
    pub account_desc: &'static str,
    pub workspace_desc: &'static str,
    pub license_desc: &'static str,

    pub information: &'static str,
    pub history: &'static str,
    pub current_plan: &'static str,
    pub free_plan: &'static str,
    pub no_workspace_plan: &'static str,
    pub loading: &'static str,
    pub retry: &'static str,

    pub plan_free: &'static str,
    pub plan_pro: &'static str,
    pub plan_team: &'static str,
    pub plan_selfhosted_team: &'static str,

    pub monthly: &'static str,
    pub yearly: &'static str,
    pub lifetime: &'static str,
    pub other_period: &'static str,

    pub status_active: &'static str,
    pub status_trialing: &'static str,
    pub status_past_due: &'static str,
    pub status_incomplete: &'static str,
    pub status_incomplete_expired: &'static str,
    pub status_paused: &'static str,
    pub status_canceled: &'static str,
    pub status_unpaid: &'static str,
    pub status_other: &'static str,

    pub provider_stripe: &'static str,
    pub provider_app_store: &'static str,
    pub provider_play_store: &'static str,
    pub provider_other: &'static str,

    pub started: &'static str,
    pub renews: &'static str,
    pub ends: &'static str,
    pub canceled: &'static str,

    pub invoice_paid: &'static str,
    pub invoice_open: &'static str,
    pub invoice_void: &'static str,
    pub invoice_uncollectible: &'static str,
    pub invoice_draft: &'static str,
    pub invoice_other: &'static str,
    pub payment_failed: &'static str,
    pub view_invoice: &'static str,
    pub no_invoices: &'static str,
    pub page_range: &'static str,
    pub previous: &'static str,
    pub next: &'static str,

    pub license_section: &'static str,
    pub seats: &'static str,
    pub seats_value: &'static str,
    pub one_time: &'static str,
    pub recurring: &'static str,
    pub other_license: &'static str,
    pub billing_period: &'static str,
    pub installed: &'static str,
    pub validated: &'static str,
    pub expires: &'static str,
    pub never_expires: &'static str,
    pub no_license: &'static str,
    pub no_license_desc: &'static str,

    pub license_activate_title: &'static str,
    pub license_activate_desc: &'static str,
    pub license_activate: &'static str,
    pub license_upload_title: &'static str,
    pub license_upload_desc: &'static str,
    pub license_replace_title: &'static str,
    pub license_replace_desc: &'static str,
    pub license_upload: &'static str,
    pub license_deactivate: &'static str,
    pub license_deactivate_title: &'static str,
    pub license_deactivate_one_time: &'static str,
    pub license_deactivate_recurring: &'static str,
    pub license_activated: &'static str,
    pub license_installed: &'static str,
    pub license_deactivated: &'static str,
    pub license_empty_key: &'static str,
    pub license_empty_file: &'static str,
    pub license_file_too_large: &'static str,
    pub license_unreadable: &'static str,
    pub license_already_active: &'static str,
    pub license_expired: &'static str,
    pub license_invalid: &'static str,
    pub license_not_found: &'static str,
    pub license_permission: &'static str,
    pub license_network: &'static str,
    pub license_failed: &'static str,
}

pub(crate) const EN: BillingStrings = BillingStrings {
    nav_billing: "Billing",
    nav_license: "License",
    account_desc: "Manage your billing information and invoices",
    workspace_desc: "Manage the subscription and invoices of this team workspace",
    license_desc: "Manage the license of this self-hosted team workspace",

    information: "Billing information",
    history: "Billing history",
    current_plan: "Current plan",
    free_plan: "You are on the Free plan.",
    no_workspace_plan: "This workspace has no active subscription.",
    loading: "Loading…",
    retry: "Retry",

    plan_free: "Free",
    plan_pro: "Pro",
    plan_team: "Team",
    plan_selfhosted_team: "Self-hosted Team",

    monthly: "Monthly",
    yearly: "Yearly",
    lifetime: "Lifetime",
    other_period: "Other billing period",

    status_active: "Active",
    status_trialing: "Trial",
    status_past_due: "Past due",
    status_incomplete: "Incomplete",
    status_incomplete_expired: "Expired",
    status_paused: "Paused",
    status_canceled: "Canceled",
    status_unpaid: "Unpaid",
    status_other: "Unknown status",

    provider_stripe: "Billed through Stripe",
    provider_app_store: "Billed through the App Store",
    provider_play_store: "Billed through Google Play",
    provider_other: "Billed through another provider",

    started: "Started on {date}",
    renews: "Renews on {date}",
    ends: "Ends on {date}",
    canceled: "Canceled on {date}",

    invoice_paid: "Paid",
    invoice_open: "Open",
    invoice_void: "Void",
    invoice_uncollectible: "Uncollectible",
    invoice_draft: "Draft",
    invoice_other: "Unknown status",
    payment_failed: "Payment failed",
    view_invoice: "View invoice",
    no_invoices: "There are no invoices to show.",
    page_range: "{start}–{end} of {total}",
    previous: "Previous",
    next: "Next",

    license_section: "Self-hosted Team license",
    seats: "Seats",
    seats_value: "{n} seats",
    one_time: "One-time purchase",
    recurring: "Subscription",
    other_license: "Other license",
    billing_period: "Billing period",
    installed: "Installed",
    validated: "Last validated",
    expires: "Expires",
    never_expires: "Does not expire",
    no_license: "No license is active in this workspace.",
    no_license_desc: "The team features of this self-hosted workspace need an active license.",

    license_activate_title: "Activate license",
    license_activate_desc: "Enter a license key to activate this self-hosted workspace.",
    license_activate: "Activate",
    license_upload_title: "Upload license file",
    license_upload_desc: "Upload a license file and verify the license information.",
    license_replace_title: "Replace your license file",
    license_replace_desc: "Replace the existing license file with a new, updated version.",
    license_upload: "Upload",
    license_deactivate: "Deactivate",
    license_deactivate_title: "Confirm deactivation?",
    license_deactivate_one_time: "After deactivation, you need to upload a new license to keep using the team features.",
    license_deactivate_recurring: "This makes the workspace read-only. Your key stays usable elsewhere. Deactivation does not cancel your Team plan.",
    license_activated: "License activated successfully.",
    license_installed: "License applied successfully.",
    license_deactivated: "License deactivated successfully.",
    license_empty_key: "Enter a license key.",
    license_empty_file: "The license file is empty.",
    license_file_too_large: "The license file is larger than 1 MB.",
    license_unreadable: "Cannot read the license file.",
    license_already_active: "This workspace already has a license.",
    license_expired: "This license has expired.",
    license_invalid: "This license is not valid.",
    license_not_found: "No license is installed for this workspace.",
    license_permission: "You do not have permission to change the license of this workspace.",
    license_network: "Cannot reach the server. Check your connection and try again.",
    license_failed: "The server could not change the license. Try again.",
};

/// Return the billing copy for `language_code`, falling back to English.
pub(crate) fn billing_strings(language_code: &str) -> &'static BillingStrings {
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
    fn billing_copy_has_no_html_entities_and_every_translation_is_localized() {
        let sources = [
            ("mod.rs", include_str!("mod.rs")),
            ("cjk.rs", include_str!("cjk.rs")),
            ("european.rs", include_str!("european.rs")),
        ];
        // Built at run time, so that this test does not find its own patterns.
        let entities = ["#", "amp;", "lt;", "gt;", "quot;", "apos;"].map(|tail| format!("&{tail}"));
        for (file, source) in sources {
            for entity in &entities {
                assert!(!source.contains(entity.as_str()), "{entity} in {file}");
            }
        }
        for code in ["zh-Hans", "zh-Hant", "ja", "ko", "fr", "de", "es", "pt-BR"] {
            let b = billing_strings(code);
            assert!(!std::ptr::eq(b, &EN), "{code} falls back to English");
            for (copy, en) in [
                (b.account_desc, EN.account_desc),
                (b.history, EN.history),
                (b.free_plan, EN.free_plan),
                (b.no_invoices, EN.no_invoices),
                (b.view_invoice, EN.view_invoice),
                (b.no_license, EN.no_license),
                (b.never_expires, EN.never_expires),
                (b.license_activate_desc, EN.license_activate_desc),
                (
                    b.license_deactivate_one_time,
                    EN.license_deactivate_one_time,
                ),
                (
                    b.license_deactivate_recurring,
                    EN.license_deactivate_recurring,
                ),
                (b.license_file_too_large, EN.license_file_too_large),
                (b.license_permission, EN.license_permission),
                (b.license_network, EN.license_network),
            ] {
                assert_ne!(copy, en, "untranslated copy for {code}");
            }
            for (copy, holes) in [
                (b.started, &["{date}"][..]),
                (b.renews, &["{date}"]),
                (b.ends, &["{date}"]),
                (b.canceled, &["{date}"]),
                (b.seats_value, &["{n}"]),
                (b.page_range, &["{start}", "{end}", "{total}"]),
            ] {
                for hole in holes {
                    assert!(copy.contains(hole), "{hole} missing in {code}");
                }
            }
        }
    }
}
