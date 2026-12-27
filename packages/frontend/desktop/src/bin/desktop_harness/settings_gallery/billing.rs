//! The billing server of the settings gallery: fixed subscriptions, invoices in several
//! currencies, and a self-hosted license.

use affine_client::remote::{
    AccountBilling, BillingInterval, BillingPort, BillingProvider, CloudPlan, InvoiceInfo,
    InvoicePage, InvoiceStatus, PlanPrice, RemoteError, RemoteFuture, ServerCapabilities,
    ServerDeployment, SubscriptionInfo, SubscriptionStatus, WorkspaceBilling, WorkspaceLicense,
};
use affine_store::{AccountScope, CanonicalOrigin};

/// A billing server with fixed subscriptions, invoices in several currencies, and a license.
#[derive(Clone, Copy)]
pub(super) struct GalleryBilling {
    pub(super) deployment: ServerDeployment,
    pub(super) subscribed: bool,
    pub(super) licensed: bool,
}

const GALLERY_DAY_MS: i64 = 86_400_000;
/// 2026-01-05 00:00 UTC.
const GALLERY_START_MS: i64 = 1_767_571_200_000;

/// `total` past invoices, newest first, from `skip`. Paid invoices have a link; one invoice
/// is open after a failed payment, and one is void.
fn gallery_invoices(total: u32, skip: u32, take: u32, currencies: &[&str]) -> InvoicePage {
    let items = (skip..total.min(skip.saturating_add(take)))
        .map(|n| {
            let currency = currencies[n as usize % currencies.len()];
            let (status, link, error) = match n {
                1 => (InvoiceStatus::Open, None, Some("card declined".to_owned())),
                5 => (InvoiceStatus::Void, None, None),
                _ => (
                    InvoiceStatus::Paid,
                    Some(format!("https://invoice.example.com/i/{n}")),
                    None,
                ),
            };
            let amount = match currency {
                "JPY" => 1_200,
                "KRW" => 9_900,
                _ => 789,
            };
            InvoiceInfo {
                id: format!("{n}:{currency}"),
                amount_cents: amount,
                currency: currency.to_owned(),
                status,
                created_at_ms: GALLERY_START_MS + 330 * GALLERY_DAY_MS
                    - i64::from(n) * 30 * GALLERY_DAY_MS,
                link,
                last_payment_error: error,
            }
        })
        .collect();
    InvoicePage {
        total_count: total,
        items,
    }
}

fn gallery_subscription(
    plan: CloudPlan,
    interval: BillingInterval,
    status: SubscriptionStatus,
) -> SubscriptionInfo {
    SubscriptionInfo {
        plan,
        interval,
        status,
        start_ms: GALLERY_START_MS,
        end_ms: None,
        next_bill_ms: Some(GALLERY_START_MS + 365 * GALLERY_DAY_MS),
        canceled_ms: None,
        provider: Some(BillingProvider::Stripe),
    }
}

impl BillingPort for GalleryBilling {
    fn server_capabilities<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
    ) -> RemoteFuture<'a, ServerCapabilities> {
        let caps = ServerCapabilities {
            deployment: self.deployment,
            has_payment: self.deployment == ServerDeployment::Cloud,
            has_selfhosted_oss: false,
            has_selfhosted_pro: self.deployment == ServerDeployment::Selfhosted,
        };
        Box::pin(async move { Ok(caps) })
    }

    fn plan_prices<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, Vec<PlanPrice>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn account_billing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        skip: u32,
        take: u32,
    ) -> RemoteFuture<'a, AccountBilling> {
        let billing = if self.subscribed {
            AccountBilling {
                subscriptions: vec![gallery_subscription(
                    CloudPlan::Pro,
                    BillingInterval::Year,
                    SubscriptionStatus::Active,
                )],
                invoices: gallery_invoices(
                    19,
                    skip,
                    take,
                    &["USD", "EUR", "JPY", "GBP", "CNY", "KRW", "CHF"],
                ),
            }
        } else {
            AccountBilling {
                subscriptions: Vec::new(),
                invoices: gallery_invoices(3, skip, take, &["USD"]),
            }
        };
        Box::pin(async move { Ok(billing) })
    }

    fn customer_portal_url<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, String> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }

    fn workspace_billing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        skip: u32,
        take: u32,
    ) -> RemoteFuture<'a, WorkspaceBilling> {
        let billing = WorkspaceBilling {
            is_team: true,
            subscription: Some(gallery_subscription(
                CloudPlan::Team,
                BillingInterval::Month,
                SubscriptionStatus::PastDue,
            )),
            invoices: gallery_invoices(4, skip, take, &["EUR"]),
        };
        Box::pin(async move { Ok(billing) })
    }

    fn workspace_license<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<WorkspaceLicense>> {
        let license = self.licensed.then(|| WorkspaceLicense {
            quantity: 25,
            interval: BillingInterval::Year,
            installed_at_ms: GALLERY_START_MS,
            validated_at_ms: GALLERY_START_MS + 335 * GALLERY_DAY_MS,
            expired_at_ms: Some(GALLERY_START_MS + 365 * GALLERY_DAY_MS),
            variant: None,
            activation_mode: None,
            scope: None,
            organization: None,
            read_only: false,
        });
        Box::pin(async move { Ok(license) })
    }

    fn selfhost_customer_portal_url<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
}
