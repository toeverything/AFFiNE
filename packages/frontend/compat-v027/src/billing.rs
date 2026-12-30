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
use serde_json::{Map, Value, json};

use crate::{
    http::{
        CompatV027Adapter, RawHttpResponse, RawHttpTransport, check_status,
        decode_graphql_envelope, decode_graphql_value, protocol, query,
    },
    json_decode::{
        as_object, default_bool, opt_i64, opt_object, opt_str, opt_string, req_array, req_bool,
        req_i64, req_object, req_str, req_string, req_string_vec,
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

pub(crate) struct WireLicense {
    expired_at: Option<String>,
    installed_at: String,
    quantity: i64,
    recurring: String,
    validated_at: String,
    variant: Option<String>,
    activation_mode: Option<String>,
    scope: Option<String>,
    organization: Option<String>,
    read_only: bool,
}

impl WireLicense {
    pub(crate) fn decode_obj(obj: &Map<String, Value>) -> RemoteResult<Self> {
        Ok(Self {
            expired_at: opt_string(obj, "expiredAt")?,
            installed_at: req_string(obj, "installedAt")?,
            quantity: req_i64(obj, "quantity")?,
            recurring: req_string(obj, "recurring")?,
            validated_at: req_string(obj, "validatedAt")?,
            variant: opt_string(obj, "variant")?,
            activation_mode: opt_string(obj, "activationMode")?,
            scope: opt_string(obj, "scope")?,
            organization: opt_string(obj, "organization")?,
            read_only: default_bool(obj, "readOnly")?,
        })
    }
}

pub(crate) fn is_missing_graphql_field(
    response: &RawHttpResponse,
    fields: &[&str],
    types: &[&str],
) -> bool {
    if !matches!(response.status, 200 | 400) {
        return false;
    }
    let Ok(envelope) = decode_graphql_envelope(&response.body) else {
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

fn decode_subscription_obj(obj: &Map<String, Value>) -> RemoteResult<Option<SubscriptionInfo>> {
    let raw_plan = req_str(obj, "plan")?;
    let recurring = req_str(obj, "recurring")?;
    let status = req_str(obj, "status")?;
    let start = req_str(obj, "start")?;
    let end = opt_str(obj, "end")?;
    let next_bill_at = opt_str(obj, "nextBillAt")?;
    let canceled_at = opt_str(obj, "canceledAt")?;
    let provider = opt_str(obj, "provider")?;
    let iap_store = opt_str(obj, "iapStore")?;
    let Some(plan) = parse_cloud_plan(raw_plan) else {
        return Ok(None);
    };
    Ok(Some(SubscriptionInfo {
        plan,
        interval: parse_interval(recurring)?,
        status: parse_subscription_status(status),
        start_ms: parse_time_ms(start)?,
        end_ms: end.map(parse_time_ms).transpose()?,
        next_bill_ms: next_bill_at.map(parse_time_ms).transpose()?,
        canceled_ms: canceled_at.map(parse_time_ms).transpose()?,
        provider: parse_provider(provider, iap_store),
    }))
}

fn decode_invoices(
    skip: u32,
    total_count: i64,
    wire_invoices: &[Value],
) -> RemoteResult<InvoicePage> {
    let total_count = u32::try_from(total_count).map_err(|_| protocol("Invalid invoice count"))?;
    let items = wire_invoices
        .iter()
        .enumerate()
        .map(|(idx, value)| {
            let obj = as_object(value)?;
            let raw_status = req_str(obj, "status")?;
            let currency = req_string(obj, "currency")?;
            let amount = req_i64(obj, "amount")?;
            let created_at = req_str(obj, "createdAt")?;
            let link = opt_str(obj, "link")?;
            let last_payment_error = opt_string(obj, "lastPaymentError")?;
            let created_at_ms = parse_time_ms(created_at)?;
            let status = parse_invoice_status(raw_status);
            let id = format!(
                "{created_at_ms}:{raw_status}:{amount}:{currency}:{}",
                skip.saturating_add(idx as u32)
            );
            Ok(InvoiceInfo {
                id,
                amount_cents: amount,
                currency,
                status,
                created_at_ms,
                link: link.and_then(sanitize_https_url),
                last_payment_error,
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
            let request = query(
                &self.context(),
                "serverCapabilities",
                SERVER_CAPABILITIES,
                json!({}),
            )?;
            let data = self.graphql_value(origin, request).await?;
            let config = req_object(as_object(&data)?, "serverConfig")?;
            let kind = req_str(config, "type")?;
            let features = req_string_vec(config, "features")?;
            decode_server_capabilities(kind, features.iter().map(String::as_str))
        })
    }

    fn plan_prices<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
    ) -> RemoteFuture<'a, Vec<PlanPrice>> {
        Box::pin(async move {
            let request = query(&self.context(), "prices", PLAN_PRICES, json!({}))?;
            let data = self.graphql_value(origin, request).await?;
            let prices = req_array(as_object(&data)?, "prices")?;
            let mut out = Vec::with_capacity(prices.len());
            for item in prices {
                let obj = as_object(item)?;
                let raw_plan = req_str(obj, "plan")?;
                let currency = req_string(obj, "currency")?;
                let amount = opt_i64(obj, "amount")?;
                let yearly_amount = opt_i64(obj, "yearlyAmount")?;
                let lifetime_amount = opt_i64(obj, "lifetimeAmount")?;
                let Some(plan) = parse_cloud_plan(raw_plan) else {
                    continue;
                };
                out.push(PlanPrice {
                    plan,
                    currency,
                    monthly_cents: parse_price_cents(amount)?,
                    yearly_cents: parse_price_cents(yearly_amount)?,
                    lifetime_cents: parse_price_cents(lifetime_amount)?,
                });
            }
            Ok(out)
        })
    }

    fn account_billing<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        skip: u32,
        take: u32,
    ) -> RemoteFuture<'a, AccountBilling> {
        Box::pin(async move {
            let (skip_i32, take_i32) = invoice_page_bounds(skip, take)?;
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "getAccountBilling",
                ACCOUNT_BILLING,
                json!({ "skip": skip_i32, "take": take_i32 }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let user =
                opt_object(as_object(&data)?, "currentUser")?.ok_or(RemoteError::SessionExpired)?;
            let id = req_str(user, "id")?;
            let subscriptions = req_array(user, "subscriptions")?
                .iter()
                .filter_map(|item| {
                    as_object(item)
                        .and_then(decode_subscription_obj)
                        .transpose()
                })
                .collect::<RemoteResult<Vec<_>>>()?;
            let invoice_count = req_i64(user, "invoiceCount")?;
            let invoices = decode_invoices(skip, invoice_count, req_array(user, "invoices")?)?;
            if id != scope.user_id {
                return Err(RemoteError::SessionExpired);
            }
            Ok(AccountBilling {
                subscriptions,
                invoices,
            })
        })
    }

    fn customer_portal_url<'a>(&'a mut self, scope: &'a AccountScope) -> RemoteFuture<'a, String> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "createCustomerPortal",
                CREATE_CUSTOMER_PORTAL,
                json!({}),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let url = req_str(as_object(&data)?, "createCustomerPortal")?;
            sanitize_https_url(url).ok_or_else(|| protocol("Customer portal URL must use https://"))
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
            let (skip_i32, take_i32) = invoice_page_bounds(skip, take)?;
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "getWorkspaceBilling",
                WORKSPACE_BILLING,
                json!({ "workspaceId": workspace_id, "skip": skip_i32, "take": take_i32 }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let ws = opt_object(as_object(&data)?, "workspace")?
                .ok_or(RemoteError::PermissionRevoked)?;
            let team = req_bool(ws, "team")?;
            let subscription = opt_object(ws, "subscription")?
                .map(decode_subscription_obj)
                .transpose()?
                .flatten();
            let invoice_count = req_i64(ws, "invoiceCount")?;
            let invoices = decode_invoices(skip, invoice_count, req_array(ws, "invoices")?)?;
            Ok(WorkspaceBilling {
                is_team: team,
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
            let data = decode_graphql_value(&response, self.now_ms)?;
            let ws = opt_object(as_object(&data)?, "workspace")?
                .ok_or(RemoteError::PermissionRevoked)?;
            opt_object(ws, "license")?
                .map(|obj| WireLicense::decode_obj(obj).and_then(decode_license))
                .transpose()
        })
    }

    fn selfhost_customer_portal_url<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async move {
            let ctx = self.scoped_context(scope)?;
            let request = query(
                &ctx,
                "createSelfhostCustomerPortal",
                CREATE_SELFHOST_CUSTOMER_PORTAL,
                json!({ "workspaceId": workspace_id }),
            )?;
            let data = self.graphql_value(&scope.origin, request).await?;
            let url = req_str(as_object(&data)?, "createSelfhostWorkspaceCustomerPortal")?;
            sanitize_https_url(url)
                .ok_or_else(|| protocol("Self-host customer portal URL must use https://"))
        })
    }
}
