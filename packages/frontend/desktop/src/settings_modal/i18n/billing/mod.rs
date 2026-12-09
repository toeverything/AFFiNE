//! Localized copy of the billing pages: the read-only account `Billing` page and workspace
//! `Billing` page, and the workspace `License` page with its license changes.
//!
//! A template marks each value that the page puts in with `{date}`, `{n}`, `{start}`, `{end}`,
//! or `{total}`.

mod cjk;
mod european;

use crate::i18n::{Locale, LocaleCache, compact_pool, compact_strings};

compact_strings! {
    /// Localized strings of the billing pages for one display language.
    #[derive(Clone, Copy)]
    pub(crate) struct BillingStrings {
        pub nav_billing: str,
        pub nav_license: str,
        pub account_desc: str,
        pub workspace_desc: str,
        pub license_desc: str,

        pub information: str,
        pub history: str,
        pub current_plan: str,
        pub free_plan: str,
        pub no_workspace_plan: str,
        pub loading: str,
        pub retry: str,

        pub plan_free: str,
        pub plan_pro: str,
        pub plan_team: str,
        pub plan_selfhosted_team: str,

        pub monthly: str,
        pub yearly: str,
        pub lifetime: str,
        pub other_period: str,

        pub status_active: str,
        pub status_trialing: str,
        pub status_past_due: str,
        pub status_incomplete: str,
        pub status_incomplete_expired: str,
        pub status_paused: str,
        pub status_canceled: str,
        pub status_unpaid: str,
        pub status_other: str,

        pub provider_stripe: str,
        pub provider_app_store: str,
        pub provider_play_store: str,
        pub provider_other: str,

        pub started: str,
        pub renews: str,
        pub ends: str,
        pub canceled: str,

        pub invoice_paid: str,
        pub invoice_open: str,
        pub invoice_void: str,
        pub invoice_uncollectible: str,
        pub invoice_draft: str,
        pub invoice_other: str,
        pub payment_failed: str,
        pub view_invoice: str,
        pub no_invoices: str,
        pub page_range: str,
        pub previous: str,
        pub next: str,

        pub license_section: str,
        pub seats: str,
        pub seats_value: str,
        pub one_time: str,
        pub recurring: str,
        pub other_license: str,
        pub billing_period: str,
        pub installed: str,
        pub validated: str,
        pub expires: str,
        pub never_expires: str,
        pub no_license: str,
        pub no_license_desc: str,

        pub license_activate_title: str,
        pub license_activate_desc: str,
        pub license_activate: str,
        pub license_upload_title: str,
        pub license_upload_desc: str,
        pub license_replace_title: str,
        pub license_replace_desc: str,
        pub license_upload: str,
        pub license_deactivate: str,
        pub license_deactivate_title: str,
        pub license_deactivate_one_time: str,
        pub license_deactivate_recurring: str,
        pub license_activated: str,
        pub license_installed: str,
        pub license_deactivated: str,
        pub license_empty_key: str,
        pub license_empty_file: str,
        pub license_file_too_large: str,
        pub license_unreadable: str,
        pub license_already_active: str,
        pub license_expired: str,
        pub license_invalid: str,
        pub license_not_found: str,
        pub license_permission: str,
        pub license_network: str,
        pub license_failed: str,
    }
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
    static TABLES: LocaleCache<BillingStrings> = LocaleCache::new();
    TABLES.get(
        Locale::parse(language_code),
        &EN,
        billing_strings_pool,
        BillingStrings::decode,
    )
}

fn billing_strings_pool(locale: Locale) -> Option<&'static str> {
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
            BillingStrings::named_texts,
            billing_strings_pool,
            BillingStrings::decode,
            |locale| billing_strings(locale_code(locale)),
            &[],
        );
    }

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
