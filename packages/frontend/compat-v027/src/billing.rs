use affine_client::{
    admin::ServerLicense,
    remote::{
        AccountBilling, BillingInterval, BillingPort, BillingProvider, CloudPlan, InvoiceInfo,
        InvoicePage, InvoiceStatus, LicenseActivationMode, LicenseScopeKind, LicenseVariant,
        MAX_BILLING_INVOICE_PAGE_SIZE, PlanPrice, RemoteError, RemoteFuture, RemoteResult,
        ServerCapabilities, SubscriptionInfo, SubscriptionStatus, WorkspaceBilling,
        WorkspaceLicense, sanitize_https_url,
    },
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    api_client::GraphqlResponse,
    http::{
        CompatV027Adapter, RawHttpResponse, RawHttpTransport, check_status, decode_graphql,
        protocol, query,
    },
    members::parse_time_ms,
    probe_api::decode_server_capabilities,
};

const SERVER_CAPABILITIES: &str = "query serverCapabilities { serverConfig { features type } }";
const PLAN_PRICES: &str =
    "query prices { prices { plan currency amount yearlyAmount lifetimeAmount } }";
const ACCOUNT_BILLING: &str = "query getAccountBilling($take: Int!, $skip: Int!) { currentUser { id subscriptions { plan recurring status start end nextBillAt canceledAt provider iapStore } invoiceCount invoices(take: $take, skip: $skip) { status currency amount createdAt link lastPaymentError } } }";
const CREATE_CUSTOMER_PORTAL: &str = "mutation createCustomerPortal { createCustomerPortal }";
const WORKSPACE_BILLING: &str = "query getWorkspaceBilling($workspaceId: String!, $take: Int!, $skip: Int!) { workspace(id: $workspaceId) { team subscription { plan recurring status start end nextBillAt canceledAt provider iapStore } invoiceCount invoices(take: $take, skip: $skip) { status currency amount createdAt link lastPaymentError } } }";
const GET_LICENSE_V028: &str = "query getLicense($workspaceId: String!) { workspace(id: $workspaceId) { license { activationMode expiredAt installedAt organization quantity readOnly recurring scope validatedAt variant } } }";
const GET_LICENSE_V027: &str = "query getLicense($workspaceId: String!) { workspace(id: $workspaceId) { license { expiredAt installedAt quantity recurring validatedAt variant } } }";
const CREATE_SELFHOST_CUSTOMER_PORTAL: &str = "mutation createSelfhostCustomerPortal($workspaceId: String!) { createSelfhostWorkspaceCustomerPortal(workspaceId: $workspaceId) }";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WirePrice {
    plan: String,
    currency: String,
    amount: Option<i64>,
    yearly_amount: Option<i64>,
    lifetime_amount: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSubscription {
    plan: String,
    recurring: String,
    status: String,
    start: String,
    end: Option<String>,
    next_bill_at: Option<String>,
    canceled_at: Option<String>,
    provider: Option<String>,
    iap_store: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireInvoice {
    status: String,
    currency: String,
    amount: i64,
    created_at: String,
    link: Option<String>,
    last_payment_error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireLicense {
    expired_at: Option<String>,
    installed_at: String,
    quantity: i64,
    recurring: String,
    validated_at: String,
    variant: Option<String>,
    #[serde(default)]
    activation_mode: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    organization: Option<String>,
    #[serde(default)]
    read_only: bool,
}

pub(crate) fn is_missing_graphql_field(
    response: &RawHttpResponse,
    fields: &[&str],
    types: &[&str],
) -> bool {
    if !matches!(response.status, 200 | 400) {
        return false;
    }
    let Ok(envelope) = serde_json::from_slice::<GraphqlResponse<Value>>(&response.body) else {
        return false;
    };
    if envelope.errors.is_empty() {
        return false;
    }
    envelope.errors.iter().all(|error| {
        let lower = error.message.to_ascii_lowercase();
        let is_missing = lower.contains("cannot query field")
            || lower.contains("is not defined by type")
            || lower.contains("unknown field");
        if !is_missing {
            return false;
        }
        let words: Vec<&str> = error
            .message
            .split_whitespace()
            .map(|word| {
                word.trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '.' | ',' | '?'))
            })
            .collect();
        let Some(field_at) = words
            .iter()
            .position(|word| word.eq_ignore_ascii_case("field"))
        else {
            return false;
        };
        let named_field = words.get(field_at + 1).copied();
        let named_type = words[field_at..]
            .iter()
            .position(|word| word.eq_ignore_ascii_case("type"))
            .and_then(|at| words.get(field_at + at + 1).copied());
        named_field.is_some_and(|f| fields.contains(&f))
            && named_type.is_some_and(|t| types.contains(&t))
    })
}

/// Only plans in the public client allowlist are decoded; any other plan is silently skipped.
fn parse_cloud_plan(raw: &str) -> Option<CloudPlan> {
    match raw {
        "Free" => Some(CloudPlan::Free),
        "Pro" => Some(CloudPlan::Pro),
        "Team" => Some(CloudPlan::Team),
        "SelfHostedTeam" => Some(CloudPlan::SelfHostedTeam),
        _ => None,
    }
}

fn parse_interval(raw: &str) -> RemoteResult<BillingInterval> {
    match raw {
        "Monthly" => Ok(BillingInterval::Month),
        "Yearly" => Ok(BillingInterval::Year),
        "Lifetime" => Ok(BillingInterval::Lifetime),
        other if !other.trim().is_empty() => Ok(BillingInterval::Other(other.to_owned())),
        _ => Err(protocol("Invalid billing interval")),
    }
}

fn parse_provider(provider: Option<&str>, iap_store: Option<&str>) -> Option<BillingProvider> {
    match (
        provider.filter(|s| !s.is_empty()),
        iap_store.filter(|s| !s.is_empty()),
    ) {
        (Some("stripe"), _) => Some(BillingProvider::Stripe),
        (Some("revenuecat"), Some("app_store")) => Some(BillingProvider::AppStore),
        (Some("revenuecat"), Some("play_store")) => Some(BillingProvider::PlayStore),
        (Some("revenuecat"), Some(store)) => Some(BillingProvider::Other(store.to_owned())),
        (Some(other), _) => Some(BillingProvider::Other(other.to_owned())),
        (None, _) => None,
    }
}

fn parse_subscription_status(raw: &str) -> SubscriptionStatus {
    match raw {
        "Active" => SubscriptionStatus::Active,
        "Trialing" => SubscriptionStatus::Trialing,
        "PastDue" => SubscriptionStatus::PastDue,
        "Incomplete" => SubscriptionStatus::Incomplete,
        "IncompleteExpired" => SubscriptionStatus::IncompleteExpired,
        "Paused" => SubscriptionStatus::Paused,
        "Canceled" => SubscriptionStatus::Canceled,
        "Unpaid" => SubscriptionStatus::Unpaid,
        other => SubscriptionStatus::Other(other.to_owned()),
    }
}

fn parse_invoice_status(raw: &str) -> InvoiceStatus {
    match raw {
        "Paid" => InvoiceStatus::Paid,
        "Open" => InvoiceStatus::Open,
        "Void" => InvoiceStatus::Void,
        "Uncollectible" => InvoiceStatus::Uncollectible,
        "Draft" => InvoiceStatus::Draft,
        other => InvoiceStatus::Other(other.to_owned()),
    }
}

fn parse_license_variant(raw: &str) -> LicenseVariant {
    match raw {
        "Onetime" => LicenseVariant::Onetime,
        other => LicenseVariant::Other(other.to_owned()),
    }
}

fn parse_license_activation_mode(raw: &str) -> LicenseActivationMode {
    match raw {
        "Online" => LicenseActivationMode::Online,
        "Offline" => LicenseActivationMode::Offline,
        "Embedded" => LicenseActivationMode::Embedded,
        other => LicenseActivationMode::Other(other.to_owned()),
    }
}

fn parse_license_scope(raw: &str) -> LicenseScopeKind {
    match raw {
        "Workspace" => LicenseScopeKind::Workspace,
        "Instance" => LicenseScopeKind::Instance,
        other => LicenseScopeKind::Other(other.to_owned()),
    }
}

fn parse_price_cents(value: Option<i64>) -> RemoteResult<Option<u64>> {
    value
        .map(|amount| u64::try_from(amount).map_err(|_| protocol("Invalid plan price amount")))
        .transpose()
}

fn decode_subscription(wire: WireSubscription) -> RemoteResult<Option<SubscriptionInfo>> {
    let Some(plan) = parse_cloud_plan(&wire.plan) else {
        return Ok(None);
    };
    Ok(Some(SubscriptionInfo {
        plan,
        interval: parse_interval(&wire.recurring)?,
        status: parse_subscription_status(&wire.status),
        start_ms: parse_time_ms(&wire.start)?,
        end_ms: wire.end.as_deref().map(parse_time_ms).transpose()?,
        next_bill_ms: wire
            .next_bill_at
            .as_deref()
            .map(parse_time_ms)
            .transpose()?,
        canceled_ms: wire.canceled_at.as_deref().map(parse_time_ms).transpose()?,
        provider: parse_provider(wire.provider.as_deref(), wire.iap_store.as_deref()),
    }))
}

fn decode_invoices(
    skip: u32,
    total_count: i64,
    wire_invoices: Vec<WireInvoice>,
) -> RemoteResult<InvoicePage> {
    let total_count = u32::try_from(total_count).map_err(|_| protocol("Invalid invoice count"))?;
    let items = wire_invoices
        .into_iter()
        .enumerate()
        .map(|(idx, wire)| {
            let created_at_ms = parse_time_ms(&wire.created_at)?;
            let status = parse_invoice_status(&wire.status);
            let id = format!(
                "{created_at_ms}:{}:{}:{}:{}",
                wire.status,
                wire.amount,
                wire.currency,
                skip.saturating_add(idx as u32)
            );
            Ok(InvoiceInfo {
                id,
                amount_cents: wire.amount,
                currency: wire.currency,
                status,
                created_at_ms,
                link: wire.link.as_deref().and_then(sanitize_https_url),
                last_payment_error: wire.last_payment_error,
            })
        })
        .collect::<RemoteResult<Vec<_>>>()?;
    Ok(InvoicePage { total_count, items })
}

pub(crate) fn decode_license(wire: WireLicense) -> RemoteResult<WorkspaceLicense> {
    Ok(WorkspaceLicense {
        quantity: u32::try_from(wire.quantity)
            .map_err(|_| protocol("Invalid license seat quantity"))?,
        interval: parse_interval(&wire.recurring)?,
        installed_at_ms: parse_time_ms(&wire.installed_at)?,
        validated_at_ms: parse_time_ms(&wire.validated_at)?,
        expired_at_ms: wire.expired_at.as_deref().map(parse_time_ms).transpose()?,
        variant: wire.variant.as_deref().map(parse_license_variant),
        activation_mode: wire
            .activation_mode
            .as_deref()
            .map(parse_license_activation_mode),
        scope: wire.scope.as_deref().map(parse_license_scope),
        organization: wire.organization.filter(|s| !s.trim().is_empty()),
        read_only: wire.read_only,
    })
}

pub(crate) fn decode_server_license(wire: WireLicense) -> RemoteResult<ServerLicense> {
    let quantity =
        u32::try_from(wire.quantity).map_err(|_| protocol("Invalid license seat quantity"))?;
    Ok(ServerLicense {
        seat_limit: Some(quantity),
        expires_at_ms: wire.expired_at.as_deref().map(parse_time_ms).transpose()?,
        activation_mode: wire
            .activation_mode
            .as_deref()
            .map(parse_license_activation_mode),
        scope: wire.scope.as_deref().map(parse_license_scope),
        organization: wire.organization.filter(|s| !s.trim().is_empty()),
        read_only: wire.read_only,
    })
}

fn invoice_page_bounds(skip: u32, take: u32) -> RemoteResult<(i32, i32)> {
    let skip = i32::try_from(skip).map_err(|_| protocol("Invoice skip exceeds GraphQL Int"))?;
    let take = i32::try_from(take.clamp(1, MAX_BILLING_INVOICE_PAGE_SIZE))
        .map_err(|_| protocol("Invoice page size exceeds GraphQL Int"))?;
    Ok((skip, take))
}

impl<T: RawHttpTransport> BillingPort for CompatV027Adapter<T> {
    fn server_capabilities<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
    ) -> RemoteFuture<'a, ServerCapabilities> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                server_config: Config,
            }
            #[derive(Deserialize)]
            struct Config {
                #[serde(rename = "type")]
                kind: String,
                features: Vec<String>,
            }
            let request = query(
                &self.context(),
                "serverCapabilities",
                SERVER_CAPABILITIES,
                json!({}),
            )?;
            let data: Data = self.graphql(origin, request).await?;
            decode_server_capabilities(
                &data.server_config.kind,
                data.server_config.features.iter().map(String::as_str),
            )
        })
    }

    fn plan_prices<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
    ) -> RemoteFuture<'a, Vec<PlanPrice>> {
        Box::pin(async move {
            #[derive(Deserialize)]
            struct Data {
                prices: Vec<WirePrice>,
            }
            let request = query(&self.context(), "prices", PLAN_PRICES, json!({}))?;
            let data: Data = self.graphql(origin, request).await?;
            data.prices
                .into_iter()
                .filter_map(|wire| {
                    let plan = parse_cloud_plan(&wire.plan)?;
                    Some((|| {
                        Ok(PlanPrice {
                            plan,
                            currency: wire.currency,
                            monthly_cents: parse_price_cents(wire.amount)?,
                            yearly_cents: parse_price_cents(wire.yearly_amount)?,
                            lifetime_cents: parse_price_cents(wire.lifetime_amount)?,
                        })
                    })())
                })
                .collect()
        })
    }

    fn account_billing<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        skip: u32,
        take: u32,
    ) -> RemoteFuture<'a, AccountBilling> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                current_user: Option<User>,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct User {
                id: String,
                subscriptions: Vec<WireSubscription>,
                invoice_count: i64,
                invoices: Vec<WireInvoice>,
            }
            let (skip_i32, take_i32) = invoice_page_bounds(skip, take)?;
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "getAccountBilling",
                ACCOUNT_BILLING,
                json!({ "skip": skip_i32, "take": take_i32 }),
            )?;
            let data: Data = self.graphql(&scope.origin, request).await?;
            let user = data
                .current_user
                .filter(|user| user.id == scope.user_id)
                .ok_or(RemoteError::SessionExpired)?;
            let subscriptions = user
                .subscriptions
                .into_iter()
                .filter_map(|wire| decode_subscription(wire).transpose())
                .collect::<RemoteResult<Vec<_>>>()?;
            let invoices = decode_invoices(skip, user.invoice_count, user.invoices)?;
            Ok(AccountBilling {
                subscriptions,
                invoices,
            })
        })
    }

    fn customer_portal_url<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, String> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                create_customer_portal: String,
            }
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "createCustomerPortal",
                CREATE_CUSTOMER_PORTAL,
                json!({}),
            )?;
            let data: Data = self.graphql(&scope.origin, request).await?;
            sanitize_https_url(&data.create_customer_portal)
                .ok_or_else(|| protocol("Customer portal URL must use https://"))
        })
    }

    fn workspace_billing<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        skip: u32,
        take: u32,
    ) -> RemoteFuture<'a, WorkspaceBilling> {
        Box::pin(async move {
            #[derive(Deserialize)]
            struct Data {
                workspace: Option<Workspace>,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Workspace {
                team: bool,
                subscription: Option<WireSubscription>,
                invoice_count: i64,
                invoices: Vec<WireInvoice>,
            }
            let (skip_i32, take_i32) = invoice_page_bounds(skip, take)?;
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "getWorkspaceBilling",
                WORKSPACE_BILLING,
                json!({ "workspaceId": workspace_id, "skip": skip_i32, "take": take_i32 }),
            )?;
            let data: Data = self.graphql(&scope.origin, request).await?;
            let ws = data.workspace.ok_or(RemoteError::PermissionRevoked)?;
            let subscription = ws
                .subscription
                .map(decode_subscription)
                .transpose()?
                .flatten();
            let invoices = decode_invoices(skip, ws.invoice_count, ws.invoices)?;
            Ok(WorkspaceBilling {
                is_team: ws.team,
                subscription,
                invoices,
            })
        })
    }

    fn workspace_license<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Option<WorkspaceLicense>> {
        Box::pin(async move {
            #[derive(Deserialize)]
            struct Data {
                workspace: Option<Workspace>,
            }
            #[derive(Deserialize)]
            struct Workspace {
                license: Option<WireLicense>,
            }
            let ctx = self.scoped_context(scope)?;
            let variables = json!({ "workspaceId": workspace_id });
            let request = query(&ctx, "getLicense", GET_LICENSE_V028, variables.clone())?;
            let response = self.send(&scope.origin, request).await?;
            let response = if is_missing_graphql_field(
                &response,
                &["activationMode", "scope", "organization", "readOnly"],
                &["License"],
            ) {
                let fallback = query(&ctx, "getLicense", GET_LICENSE_V027, variables)?;
                self.send(&scope.origin, fallback).await?
            } else {
                response
            };
            check_status(&response, self.now_ms)?;
            let data: Data = decode_graphql(&response, self.now_ms)?;
            let ws = data.workspace.ok_or(RemoteError::PermissionRevoked)?;
            ws.license.map(decode_license).transpose()
        })
    }

    fn selfhost_customer_portal_url<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                create_selfhost_workspace_customer_portal: String,
            }
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "createSelfhostCustomerPortal",
                CREATE_SELFHOST_CUSTOMER_PORTAL,
                json!({ "workspaceId": workspace_id }),
            )?;
            let data: Data = self.graphql(&scope.origin, request).await?;
            sanitize_https_url(&data.create_selfhost_workspace_customer_portal)
                .ok_or_else(|| protocol("Self-host customer portal URL must use https://"))
        })
    }
}
