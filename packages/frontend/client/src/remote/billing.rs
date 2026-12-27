//! Read-only billing, subscription, invoice, and self-hosted license ports.

use affine_store::{AccountScope, CanonicalOrigin};

use super::{RemoteFuture, ServerCapabilities};

/// Maximum number of invoices requested in one page.
pub const MAX_BILLING_INVOICE_PAGE_SIZE: u32 = 100;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CloudPlan {
    Free,
    Pro,
    Team,
    SelfHostedTeam,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum BillingInterval {
    Month,
    Year,
    Lifetime,
    Other(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BillingProvider {
    Stripe,
    AppStore,
    PlayStore,
    Other(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubscriptionStatus {
    Active,
    Trialing,
    PastDue,
    Incomplete,
    IncompleteExpired,
    Paused,
    Canceled,
    Unpaid,
    Other(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InvoiceStatus {
    Paid,
    Open,
    Void,
    Uncollectible,
    Draft,
    Other(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LicenseVariant {
    Onetime,
    Other(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LicenseActivationMode {
    Online,
    Offline,
    Embedded,
    Other(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LicenseScopeKind {
    Workspace,
    Instance,
    Other(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanPrice {
    pub plan: CloudPlan,
    pub currency: String,
    pub monthly_cents: Option<u64>,
    pub yearly_cents: Option<u64>,
    pub lifetime_cents: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionInfo {
    pub plan: CloudPlan,
    pub interval: BillingInterval,
    pub status: SubscriptionStatus,
    pub start_ms: i64,
    pub end_ms: Option<i64>,
    pub next_bill_ms: Option<i64>,
    pub canceled_ms: Option<i64>,
    pub provider: Option<BillingProvider>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvoiceInfo {
    /// Synthetic per-page rendering key built from invoice fields and the page offset.
    /// Not a stable cross-page identifier.
    pub id: String,
    pub amount_cents: i64,
    pub currency: String,
    pub status: InvoiceStatus,
    pub created_at_ms: i64,
    pub link: Option<String>,
    pub last_payment_error: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InvoicePage {
    pub total_count: u32,
    pub items: Vec<InvoiceInfo>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AccountBilling {
    pub subscriptions: Vec<SubscriptionInfo>,
    pub invoices: InvoicePage,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkspaceBilling {
    pub is_team: bool,
    pub subscription: Option<SubscriptionInfo>,
    pub invoices: InvoicePage,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceLicense {
    pub quantity: u32,
    pub interval: BillingInterval,
    pub installed_at_ms: i64,
    pub validated_at_ms: i64,
    pub expired_at_ms: Option<i64>,
    pub variant: Option<LicenseVariant>,
    pub activation_mode: Option<LicenseActivationMode>,
    pub scope: Option<LicenseScopeKind>,
    pub organization: Option<String>,
    pub read_only: bool,
}

fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|value| value != 0)
}

fn is_valid_host(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Accept only external `https://` URLs with a valid host, optional non-zero `u16` port,
/// and no whitespace, control characters, or userinfo.
pub fn sanitize_https_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() <= 8
        || trimmed
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }
    let prefix = trimmed.get(..8)?;
    if !prefix.eq_ignore_ascii_case("https://") {
        return None;
    }
    let rest = &trimmed[8..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return None;
    }
    let host_ok = if let Some(after_open) = authority.strip_prefix('[') {
        let (addr, tail) = after_open.split_once(']')?;
        if addr.is_empty() || addr.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        if let Some(port) = tail.strip_prefix(':') {
            is_valid_port(port)
        } else {
            tail.is_empty()
        }
    } else if let Some((host, port)) = authority.split_once(':') {
        is_valid_host(host) && is_valid_port(port)
    } else {
        is_valid_host(authority)
    };
    if !host_ok {
        return None;
    }
    Some(format!("https://{rest}"))
}

pub trait BillingPort {
    fn server_capabilities<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
    ) -> RemoteFuture<'a, ServerCapabilities>;

    fn plan_prices<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
    ) -> RemoteFuture<'a, Vec<PlanPrice>>;

    fn account_billing<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        skip: u32,
        take: u32,
    ) -> RemoteFuture<'a, AccountBilling>;

    fn customer_portal_url<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, String>;

    fn workspace_billing<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        skip: u32,
        take: u32,
    ) -> RemoteFuture<'a, WorkspaceBilling>;

    fn workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Option<WorkspaceLicense>>;

    fn selfhost_customer_portal_url<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_https_url_accepts_only_clean_https_urls() {
        let cases = [
            (
                "https://billing.stripe.com/p/session_123?a=1",
                Some("https://billing.stripe.com/p/session_123?a=1"),
            ),
            (
                "  HTTPS://invoice.stripe.com/i/acct_1/test  ",
                Some("https://invoice.stripe.com/i/acct_1/test"),
            ),
            (
                "https://billing.stripe.com:443/p/session_123",
                Some("https://billing.stripe.com:443/p/session_123"),
            ),
            (
                "https://billing.stripe.com:65535/p/session_123",
                Some("https://billing.stripe.com:65535/p/session_123"),
            ),
            (
                "https://192.0.2.1:8443/portal",
                Some("https://192.0.2.1:8443/portal"),
            ),
            ("https://127.0.0.1/portal", Some("https://127.0.0.1/portal")),
            ("https://[::1]/portal", Some("https://[::1]/portal")),
            (
                "https://[::1]:8443/portal",
                Some("https://[::1]:8443/portal"),
            ),
            ("http://billing.stripe.com/p/123", None),
            ("javascript:alert(1)", None),
            ("data:text/html,<script>alert(1)</script>", None),
            ("file:///etc/passwd", None),
            ("https://", None),
            ("https:///path", None),
            ("https://./path", None),
            ("https://../path", None),
            ("https://.example.com/path", None),
            ("https://a..b.com/path", None),
            ("https://-bad.example.com/path", None),
            ("https://bad-.example.com/path", None),
            ("https://host;evil.com/path", None),
            ("https://host,evil.com/path", None),
            ("https://host[0]/path", None),
            ("https://host]0/path", None),
            ("https://host%20name/path", None),
            ("https://host<tag>/path", None),
            ("https://:443/path", None),
            ("https://host:0/path", None),
            ("https://host:65536/path", None),
            ("https://host:99999/path", None),
            ("https://host:abc/path", None),
            ("https://host:/path", None),
            ("https://host:443:80/path", None),
            ("https://[::1]:0/path", None),
            ("https://[::1]:99999/path", None),
            ("https://[::1]:abc/path", None),
            ("https://[::1]:/path", None),
            ("https://[::1]evil/path", None),
            ("https://[]/path", None),
            ("https://user@billing.stripe.com/p", None),
            ("https://billing.stripe.com\\evil", None),
            ("https://billing.stripe.com/a b", None),
            ("https://billing.stripe.com/a\nb", None),
            ("", None),
        ];
        for (raw, expected) in cases {
            assert_eq!(sanitize_https_url(raw).as_deref(), expected, "{raw:?}");
        }
    }
}
