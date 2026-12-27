//! The billing pages end to end: which pages show for which server, role, and workspace, which
//! billing requests go out, and what the account and license pages show. `reads` covers how
//! the reads end a session, retry, and pick their account, and `license_write` covers the
//! license changes.

mod free_oss;
mod license_write;
mod reads;

use std::{cell::RefCell, rc::Rc};

use affine_client::remote::{
    AccountBilling, BillingInterval, BillingPort, BillingProvider, CloudPlan, InvoiceInfo,
    InvoicePage, InvoiceStatus, PlanPrice, RemoteError, RemoteFuture, ServerCapabilities,
    ServerDeployment, SubscriptionInfo, SubscriptionStatus, WorkspaceBilling, WorkspaceLicense,
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui_tokens::ThemeMode;

use super::{
    Page,
    settings_controls_tests::{MockState, attach_mock_cloud, test_scope},
    tests::Session,
};
use crate::cloud::ExternalUrlObserver;

#[derive(Default)]
struct BillingMock {
    /// `None` fails the capability read.
    caps: Option<ServerCapabilities>,
    team: bool,
    subscriptions: Vec<SubscriptionInfo>,
    invoices: u32,
    license: Option<WorkspaceLicense>,
    /// Account billing pages from this offset fail.
    fail_from_skip: Option<u32>,
    /// The next workspace billing reads that fail.
    fail_workspace: usize,
    /// The error of every account billing and license read.
    fail_reads: Option<RemoteError>,
    calls: Vec<String>,
    cap_origins: Vec<String>,
}

/// Holds every billing answer while it is `true`, with the waker of the held answer.
type Hold = Rc<RefCell<(bool, Option<std::task::Waker>)>>;

thread_local! {
    static HOLD: Hold = Hold::default();
}

/// `result` once no test holds the answers.
fn answer<'a, T: 'a>(result: Result<T, RemoteError>) -> RemoteFuture<'a, T> {
    let hold = HOLD.with(Rc::clone);
    let mut result = Some(result);
    Box::pin(std::future::poll_fn(move |cx| {
        let mut hold = hold.borrow_mut();
        if hold.0 {
            hold.1 = Some(cx.waker().clone());
            return std::task::Poll::Pending;
        }
        std::task::Poll::Ready(result.take().unwrap_or(Err(RemoteError::ReadOnly)))
    }))
}

fn hold(held: bool) {
    let waker = HOLD.with(|hold| {
        let mut hold = hold.borrow_mut();
        hold.0 = held;
        hold.1.take()
    });
    if !held {
        waker.into_iter().for_each(std::task::Waker::wake);
    }
}

struct MockBilling(Rc<RefCell<BillingMock>>);

fn invoices(total: u32, skip: u32, take: u32) -> InvoicePage {
    let currencies = ["USD", "JPY", "EUR"];
    InvoicePage {
        total_count: total,
        items: (skip..total.min(skip + take))
            .map(|n| InvoiceInfo {
                id: format!("{n}"),
                amount_cents: 1_250,
                currency: currencies[n as usize % 3].into(),
                status: InvoiceStatus::Paid,
                created_at_ms: 1_796_688_000_000 - i64::from(n) * 86_400_000,
                link: (n % 2 == 0).then(|| format!("https://invoice.example.com/{n}")),
                last_payment_error: None,
            })
            .collect(),
    }
}

impl BillingPort for MockBilling {
    fn server_capabilities<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
    ) -> RemoteFuture<'a, ServerCapabilities> {
        let mut state = self.0.borrow_mut();
        state.calls.push("caps".into());
        state.cap_origins.push(origin.as_str().to_owned());
        answer(state.caps.ok_or(RemoteError::TransientNetwork))
    }

    fn plan_prices<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, Vec<PlanPrice>> {
        self.0.borrow_mut().calls.push("prices".into());
        Box::pin(async { Ok(Vec::new()) })
    }

    fn account_billing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        skip: u32,
        take: u32,
    ) -> RemoteFuture<'a, AccountBilling> {
        let mut state = self.0.borrow_mut();
        state.calls.push(format!("account:{skip}:{take}"));
        if let Some(error) = state.fail_reads.clone() {
            return answer(Err(error));
        }
        if state.fail_from_skip.is_some_and(|from| skip >= from) {
            return answer(Err(RemoteError::TransientNetwork));
        }
        answer(Ok(AccountBilling {
            subscriptions: state.subscriptions.clone(),
            invoices: invoices(state.invoices, skip, take),
        }))
    }

    fn customer_portal_url<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, String> {
        self.0.borrow_mut().calls.push("portal".into());
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }

    fn workspace_billing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        workspace_id: &'a str,
        skip: u32,
        take: u32,
    ) -> RemoteFuture<'a, WorkspaceBilling> {
        let mut state = self.0.borrow_mut();
        state
            .calls
            .push(format!("workspace:{workspace_id}:{skip}:{take}"));
        if state.fail_workspace > 0 {
            state.fail_workspace -= 1;
            return answer(Err(RemoteError::TransientNetwork));
        }
        answer(Ok(WorkspaceBilling {
            is_team: state.team,
            subscription: None,
            invoices: invoices(state.invoices, skip, take),
        }))
    }

    fn workspace_license<'a>(
        &'a mut self,
        _: &'a AccountScope,
        workspace_id: &'a str,
    ) -> RemoteFuture<'a, Option<WorkspaceLicense>> {
        let mut state = self.0.borrow_mut();
        state.calls.push(format!("license:{workspace_id}"));
        answer(
            state
                .fail_reads
                .clone()
                .map_or(Ok(state.license.clone()), Err),
        )
    }

    fn selfhost_customer_portal_url<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, String> {
        self.0.borrow_mut().calls.push("selfhost_portal".into());
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
}

/// A signed-in settings window whose cloud has `billing` as its billing port, showing the
/// cloud workspace when `cloud_workspace` is set.
fn billing_session(
    billing: &Rc<RefCell<BillingMock>>,
    owner: bool,
    cloud_workspace: bool,
) -> Session {
    let shared = Rc::new(RefCell::new(MockState {
        is_owner: owner,
        ..MockState::default()
    }));
    members_billing_session(billing, &shared, cloud_workspace)
}

/// A billing session whose workspace members and capabilities come from `shared`.
fn members_billing_session(
    billing: &Rc<RefCell<BillingMock>>,
    shared: &Rc<RefCell<MockState>>,
    cloud_workspace: bool,
) -> Session {
    let session = Session::new(1280, 800, ThemeMode::Light);
    attach_mock_cloud(&session, shared);
    let port = MockBilling(billing.clone());
    session.shell(|view, _, cx| {
        view.cloud_runtime = view
            .cloud_runtime
            .take()
            .map(|cloud| cloud.with_billing(Box::new(port)));
        view.cloud.has_billing_port = true;
        if cloud_workspace {
            view.select_cloud_workspace(test_scope(), "ws-cloud".into(), "Cloud Team".into(), cx);
        }
        cx.notify();
    });
    settle(&session);
    session
}

/// Scroll the settings page to its end, where the page buttons of the history are.
fn scroll_to_end(session: &Session) {
    scroll_settings(session, -2000.0);
}

fn scroll_to_start(session: &Session) {
    scroll_settings(session, 2000.0);
}

fn scroll_settings(session: &Session, dy: f32) {
    let position = session.bounds("desktop.settings.scroll").center();
    session
        .window
        .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: ui::Modifiers::default(),
        }));
    session
        .window
        .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
            position,
            delta: ui::ScrollDelta::Pixels(ui::point(ui::px(0.0), ui::px(dy))),
            modifiers: ui::Modifiers::default(),
            touch_phase: ui::TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
    session.window.request_frame();
}

fn settle(session: &Session) {
    for _ in 0..4 {
        session.run_until_parked();
    }
}

/// Close the settings modal and open it again.
fn reopen(session: &Session) {
    session.shell(|view, window, cx| view.dismiss_modal(window, cx));
    session.run_until_parked();
    session.shell(|view, window, cx| view.open_settings(window, cx));
    settle(session);
}

fn calls(billing: &Rc<RefCell<BillingMock>>, prefix: &str) -> usize {
    billing
        .borrow()
        .calls
        .iter()
        .filter(|call| call.starts_with(prefix))
        .count()
}

fn nav(session: &Session) -> [bool; 3] {
    session.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        [Page::Billing, Page::WorkspaceBilling, Page::License]
            .map(|page| elements.contains_key(page.id()))
    })
}

fn cloud(has_payment: bool) -> Option<ServerCapabilities> {
    Some(ServerCapabilities {
        deployment: ServerDeployment::Cloud,
        has_payment,
        has_selfhosted_oss: false,
        has_selfhosted_pro: false,
    })
}

#[test]
fn billing_pages_show_and_load_only_where_the_server_and_role_allow() {
    let selfhosted = Some(ServerCapabilities {
        deployment: ServerDeployment::Selfhosted,
        has_payment: false,
        has_selfhosted_oss: false,
        has_selfhosted_pro: true,
    });
    let account = "account:0:8".to_owned();
    let workspace = "workspace:ws-cloud:0:8".to_owned();
    let license = "license:ws-cloud".to_owned();
    // (case, capabilities, team, owner, cloud workspace, navigation, calls)
    let cases: [(&str, _, bool, bool, bool, [bool; 3], Vec<String>); 9] = [
        (
            "unknown capabilities",
            None,
            true,
            true,
            true,
            [false; 3],
            vec!["caps".into()],
        ),
        (
            "no payment",
            cloud(false),
            true,
            true,
            true,
            [false; 3],
            vec!["caps".into()],
        ),
        (
            "local workspace",
            cloud(true),
            true,
            true,
            false,
            [true, false, false],
            vec!["caps".into(), account.clone()],
        ),
        (
            "cloud member",
            cloud(true),
            true,
            false,
            true,
            [true, false, false],
            vec!["caps".into(), account.clone()],
        ),
        (
            "owner of a personal workspace",
            cloud(true),
            false,
            true,
            true,
            [true, false, false],
            vec!["caps".into(), account.clone(), workspace.clone()],
        ),
        (
            "owner of a team workspace",
            cloud(true),
            true,
            true,
            true,
            [true, true, false],
            vec!["caps".into(), account.clone(), workspace.clone()],
        ),
        (
            "self-hosted owner",
            selfhosted,
            true,
            true,
            true,
            [false, false, true],
            vec!["caps".into()],
        ),
        (
            "self-hosted member",
            selfhosted,
            true,
            false,
            true,
            [false; 3],
            vec!["caps".into()],
        ),
        (
            "self-hosted local workspace",
            selfhosted,
            true,
            true,
            false,
            [false; 3],
            vec!["caps".into()],
        ),
    ];
    for (case, caps, team, owner, cloud_workspace, expected_nav, expected_calls) in cases {
        let billing = Rc::new(RefCell::new(BillingMock {
            caps,
            team,
            ..BillingMock::default()
        }));
        let session = billing_session(&billing, owner, cloud_workspace);
        assert_eq!(nav(&session), expected_nav, "{case}: navigation");
        assert_eq!(billing.borrow().calls, expected_calls, "{case}: requests");
        // Opening each shown page reads its own data again and nothing else.
        let mut expected_calls = expected_calls;
        for (shown, page, call) in [
            (expected_nav[0], Page::Billing, &account),
            (expected_nav[2], Page::License, &license),
        ] {
            if shown {
                session.click(page.id());
                settle(&session);
                expected_calls.push(call.clone());
            }
        }
        assert_eq!(
            billing.borrow().calls,
            expected_calls,
            "{case}: page requests"
        );
    }
}

#[test]
fn plan_badge_shows_after_the_account_read_and_opens_billing() {
    let pro = |interval, status| SubscriptionInfo {
        plan: CloudPlan::Pro,
        interval,
        status,
        start_ms: 1_767_571_200_000,
        end_ms: None,
        next_bill_ms: None,
        canceled_ms: None,
        provider: None,
    };
    let cases = [
        ("no subscription", vec![], "Free"),
        (
            "past due",
            vec![pro(BillingInterval::Month, SubscriptionStatus::PastDue)],
            "Free",
        ),
        (
            "monthly",
            vec![pro(BillingInterval::Month, SubscriptionStatus::Active)],
            "Pro",
        ),
        (
            "trial",
            vec![pro(BillingInterval::Year, SubscriptionStatus::Trialing)],
            "Pro",
        ),
        (
            "lifetime",
            vec![pro(BillingInterval::Lifetime, SubscriptionStatus::Active)],
            "Believer",
        ),
    ];
    for (case, subscriptions, label) in cases {
        let billing = Rc::new(RefCell::new(BillingMock {
            caps: cloud(true),
            subscriptions,
            ..BillingMock::default()
        }));
        let badge = "desktop.settings.account.plan";
        let text = |session: &Session, id: &str| {
            session.shell(|_, window, _| {
                (window.frame_snapshot().elements)
                    .get(id)
                    .map(|element| element.text.clone())
            })
        };
        // The settings open on `Appearance`, and the read of the account runs from there.
        hold(true);
        let session = billing_session(&billing, false, false);
        assert_eq!(
            text(&session, badge),
            None,
            "{case}: no badge while it reads"
        );
        hold(false);
        settle(&session);
        assert_eq!(calls(&billing, "account:"), 1, "{case}");
        assert_eq!(
            text(&session, badge),
            Some(Some(label.into())),
            "{case}: badge"
        );

        session.click(badge);
        settle(&session);
        let shown = |id: &str| text(&session, id).is_some();
        assert!(
            shown("desktop.settings.billing.plan.0") || shown("desktop.settings.billing.no_plan"),
            "{case}: the badge opens Billing"
        );
        assert!(!shown("desktop.settings.account.action"), "{case}");
        // The avatar, away from the badge.
        let card = session.bounds(Page::Account.id());
        session.click_point(ui::point(card.left() + ui::px(20.0), card.center().y));
        settle(&session);
        assert!(
            shown("desktop.settings.account.action"),
            "{case}: the card opens Account"
        );
    }
}

#[test]
fn account_billing_shows_plans_paged_invoices_and_opens_https_links_only() {
    let opened = Rc::new(RefCell::new(Vec::<String>::new()));
    let billing = Rc::new(RefCell::new(BillingMock {
        caps: cloud(true),
        subscriptions: vec![SubscriptionInfo {
            plan: CloudPlan::Pro,
            interval: BillingInterval::Other("quarter".into()),
            status: SubscriptionStatus::PastDue,
            start_ms: 1_767_571_200_000,
            end_ms: None,
            next_bill_ms: Some(1_799_107_200_000),
            canceled_ms: None,
            provider: Some(BillingProvider::AppStore),
        }],
        invoices: 11,
        ..BillingMock::default()
    }));
    let session = billing_session(&billing, false, false);
    let seen = opened.clone();
    session.shell(|_, _, cx| {
        cx.set_global(ExternalUrlObserver(Box::new(move |url| {
            seen.borrow_mut().push(url.to_owned())
        })))
    });
    session.click(Page::Billing.id());
    settle(&session);
    let text = |id: &str| {
        session.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .and_then(|element| element.text.clone())
        })
    };
    assert_eq!(
        text("desktop.settings.billing.plan.0").as_deref(),
        Some("Pro · Past due")
    );
    assert_eq!(
        text("desktop.settings.billing.invoice.0").as_deref(),
        Some("Paid · $12.50")
    );
    assert_eq!(
        text("desktop.settings.billing.invoice.1").as_deref(),
        Some("Paid · ¥1,250")
    );
    assert_eq!(
        text("desktop.settings.billing.range").as_deref(),
        Some("1–8 of 11")
    );
    let has =
        |id: &str| session.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id));
    assert!(has("desktop.settings.billing.invoice.0.open"));
    assert!(!has("desktop.settings.billing.invoice.1.open"));

    session.click("desktop.settings.billing.invoice.0.open");
    assert_eq!(*opened.borrow(), ["https://invoice.example.com/0"]);

    scroll_to_end(&session);
    session.click("desktop.settings.billing.next");
    settle(&session);
    assert!(billing.borrow().calls.contains(&"account:8:8".to_owned()));
    assert_eq!(
        text("desktop.settings.billing.range").as_deref(),
        Some("9–11 of 11")
    );
    assert!(has("desktop.settings.billing.invoice.2"));
    assert!(!has("desktop.settings.billing.invoice.3"));

    // An account without a plan still lists its past invoices.
    billing.borrow_mut().subscriptions.clear();
    scroll_to_end(&session);
    session.click("desktop.settings.billing.previous");
    settle(&session);
    assert!(has("desktop.settings.billing.no_plan"));
    assert!(!has("desktop.settings.billing.plan.0"));
    assert!(has("desktop.settings.billing.invoice.7"));
}

#[test]
fn license_page_shows_the_installed_license_or_that_none_is_active() {
    for (license, expected) in [
        (
            Some(WorkspaceLicense {
                quantity: 25,
                interval: BillingInterval::Year,
                installed_at_ms: 1_767_571_200_000,
                validated_at_ms: 1_796_688_000_000,
                expired_at_ms: None,
                variant: None,
                activation_mode: None,
                scope: None,
                organization: None,
                read_only: false,
            }),
            "desktop.settings.license.card",
        ),
        (None, "desktop.settings.license.none"),
    ] {
        let card = license.is_some();
        let billing = Rc::new(RefCell::new(BillingMock {
            caps: Some(ServerCapabilities {
                deployment: ServerDeployment::Selfhosted,
                has_payment: false,
                has_selfhosted_oss: false,
                has_selfhosted_pro: true,
            }),
            license,
            ..BillingMock::default()
        }));
        let session = billing_session(&billing, true, true);
        session.click(Page::License.id());
        settle(&session);
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key(expected), "{expected}");
            if card {
                assert_eq!(
                    elements[expected].text.as_deref(),
                    Some("25 seats · Does not expire")
                );
            }
        });
    }
}

#[test]
fn billing_reads_let_a_sign_out_wait_and_then_run_and_clear_the_billing() {
    let billing = Rc::new(RefCell::new(BillingMock {
        caps: cloud(true),
        invoices: 3,
        ..BillingMock::default()
    }));
    let session = billing_session(&billing, false, false);
    hold(true);
    session.click(Page::Billing.id());
    session.run_until_parked();
    session.shell(|view, _, cx| {
        assert!(
            view.cloud.background_read,
            "the account read holds the runtime"
        );
        assert!(!view.cloud_action_busy(), "account actions stay available");
        view.request_sign_out(test_scope(), cx);
        assert!(view.cloud.deferred_sign_out.is_some(), "the sign-out waits");
    });
    hold(false);
    settle(&session);
    session.shell(|view, _, _| {
        assert!(view.cloud.deferred_sign_out.is_none());
        assert_eq!(
            view.cloud.access(&test_scope()),
            affine_client::auth::AccountAccess::SignedOut
        );
        assert!(
            view.cloud.billing.account.is_none(),
            "billing of a signed-out account"
        );
    });
}

#[test]
fn a_failed_team_probe_and_a_reopened_modal_read_again_once() {
    let billing = Rc::new(RefCell::new(BillingMock {
        caps: cloud(true),
        team: true,
        invoices: 3,
        fail_workspace: 1,
        ..BillingMock::default()
    }));
    let session = billing_session(&billing, true, true);
    assert_eq!(
        nav(&session),
        [true, false, false],
        "a failed probe hides the page"
    );
    assert_eq!(calls(&billing, "workspace:"), 1);
    reopen(&session);
    assert_eq!(
        nav(&session),
        [true, true, false],
        "a reopened modal probes again"
    );
    assert_eq!(calls(&billing, "workspace:"), 2);

    // Each opening reads the account for the plan badge, and the account page reads it again
    // once. A reopened account page shows its data while it reads.
    assert_eq!(calls(&billing, "account:"), 2);
    session.click(Page::Billing.id());
    settle(&session);
    assert_eq!(calls(&billing, "account:"), 3);
    hold(true);
    reopen(&session);
    session.click(Page::Billing.id());
    session.run_until_parked();
    session.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        assert!(elements.contains_key("desktop.settings.billing.invoice.0"));
    });
    hold(false);
    settle(&session);
    settle(&session);
    assert_eq!(calls(&billing, "account:"), 5, "two reads for this opening");
    assert_eq!(calls(&billing, "workspace:"), 3);
}

#[test]
fn retry_reads_the_failed_page_and_previous_stays_after_the_history_shrinks() {
    let billing = Rc::new(RefCell::new(BillingMock {
        caps: cloud(true),
        invoices: 11,
        fail_from_skip: Some(8),
        ..BillingMock::default()
    }));
    let session = billing_session(&billing, false, false);
    session.click(Page::Billing.id());
    settle(&session);
    scroll_to_end(&session);
    session.click("desktop.settings.billing.next");
    settle(&session);
    // The read error shows in the plan section at the top of the page.
    scroll_to_start(&session);
    session.click("desktop.settings.billing.retry");
    settle(&session);
    assert_eq!(
        billing.borrow().calls,
        [
            "caps",
            "account:0:8",
            "account:0:8",
            "account:8:8",
            "account:8:8"
        ]
    );

    // Page 2 of a history that shrank to one page keeps its way back.
    {
        let mut state = billing.borrow_mut();
        state.fail_from_skip = None;
        state.invoices = 3;
    }
    session.click("desktop.settings.billing.retry");
    settle(&session);
    session.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        assert!(elements.contains_key("desktop.settings.billing.previous"));
    });
    scroll_to_end(&session);
    session.click("desktop.settings.billing.previous");
    settle(&session);
    assert_eq!(
        billing.borrow().calls.last().map(String::as_str),
        Some("account:0:8")
    );
}
