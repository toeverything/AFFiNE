//! Text of the billing pages: amounts in their currency, days, and the localized names of
//! plans, periods, statuses, and providers. Server text that the client does not know shows as
//! a localized "unknown" name, never as the raw value.

use affine_client::remote::{
    BillingInterval, BillingProvider, CloudPlan, InvoiceStatus, LicenseVariant, SubscriptionStatus,
};
use blocksuite_editor::block_flow::civil_from_days;

use super::i18n::BillingStrings;

const DAY_MS: i64 = 86_400_000;

/// ISO 4217 currencies that have no minor unit.
const ZERO_DECIMAL: [&str; 16] = [
    "BIF", "CLP", "DJF", "GNF", "ISK", "JPY", "KMF", "KRW", "MGA", "PYG", "RWF", "UGX", "VND",
    "VUV", "XAF", "XOF",
];
/// ISO 4217 currencies with three minor digits.
const THREE_DECIMAL: [&str; 5] = ["BHD", "JOD", "KWD", "OMR", "TND"];

fn currency_symbol(code: &str) -> Option<&'static str> {
    Some(match code {
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "JPY" => "¥",
        "CNY" => "CN¥",
        "KRW" => "₩",
        "INR" => "₹",
        "HKD" => "HK$",
        "TWD" => "NT$",
        "CAD" => "CA$",
        "AUD" => "A$",
        _ => return None,
    })
}

/// `minor` units of `currency` as `$1,234.56`, `¥1,200`, or `CHF 12.50` for a code without
/// a symbol. A currency that is no ISO 4217 code shows the amount with two decimals only.
pub(super) fn format_amount(minor: i64, currency: &str) -> String {
    let code = currency.trim().to_ascii_uppercase();
    let valid = code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase());
    let decimals = if !valid {
        2
    } else if ZERO_DECIMAL.contains(&code.as_str()) {
        0
    } else if THREE_DECIMAL.contains(&code.as_str()) {
        3
    } else {
        2
    };
    let scale = 10u64.pow(decimals);
    let magnitude = minor.unsigned_abs();
    let whole = (magnitude / scale).to_string();
    let mut grouped = String::with_capacity(whole.len() + whole.len() / 3);
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if decimals > 0 {
        let fraction = magnitude % scale;
        grouped = format!("{grouped}.{fraction:0width$}", width = decimals as usize);
    }
    let sign = if minor < 0 { "-" } else { "" };
    match (valid, currency_symbol(&code)) {
        (true, Some(symbol)) => format!("{sign}{symbol}{grouped}"),
        (true, None) => format!("{sign}{code} {grouped}"),
        (false, _) => format!("{sign}{grouped}"),
    }
}

/// The UTC day of `ms` as `YYYY-MM-DD`.
pub(super) fn format_day(ms: i64) -> String {
    let (year, month, day) = civil_from_days(ms.div_euclid(DAY_MS));
    format!("{year:04}-{month:02}-{day:02}")
}

pub(super) fn plan_name(plan: CloudPlan, b: &BillingStrings) -> &'static str {
    match plan {
        CloudPlan::Free => b.plan_free,
        CloudPlan::Pro => b.plan_pro,
        CloudPlan::Team => b.plan_team,
        CloudPlan::SelfHostedTeam => b.plan_selfhosted_team,
    }
}

pub(super) fn interval_name(interval: &BillingInterval, b: &BillingStrings) -> &'static str {
    match interval {
        BillingInterval::Month => b.monthly,
        BillingInterval::Year => b.yearly,
        BillingInterval::Lifetime => b.lifetime,
        BillingInterval::Other(_) => b.other_period,
    }
}

/// How a status tag looks: calm, current, or a problem that needs attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Neutral,
    Good,
    Alert,
}

pub(super) fn status(status: &SubscriptionStatus, b: &BillingStrings) -> (&'static str, Tone) {
    match status {
        SubscriptionStatus::Active => (b.status_active, Tone::Good),
        SubscriptionStatus::Trialing => (b.status_trialing, Tone::Good),
        SubscriptionStatus::PastDue => (b.status_past_due, Tone::Alert),
        SubscriptionStatus::Incomplete => (b.status_incomplete, Tone::Alert),
        SubscriptionStatus::IncompleteExpired => (b.status_incomplete_expired, Tone::Alert),
        SubscriptionStatus::Paused => (b.status_paused, Tone::Neutral),
        SubscriptionStatus::Canceled => (b.status_canceled, Tone::Neutral),
        SubscriptionStatus::Unpaid => (b.status_unpaid, Tone::Alert),
        SubscriptionStatus::Other(_) => (b.status_other, Tone::Neutral),
    }
}

pub(super) fn provider_name(provider: &BillingProvider, b: &BillingStrings) -> &'static str {
    match provider {
        BillingProvider::Stripe => b.provider_stripe,
        BillingProvider::AppStore => b.provider_app_store,
        BillingProvider::PlayStore => b.provider_play_store,
        BillingProvider::Other(_) => b.provider_other,
    }
}

pub(super) fn invoice_status(status: &InvoiceStatus, b: &BillingStrings) -> &'static str {
    match status {
        InvoiceStatus::Paid => b.invoice_paid,
        InvoiceStatus::Open => b.invoice_open,
        InvoiceStatus::Void => b.invoice_void,
        InvoiceStatus::Uncollectible => b.invoice_uncollectible,
        InvoiceStatus::Draft => b.invoice_draft,
        InvoiceStatus::Other(_) => b.invoice_other,
    }
}

pub(super) fn license_variant(
    variant: Option<&LicenseVariant>,
    b: &BillingStrings,
) -> &'static str {
    match variant {
        Some(LicenseVariant::Onetime) => b.one_time,
        Some(LicenseVariant::Other(_)) => b.other_license,
        None => b.recurring,
    }
}

/// The external link of an invoice, only when it is a clean `https://` URL.
pub(super) fn invoice_link(link: Option<&str>) -> Option<String> {
    link.and_then(affine_client::remote::sanitize_https_url)
}

/// The first and last row numbers of page `page` of `total` rows, from 1, for the page range
/// text. An empty or overrun page gives `None`.
pub(super) fn page_rows(page: u32, rows: usize, total: u32, page_size: u32) -> Option<(u32, u32)> {
    let start = page.checked_mul(page_size)?.checked_add(1)?;
    let rows = u32::try_from(rows).ok().filter(|rows| *rows > 0)?;
    let end = (start - 1).saturating_add(rows).min(total);
    (start <= end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_modal::i18n::billing_strings;

    #[test]
    fn amounts_follow_the_minor_unit_and_symbol_of_their_currency() {
        for (minor, currency, expected) in [
            (1_200, "usd", "$12.00"),
            (123_456_789, "USD", "$1,234,567.89"),
            (5, "EUR", "€0.05"),
            (99_900, "GBP", "£999.00"),
            (1_200, "JPY", "¥1,200"),
            (15_000, "krw", "₩15,000"),
            (6_800, "CNY", "CN¥68.00"),
            (12_345, "KWD", "KWD 12.345"),
            (1_250, "CHF", "CHF 12.50"),
            (-1_250, "USD", "-$12.50"),
            (0, "JPY", "¥0"),
            (1_250, "$$", "12.50"),
            (1_250, "", "12.50"),
            (1_250, "dollars", "12.50"),
            (i64::MIN, "USD", "-$92,233,720,368,547,758.08"),
        ] {
            assert_eq!(
                format_amount(minor, currency),
                expected,
                "{minor} {currency}"
            );
        }
    }

    #[test]
    fn days_are_utc_calendar_days() {
        for (ms, expected) in [
            (0, "1970-01-01"),
            (1_796_688_000_000, "2026-12-08"),
            (1_796_774_399_999, "2026-12-08"),
            (-1, "1969-12-31"),
        ] {
            assert_eq!(format_day(ms), expected);
        }
    }

    #[test]
    fn unknown_server_values_show_localized_names_only() {
        let b = billing_strings("en");
        assert_eq!(
            interval_name(&BillingInterval::Other("<b>quarter</b>".into()), b),
            b.other_period
        );
        assert_eq!(
            status(&SubscriptionStatus::Other("weird".into()), b),
            (b.status_other, Tone::Neutral)
        );
        assert_eq!(
            provider_name(&BillingProvider::Other("x".into()), b),
            b.provider_other
        );
        assert_eq!(
            invoice_status(&InvoiceStatus::Other("x".into()), b),
            b.invoice_other
        );
        assert_eq!(
            license_variant(Some(&LicenseVariant::Other("x".into())), b),
            b.other_license
        );
        assert_eq!(license_variant(None, b), b.recurring);
    }

    #[test]
    fn invoice_links_open_only_clean_https_urls() {
        for (link, expected) in [
            (
                Some("https://invoice.stripe.com/i/acct/1"),
                Some("https://invoice.stripe.com/i/acct/1"),
            ),
            (Some("http://invoice.stripe.com/i/acct/1"), None),
            (Some("javascript:alert(1)"), None),
            (None, None),
        ] {
            assert_eq!(invoice_link(link).as_deref(), expected, "{link:?}");
        }
    }

    #[test]
    fn page_rows_count_from_one_and_stop_at_the_total() {
        for (page, rows, total, expected) in [
            (0, 8, 19, Some((1, 8))),
            (1, 8, 19, Some((9, 16))),
            (2, 3, 19, Some((17, 19))),
            (2, 8, 19, Some((17, 19))),
            (0, 0, 0, None),
            (5, 0, 19, None),
            (u32::MAX, 1, 19, None),
        ] {
            assert_eq!(
                page_rows(page, rows, total, 8),
                expected,
                "{page} {rows} {total}"
            );
        }
    }
}
