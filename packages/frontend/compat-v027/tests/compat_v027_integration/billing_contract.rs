use std::collections::VecDeque;

use affine_client::remote::{
    AccountBilling, BillingInterval, BillingPort, BillingProvider, CloudPlan, InvoiceInfo,
    InvoicePage, InvoiceStatus, LicenseActivationMode, LicenseScopeKind, LicenseVariant,
    MAX_BILLING_INVOICE_PAGE_SIZE, PlanPrice, RemoteError, RemoteFuture, ServerCapabilities,
    ServerDeployment, ServerProbePort, SubscriptionInfo, SubscriptionStatus, WorkspaceBilling,
    WorkspaceLicense,
};
use affine_compat_v027::{
    CompatV027Adapter,
    api_client::ApiHttpMethod,
    http::{CredentialsMode, HttpClient, RawHttpRequest, RawHttpResponse, RawHttpTransport},
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::{Value, json};

const ORIGIN: &str = "https://example.com";
const START_AT: &str = "2025-01-02T03:04:05.000Z";
const START_MS: i64 = 1_735_787_045_000;
const END_AT: &str = "2025-02-02T03:04:05.000Z";
const END_MS: i64 = 1_738_465_445_000;
const NEXT_AT: &str = "2025-02-02T03:04:05.000Z";
const CANCELED_AT: &str = "2025-01-15T12:00:00.000Z";
const CANCELED_MS: i64 = 1_736_942_400_000;

#[derive(Default)]
struct Tape {
    requests: Vec<RawHttpRequest>,
    replies: VecDeque<RawHttpResponse>,
}

impl RawHttpTransport for Tape {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        self.requests.push(request);
        let reply = self.replies.pop_front().expect("unexpected HTTP request");
        Box::pin(async { Ok(reply) })
    }
}

fn data(value: Value) -> RawHttpResponse {
    RawHttpResponse {
        status: 200,
        headers: vec![],
        body: json!({ "data": value }).to_string().into_bytes(),
    }
}

fn scope() -> AccountScope {
    AccountScope {
        origin: ORIGIN.parse().unwrap(),
        user_id: "alice".into(),
    }
}

fn origin() -> CanonicalOrigin {
    ORIGIN.parse().unwrap()
}

fn web(replies: impl IntoIterator<Item = RawHttpResponse>) -> CompatV027Adapter<Tape> {
    let scope = scope();
    let mut adapter = CompatV027Adapter::new(
        Tape {
            replies: replies.into_iter().collect(),
            ..Tape::default()
        },
        HttpClient::Web {
            origin: scope.origin.clone(),
        },
        0,
    );
    adapter.bind_cookie(Some(scope));
    adapter
}

fn operations(adapter: CompatV027Adapter<Tape>) -> Vec<(String, Value)> {
    let tape = adapter.into_transport();
    assert!(tape.replies.is_empty(), "unused replies");
    tape.requests
        .iter()
        .map(|request| {
            assert_eq!(request.method, ApiHttpMethod::Post);
            assert_eq!(request.url, format!("{ORIGIN}/graphql"));
            assert_eq!(request.credentials_mode, CredentialsMode::SameOrigin);
            let body: Value = serde_json::from_slice(request.body.as_deref().unwrap()).unwrap();
            let name = body["operationName"].as_str().unwrap().to_owned();
            let query = body["query"].as_str().unwrap();
            assert!(query.contains(&format!(" {name}")), "{query}");
            (name, body["variables"].clone())
        })
        .collect()
}

#[tokio::test]
async fn server_capabilities_decodes_deployment_and_payment_feature() {
    let origin = origin();
    let mut adapter = web([
        data(json!({ "serverConfig": { "type": "Affine", "features": ["OAuth", "Payment"] } })),
        data(json!({ "serverConfig": { "type": "Cloud", "features": ["Payment"] } })),
        data(json!({ "serverConfig": { "type": "Selfhosted", "features": ["Captcha"] } })),
        data(json!({ "serverConfig": { "type": "Selfhosted", "features": ["SelfhostedOss"] } })),
        data(json!({ "serverConfig": { "type": "Selfhosted", "features": ["SelfhostedPro"] } })),
        data(
            json!({ "serverConfig": { "type": "Selfhosted", "features": ["SelfhostedOss", "SelfhostedPro"] } }),
        ),
        data(json!({ "serverConfig": { "type": "UnknownKind", "features": [] } })),
    ]);

    for (expected, expected_free_oss) in [
        (
            ServerCapabilities {
                deployment: ServerDeployment::Cloud,
                has_payment: true,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            },
            false,
        ),
        (
            ServerCapabilities {
                deployment: ServerDeployment::Cloud,
                has_payment: true,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            },
            false,
        ),
        (
            ServerCapabilities {
                deployment: ServerDeployment::Selfhosted,
                has_payment: false,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
            },
            false,
        ),
        (
            ServerCapabilities {
                deployment: ServerDeployment::Selfhosted,
                has_payment: false,
                has_selfhosted_oss: true,
                has_selfhosted_pro: false,
            },
            true,
        ),
        (
            ServerCapabilities {
                deployment: ServerDeployment::Selfhosted,
                has_payment: false,
                has_selfhosted_oss: false,
                has_selfhosted_pro: true,
            },
            false,
        ),
        (
            ServerCapabilities {
                deployment: ServerDeployment::Selfhosted,
                has_payment: false,
                has_selfhosted_oss: true,
                has_selfhosted_pro: true,
            },
            false,
        ),
    ] {
        let caps = adapter.server_capabilities(&origin).await.unwrap();
        assert_eq!(caps, expected);
        assert_eq!(caps.is_free_oss(), expected_free_oss);
    }
    assert!(matches!(
        adapter.server_capabilities(&origin).await,
        Err(RemoteError::Protocol(_))
    ));

    let sent = operations(adapter);
    assert_eq!(
        sent.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
        [
            "serverCapabilities",
            "serverCapabilities",
            "serverCapabilities",
            "serverCapabilities",
            "serverCapabilities",
            "serverCapabilities",
            "serverCapabilities",
        ]
    );
}

#[tokio::test]
async fn probe_decodes_typed_capabilities_and_tolerates_missing_or_unknown_deployment_type() {
    let origin = origin();
    let mut adapter = web([
        data(json!({
            "serverConfig": {
                "version": "0.27.5",
                "name": "AFFiNE Cloud",
                "type": "Affine",
                "features": ["Payment", "OAuth", "Captcha"]
            }
        })),
        data(json!({ "serverConfig": { "oauthProviders": ["Google"] } })),
        data(json!({
            "serverConfig": {
                "version": "0.27.5",
                "name": "Cloud Alias",
                "type": "Cloud",
                "features": ["Payment"]
            }
        })),
        data(json!({
            "serverConfig": {
                "version": "0.27.5",
                "name": "Team",
                "type": "Selfhosted",
                "features": ["Captcha"]
            }
        })),
        data(json!({
            "serverConfig": {
                "version": "0.27.5",
                "name": "Legacy Mock",
                "features": ["Payment"]
            }
        })),
        data(json!({
            "serverConfig": {
                "version": "0.27.5",
                "name": "Future Server",
                "type": "EnterpriseV9",
                "features": ["Payment"]
            }
        })),
    ]);

    let affine = adapter.probe(&origin).await.unwrap();
    assert_eq!(
        affine.capabilities,
        Some(ServerCapabilities {
            deployment: ServerDeployment::Cloud,
            has_payment: true,
            has_selfhosted_oss: false,
            has_selfhosted_pro: false,
        })
    );
    assert!(affine.captcha_required);

    let cloud = adapter.probe(&origin).await.unwrap();
    assert_eq!(
        cloud.capabilities,
        Some(ServerCapabilities {
            deployment: ServerDeployment::Cloud,
            has_payment: true,
            has_selfhosted_oss: false,
            has_selfhosted_pro: false,
        })
    );
    assert!(!cloud.captcha_required);

    let selfhosted = adapter.probe(&origin).await.unwrap();
    assert_eq!(
        selfhosted.capabilities,
        Some(ServerCapabilities {
            deployment: ServerDeployment::Selfhosted,
            has_payment: false,
            has_selfhosted_oss: false,
            has_selfhosted_pro: false,
        })
    );
    assert!(selfhosted.captcha_required);

    let missing_type = adapter.probe(&origin).await.unwrap();
    assert_eq!(missing_type.capabilities, None);
    assert!(!missing_type.captcha_required);

    let unknown_type = adapter.probe(&origin).await.unwrap();
    assert_eq!(unknown_type.capabilities, None);
    assert!(!unknown_type.captcha_required);

    let sent = operations(adapter);
    assert_eq!(
        sent.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
        [
            "serverConfig",
            "oauthProviders",
            "serverConfig",
            "serverConfig",
            "serverConfig",
            "serverConfig"
        ]
    );
}

#[tokio::test]
async fn plan_prices_decodes_allowlisted_plans_and_skips_unknown_plans() {
    let origin = origin();
    let mut adapter = web([data(json!({
        "prices": [
            { "plan": "Free", "currency": "usd", "amount": 0, "yearlyAmount": 0, "lifetimeAmount": null },
            { "plan": "Pro", "currency": "usd", "amount": 799, "yearlyAmount": 6999, "lifetimeAmount": 19900 },
            { "plan": "Enterprise", "currency": "usd", "amount": 9999, "yearlyAmount": null, "lifetimeAmount": null },
            { "plan": "SelfHosted", "currency": "usd", "amount": 0, "yearlyAmount": null, "lifetimeAmount": null },
            { "plan": "Team", "currency": "usd", "amount": 1200, "yearlyAmount": 12000, "lifetimeAmount": null },
            { "plan": "SelfHostedTeam", "currency": "usd", "amount": 1500, "yearlyAmount": 15000, "lifetimeAmount": 49900 },
            { "plan": "MysteryTier", "currency": "eur", "amount": 500, "yearlyAmount": 5000, "lifetimeAmount": null }
        ]
    }))]);

    let prices = adapter.plan_prices(&origin).await.unwrap();
    assert_eq!(
        prices,
        vec![
            PlanPrice {
                plan: CloudPlan::Free,
                currency: "usd".into(),
                monthly_cents: Some(0),
                yearly_cents: Some(0),
                lifetime_cents: None,
            },
            PlanPrice {
                plan: CloudPlan::Pro,
                currency: "usd".into(),
                monthly_cents: Some(799),
                yearly_cents: Some(6999),
                lifetime_cents: Some(19900),
            },
            PlanPrice {
                plan: CloudPlan::Team,
                currency: "usd".into(),
                monthly_cents: Some(1200),
                yearly_cents: Some(12000),
                lifetime_cents: None,
            },
            PlanPrice {
                plan: CloudPlan::SelfHostedTeam,
                currency: "usd".into(),
                monthly_cents: Some(1500),
                yearly_cents: Some(15000),
                lifetime_cents: Some(49900),
            },
        ]
    );
    let sent = operations(adapter);
    assert_eq!(sent, [("prices".into(), json!({}))]);
}

#[tokio::test]
async fn account_billing_decodes_subscriptions_invoices_clamping_and_url_sanitization() {
    let scope = scope();
    let mut adapter = web([
        data(json!({
            "currentUser": {
                "id": "alice",
                "subscriptions": [
                    {
                        "plan": "Pro",
                        "recurring": "Monthly",
                        "status": "Active",
                        "start": START_AT,
                        "end": END_AT,
                        "nextBillAt": NEXT_AT,
                        "canceledAt": null,
                        "provider": "stripe",
                        "iapStore": null
                    },
                    {
                        "plan": "Enterprise",
                        "recurring": "Yearly",
                        "status": "Active",
                        "start": START_AT,
                        "end": null,
                        "nextBillAt": null,
                        "canceledAt": null,
                        "provider": "stripe",
                        "iapStore": null
                    },
                    {
                        "plan": "Pro",
                        "recurring": "Lifetime",
                        "status": "Paused",
                        "start": START_AT,
                        "end": null,
                        "nextBillAt": null,
                        "canceledAt": CANCELED_AT,
                        "provider": "revenuecat",
                        "iapStore": "app_store"
                    },
                    {
                        "plan": "Pro",
                        "recurring": "Monthly",
                        "status": "IncompleteExpired",
                        "start": START_AT,
                        "end": null,
                        "nextBillAt": null,
                        "canceledAt": null,
                        "provider": "stripe",
                        "iapStore": null
                    },
                    {
                        "plan": "Team",
                        "recurring": "Yearly",
                        "status": "PastDue",
                        "start": START_AT,
                        "end": null,
                        "nextBillAt": NEXT_AT,
                        "canceledAt": null,
                        "provider": "revenuecat",
                        "iapStore": "play_store"
                    },
                    {
                        "plan": "Free",
                        "recurring": "Monthly",
                        "status": "FutureStatus",
                        "start": START_AT,
                        "end": null,
                        "nextBillAt": null,
                        "canceledAt": null,
                        "provider": null,
                        "iapStore": null
                    },
                    {
                        "plan": "Pro",
                        "recurring": "Quarterly",
                        "status": "Active",
                        "start": START_AT,
                        "end": END_AT,
                        "nextBillAt": NEXT_AT,
                        "canceledAt": null,
                        "provider": "stripe",
                        "iapStore": null
                    }
                ],
                "invoiceCount": 3,
                "invoices": [
                    {
                        "status": "Paid",
                        "currency": "usd",
                        "amount": 799,
                        "createdAt": START_AT,
                        "link": "https://invoice.stripe.com/i/acct_1/inv_1",
                        "lastPaymentError": null
                    },
                    {
                        "status": "Open",
                        "currency": "usd",
                        "amount": 799,
                        "createdAt": END_AT,
                        "link": "javascript:alert(1)",
                        "lastPaymentError": "card_declined"
                    },
                    {
                        "status": "Void",
                        "currency": "usd",
                        "amount": -200,
                        "createdAt": CANCELED_AT,
                        "link": "http://insecure.example.com/inv_3",
                        "lastPaymentError": null
                    }
                ]
            }
        })),
        data(json!({
            "currentUser": {
                "id": "alice",
                "subscriptions": [],
                "invoiceCount": 0,
                "invoices": []
            }
        })),
        data(
            json!({ "currentUser": { "id": "bob", "subscriptions": [], "invoiceCount": 0, "invoices": [] } }),
        ),
        data(json!({ "currentUser": null })),
    ]);

    let billing = adapter.account_billing(&scope, 10, 500).await.unwrap();
    assert_eq!(
        billing,
        AccountBilling {
            subscriptions: vec![
                SubscriptionInfo {
                    plan: CloudPlan::Pro,
                    interval: BillingInterval::Month,
                    status: SubscriptionStatus::Active,
                    start_ms: START_MS,
                    end_ms: Some(END_MS),
                    next_bill_ms: Some(END_MS),
                    canceled_ms: None,
                    provider: Some(BillingProvider::Stripe),
                },
                SubscriptionInfo {
                    plan: CloudPlan::Pro,
                    interval: BillingInterval::Lifetime,
                    status: SubscriptionStatus::Paused,
                    start_ms: START_MS,
                    end_ms: None,
                    next_bill_ms: None,
                    canceled_ms: Some(CANCELED_MS),
                    provider: Some(BillingProvider::AppStore),
                },
                SubscriptionInfo {
                    plan: CloudPlan::Pro,
                    interval: BillingInterval::Month,
                    status: SubscriptionStatus::IncompleteExpired,
                    start_ms: START_MS,
                    end_ms: None,
                    next_bill_ms: None,
                    canceled_ms: None,
                    provider: Some(BillingProvider::Stripe),
                },
                SubscriptionInfo {
                    plan: CloudPlan::Team,
                    interval: BillingInterval::Year,
                    status: SubscriptionStatus::PastDue,
                    start_ms: START_MS,
                    end_ms: None,
                    next_bill_ms: Some(END_MS),
                    canceled_ms: None,
                    provider: Some(BillingProvider::PlayStore),
                },
                SubscriptionInfo {
                    plan: CloudPlan::Free,
                    interval: BillingInterval::Month,
                    status: SubscriptionStatus::Other("FutureStatus".into()),
                    start_ms: START_MS,
                    end_ms: None,
                    next_bill_ms: None,
                    canceled_ms: None,
                    provider: None,
                },
                SubscriptionInfo {
                    plan: CloudPlan::Pro,
                    interval: BillingInterval::Other("Quarterly".into()),
                    status: SubscriptionStatus::Active,
                    start_ms: START_MS,
                    end_ms: Some(END_MS),
                    next_bill_ms: Some(END_MS),
                    canceled_ms: None,
                    provider: Some(BillingProvider::Stripe),
                },
            ],
            invoices: InvoicePage {
                total_count: 3,
                items: vec![
                    InvoiceInfo {
                        id: format!("{START_MS}:Paid:799:usd:10"),
                        amount_cents: 799,
                        currency: "usd".into(),
                        status: InvoiceStatus::Paid,
                        created_at_ms: START_MS,
                        link: Some("https://invoice.stripe.com/i/acct_1/inv_1".into()),
                        last_payment_error: None,
                    },
                    InvoiceInfo {
                        id: format!("{END_MS}:Open:799:usd:11"),
                        amount_cents: 799,
                        currency: "usd".into(),
                        status: InvoiceStatus::Open,
                        created_at_ms: END_MS,
                        link: None,
                        last_payment_error: Some("card_declined".into()),
                    },
                    InvoiceInfo {
                        id: format!("{CANCELED_MS}:Void:-200:usd:12"),
                        amount_cents: -200,
                        currency: "usd".into(),
                        status: InvoiceStatus::Void,
                        created_at_ms: CANCELED_MS,
                        link: None,
                        last_payment_error: None,
                    },
                ],
            },
        }
    );

    assert_eq!(
        adapter.account_billing(&scope, 0, 0).await.unwrap(),
        AccountBilling::default()
    );
    for _ in 0..2 {
        assert_eq!(
            adapter.account_billing(&scope, 0, 8).await,
            Err(RemoteError::SessionExpired)
        );
    }

    let sent = operations(adapter);
    assert_eq!(
        sent[0],
        (
            "getAccountBilling".into(),
            json!({ "skip": 10, "take": MAX_BILLING_INVOICE_PAGE_SIZE })
        )
    );
    assert_eq!(
        sent[1],
        ("getAccountBilling".into(), json!({ "skip": 0, "take": 1 }))
    );
}

#[tokio::test]
async fn workspace_billing_decodes_team_flag_subscription_and_invoices() {
    let scope = scope();
    let mut adapter = web([
        data(json!({
            "workspace": {
                "team": true,
                "subscription": {
                    "plan": "Team",
                    "recurring": "Yearly",
                    "status": "Trialing",
                    "start": START_AT,
                    "end": END_AT,
                    "nextBillAt": NEXT_AT,
                    "canceledAt": null,
                    "provider": null,
                    "iapStore": null
                },
                "invoiceCount": 1,
                "invoices": [
                    {
                        "status": "Uncollectible",
                        "currency": "usd",
                        "amount": 2400,
                        "createdAt": START_AT,
                        "link": "data:text/plain,evil",
                        "lastPaymentError": "insufficient_funds"
                    }
                ]
            }
        })),
        data(json!({
            "workspace": {
                "team": false,
                "subscription": {
                    "plan": "UnknownPlan",
                    "recurring": "Monthly",
                    "status": "Active",
                    "start": START_AT,
                    "end": null,
                    "nextBillAt": null,
                    "canceledAt": null,
                    "provider": "custom_gateway",
                    "iapStore": null
                },
                "invoiceCount": 0,
                "invoices": []
            }
        })),
        data(json!({ "workspace": null })),
    ]);

    assert_eq!(
        adapter
            .workspace_billing(&scope, "ws-1", 0, 200)
            .await
            .unwrap(),
        WorkspaceBilling {
            is_team: true,
            subscription: Some(SubscriptionInfo {
                plan: CloudPlan::Team,
                interval: BillingInterval::Year,
                status: SubscriptionStatus::Trialing,
                start_ms: START_MS,
                end_ms: Some(END_MS),
                next_bill_ms: Some(END_MS),
                canceled_ms: None,
                provider: None,
            }),
            invoices: InvoicePage {
                total_count: 1,
                items: vec![InvoiceInfo {
                    id: format!("{START_MS}:Uncollectible:2400:usd:0"),
                    amount_cents: 2400,
                    currency: "usd".into(),
                    status: InvoiceStatus::Uncollectible,
                    created_at_ms: START_MS,
                    link: None,
                    last_payment_error: Some("insufficient_funds".into()),
                }],
            },
        }
    );

    assert_eq!(
        adapter
            .workspace_billing(&scope, "ws-2", 0, 8)
            .await
            .unwrap(),
        WorkspaceBilling {
            is_team: false,
            subscription: None,
            invoices: InvoicePage::default(),
        }
    );
    assert_eq!(
        adapter.workspace_billing(&scope, "ws-3", 0, 8).await,
        Err(RemoteError::PermissionRevoked)
    );

    let sent = operations(adapter);
    assert_eq!(
        sent[0],
        (
            "getWorkspaceBilling".into(),
            json!({ "workspaceId": "ws-1", "skip": 0, "take": 100 })
        )
    );
}

#[tokio::test]
async fn workspace_license_handles_installed_empty_and_revoked_workspaces() {
    let scope = scope();
    let mut adapter = web([
        data(json!({
            "workspace": {
                "license": {
                    "quantity": 12,
                    "recurring": "Yearly",
                    "installedAt": START_AT,
                    "validatedAt": CANCELED_AT,
                    "expiredAt": END_AT,
                    "variant": "Onetime"
                }
            }
        })),
        data(json!({
            "workspace": {
                "license": {
                    "quantity": 5,
                    "recurring": "Quarterly",
                    "installedAt": START_AT,
                    "validatedAt": CANCELED_AT,
                    "expiredAt": null,
                    "variant": "EnterpriseFuture"
                }
            }
        })),
        data(json!({
            "workspace": {
                "license": {
                    "quantity": 5,
                    "recurring": "",
                    "installedAt": START_AT,
                    "validatedAt": CANCELED_AT,
                    "expiredAt": null,
                    "variant": null
                }
            }
        })),
        data(json!({ "workspace": { "license": null } })),
        data(json!({ "workspace": null })),
    ]);

    assert_eq!(
        adapter.workspace_license(&scope, "ws-1").await.unwrap(),
        Some(WorkspaceLicense {
            quantity: 12,
            interval: BillingInterval::Year,
            installed_at_ms: START_MS,
            validated_at_ms: CANCELED_MS,
            expired_at_ms: Some(END_MS),
            variant: Some(LicenseVariant::Onetime),
            activation_mode: None,
            scope: None,
            organization: None,
            read_only: false,
        })
    );
    assert_eq!(
        adapter
            .workspace_license(&scope, "ws-future")
            .await
            .unwrap(),
        Some(WorkspaceLicense {
            quantity: 5,
            interval: BillingInterval::Other("Quarterly".into()),
            installed_at_ms: START_MS,
            validated_at_ms: CANCELED_MS,
            expired_at_ms: None,
            variant: Some(LicenseVariant::Other("EnterpriseFuture".into())),
            activation_mode: None,
            scope: None,
            organization: None,
            read_only: false,
        })
    );
    assert!(matches!(
        adapter.workspace_license(&scope, "ws-empty-interval").await,
        Err(RemoteError::Protocol(_))
    ));
    assert_eq!(
        adapter.workspace_license(&scope, "ws-2").await.unwrap(),
        None
    );
    assert_eq!(
        adapter.workspace_license(&scope, "ws-3").await,
        Err(RemoteError::PermissionRevoked)
    );

    let sent = operations(adapter);
    assert_eq!(
        sent[0],
        ("getLicense".into(), json!({ "workspaceId": "ws-1" }))
    );
}

#[tokio::test]
async fn workspace_license_decodes_v028_fields_and_falls_back_for_v027_servers() {
    let scope = scope();
    let mut adapter = web([
        data(json!({
            "workspace": {
                "license": {
                    "quantity": 50,
                    "recurring": "Yearly",
                    "installedAt": START_AT,
                    "validatedAt": CANCELED_AT,
                    "expiredAt": END_AT,
                    "variant": "Onetime",
                    "activationMode": "Embedded",
                    "scope": "Instance",
                    "organization": "Acme Corp",
                    "readOnly": true
                }
            }
        })),
        RawHttpResponse {
            status: 400,
            headers: vec![],
            body: json!({
                "errors": [{
                    "message": "Cannot query field \"activationMode\" on type \"License\"."
                }]
            })
            .to_string()
            .into_bytes(),
        },
        data(json!({
            "workspace": {
                "license": {
                    "quantity": 10,
                    "recurring": "Yearly",
                    "installedAt": START_AT,
                    "validatedAt": CANCELED_AT,
                    "expiredAt": null,
                    "variant": null
                }
            }
        })),
        RawHttpResponse {
            status: 200,
            headers: vec![],
            body: json!({
                "data": null,
                "errors": [{
                    "message": "Unknown field \"activationMode\" on type \"License\"."
                }]
            })
            .to_string()
            .into_bytes(),
        },
        data(json!({
            "workspace": {
                "license": {
                    "quantity": 10,
                    "recurring": "Yearly",
                    "installedAt": START_AT,
                    "validatedAt": CANCELED_AT,
                    "expiredAt": null,
                    "variant": null
                }
            }
        })),
        RawHttpResponse {
            status: 200,
            headers: vec![],
            body: json!({
                "data": null,
                "errors": [
                    { "message": "Unknown field \"activationMode\" on type \"License\"." },
                    { "message": "Forbidden", "extensions": { "status": 403, "name": "FORBIDDEN", "type": "FORBIDDEN" } }
                ]
            })
            .to_string()
            .into_bytes(),
        },
    ]);

    assert_eq!(
        adapter.workspace_license(&scope, "ws-028").await.unwrap(),
        Some(WorkspaceLicense {
            quantity: 50,
            interval: BillingInterval::Year,
            installed_at_ms: START_MS,
            validated_at_ms: CANCELED_MS,
            expired_at_ms: Some(END_MS),
            variant: Some(LicenseVariant::Onetime),
            activation_mode: Some(LicenseActivationMode::Embedded),
            scope: Some(LicenseScopeKind::Instance),
            organization: Some("Acme Corp".into()),
            read_only: true,
        })
    );
    assert_eq!(
        adapter.workspace_license(&scope, "ws-027").await.unwrap(),
        Some(WorkspaceLicense {
            quantity: 10,
            interval: BillingInterval::Year,
            installed_at_ms: START_MS,
            validated_at_ms: CANCELED_MS,
            expired_at_ms: None,
            variant: None,
            activation_mode: None,
            scope: None,
            organization: None,
            read_only: false,
        })
    );
    assert_eq!(
        adapter.workspace_license(&scope, "ws-0276").await.unwrap(),
        Some(WorkspaceLicense {
            quantity: 10,
            interval: BillingInterval::Year,
            installed_at_ms: START_MS,
            validated_at_ms: CANCELED_MS,
            expired_at_ms: None,
            variant: None,
            activation_mode: None,
            scope: None,
            organization: None,
            read_only: false,
        })
    );
    assert!(
        adapter.workspace_license(&scope, "ws-mixed").await.is_err(),
        "mixed missing-field and Forbidden error must not fall back"
    );
}

#[tokio::test]
async fn customer_portal_urls_require_https_scheme() {
    let scope = scope();
    let mut adapter = web([
        data(json!({ "createCustomerPortal": "https://billing.stripe.com/p/session/1" })),
        data(json!({ "createCustomerPortal": "http://billing.stripe.com/p/session/1" })),
        data(json!({ "createCustomerPortal": "javascript:alert(1)" })),
        data(
            json!({ "createSelfhostWorkspaceCustomerPortal": "https://billing.stripe.com/p/selfhost/1" }),
        ),
        data(json!({ "createSelfhostWorkspaceCustomerPortal": "file:///tmp/portal" })),
    ]);

    assert_eq!(
        adapter.customer_portal_url(&scope).await.unwrap(),
        "https://billing.stripe.com/p/session/1"
    );
    for _ in 0..2 {
        assert!(matches!(
            adapter.customer_portal_url(&scope).await,
            Err(RemoteError::Protocol(_))
        ));
    }
    assert_eq!(
        adapter
            .selfhost_customer_portal_url(&scope, "ws-self")
            .await
            .unwrap(),
        "https://billing.stripe.com/p/selfhost/1"
    );
    assert!(matches!(
        adapter
            .selfhost_customer_portal_url(&scope, "ws-self")
            .await,
        Err(RemoteError::Protocol(_))
    ));

    let sent = operations(adapter);
    assert_eq!(sent[0], ("createCustomerPortal".into(), json!({})));
    assert_eq!(
        sent[3],
        (
            "createSelfhostCustomerPortal".into(),
            json!({ "workspaceId": "ws-self" })
        )
    );
}
