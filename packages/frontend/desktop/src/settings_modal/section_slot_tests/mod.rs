//! Unit and interaction tests for contributed Settings section slots (`AccountAfterStorage` /
//! `BillingBeforePlans`), per-open-cycle view caching, and in-modal navigation.

mod edge_cases;
mod focus_stops;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_client::remote::{
    AccountBilling, BillingInterval, BillingPort, BillingProvider, CloudPlan, InvoicePage,
    PlanPrice, RemoteError, RemoteFuture, ServerCapabilities, ServerDeployment, SubscriptionInfo,
    SubscriptionStatus, WorkspaceBilling, WorkspaceLicense,
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{
    App, AppContext as _, Context, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, div, px,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    Page,
    settings_controls_tests::{MockState, attach_mock_cloud, test_scope},
    tests::Session,
};
use crate::{
    SettingsNavigationTarget, SettingsSection, SettingsSectionAnchor, SettingsSectionContext,
    ShellLocale, ShellTheme,
};

struct SectionBillingMock {
    payment: bool,
    team: bool,
    subscriptions: Vec<SubscriptionInfo>,
}

impl BillingPort for SectionBillingMock {
    fn server_capabilities<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
    ) -> RemoteFuture<'a, ServerCapabilities> {
        let has_payment = self.payment;
        Box::pin(async move {
            Ok(ServerCapabilities {
                has_payment,
                has_selfhosted_oss: false,
                has_selfhosted_pro: false,
                deployment: ServerDeployment::Cloud,
            })
        })
    }

    fn plan_prices<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, Vec<PlanPrice>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn account_billing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: u32,
        _: u32,
    ) -> RemoteFuture<'a, AccountBilling> {
        let subscriptions = self.subscriptions.clone();
        Box::pin(async move {
            Ok(AccountBilling {
                subscriptions,
                invoices: InvoicePage::default(),
            })
        })
    }

    fn customer_portal_url<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, String> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }

    fn workspace_billing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: u32,
        _: u32,
    ) -> RemoteFuture<'a, WorkspaceBilling> {
        let is_team = self.team;
        Box::pin(async move {
            Ok(WorkspaceBilling {
                is_team,
                subscription: None,
                invoices: InvoicePage::default(),
            })
        })
    }

    fn workspace_license<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Option<WorkspaceLicense>> {
        Box::pin(async { Ok(None) })
    }

    fn selfhost_customer_portal_url<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, String> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }
}

fn sample_subscription() -> SubscriptionInfo {
    SubscriptionInfo {
        plan: CloudPlan::Pro,
        status: SubscriptionStatus::Active,
        interval: BillingInterval::Month,
        provider: Some(BillingProvider::Stripe),
        start_ms: 1_790_000_000_000,
        end_ms: None,
        next_bill_ms: Some(1_799_000_000_000),
        canceled_ms: None,
    }
}

fn cloud_billing_session(payment: bool, team: bool) -> (Session, Rc<RefCell<MockState>>) {
    cloud_billing_session_sized(1280, 800, payment, team)
}

fn cloud_billing_session_sized(
    width: u32,
    height: u32,
    payment: bool,
    team: bool,
) -> (Session, Rc<RefCell<MockState>>) {
    let shared = Rc::new(RefCell::new(MockState {
        is_owner: team,
        ..MockState::default()
    }));
    let session = Session::new(width, height, ThemeMode::Light);
    attach_mock_cloud(&session, &shared);
    let port = SectionBillingMock {
        payment,
        team,
        subscriptions: vec![sample_subscription()],
    };
    session.shell(|view, _, cx| {
        view.cloud_runtime = view
            .cloud_runtime
            .take()
            .map(|cloud| cloud.with_billing(Box::new(port)));
        view.cloud.has_billing_port = payment;
        if team {
            view.select_cloud_workspace(test_scope(), "ws-cloud".into(), "Cloud Team".into(), cx);
        }
        cx.notify();
    });
    for _ in 0..4 {
        session.run_until_parked();
    }
    (session, shared)
}

struct TrackedSectionView {
    label: SharedString,
    theme: ShellTheme,
    locale: ShellLocale,
    observed_theme: Rc<Cell<ThemeMode>>,
    observed_locale: Rc<Cell<Locale>>,
    drops: Rc<Cell<usize>>,
}

impl Drop for TrackedSectionView {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}

impl Render for TrackedSectionView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.observed_theme.set(self.theme.get(cx));
        self.observed_locale.set(self.locale.get(cx));
        div()
            .w_full()
            .p(px(12.0))
            .rounded(px(8.0))
            .child(self.label.clone())
    }
}

#[test]
fn empty_section_slots_add_no_contributed_elements_to_account_or_billing() {
    let (app, _) = cloud_billing_session(true, false);
    for page in [Page::Account, Page::Billing] {
        app.click(page.id());
        let contrib_ids: Vec<String> = app.shell(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .keys()
                .filter(|id| id.starts_with("contrib."))
                .cloned()
                .collect()
        });
        assert!(
            contrib_ids.is_empty(),
            "empty registration must add no contrib elements on {page:?}: {contrib_ids:?}"
        );
    }
}

#[test]
fn section_anchors_place_after_storage_and_before_plans_without_polluting_workspace_billing() {
    let (app, _) = cloud_billing_session(true, true);
    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            // Invalid prefix must be ignored.
            slots.add_settings_section(
                SettingsSectionAnchor::AccountAfterStorage,
                SettingsSection {
                    id: "bad.account_section",
                    visible: None,
                    build: Rc::new(|ctx, _, cx| {
                        cx.new(|_| TrackedSectionView {
                            label: "Invalid".into(),
                            theme: ctx.theme,
                            locale: ctx.locale,
                            observed_theme: Rc::new(Cell::new(ThemeMode::Light)),
                            observed_locale: Rc::new(Cell::new(Locale::En)),
                            drops: Rc::new(Cell::new(0)),
                        })
                        .into()
                    }),
                },
            );
            // Same-ID replacement must be idempotent.
            for label in ["First version", "Replaced account usage"] {
                let text: SharedString = label.into();
                slots.add_settings_section(
                    SettingsSectionAnchor::AccountAfterStorage,
                    SettingsSection {
                        id: "contrib.account_usage",
                        visible: None,
                        build: Rc::new(move |ctx, _, cx| {
                            let label = text.clone();
                            cx.new(|_| TrackedSectionView {
                                label,
                                theme: ctx.theme,
                                locale: ctx.locale,
                                observed_theme: Rc::new(Cell::new(ThemeMode::Light)),
                                observed_locale: Rc::new(Cell::new(Locale::En)),
                                drops: Rc::new(Cell::new(0)),
                            })
                            .into()
                        }),
                    },
                );
            }
            slots.add_settings_section(
                SettingsSectionAnchor::BillingBeforePlans,
                SettingsSection {
                    id: "contrib.billing_addon",
                    visible: None,
                    build: Rc::new(|ctx, _, cx| {
                        cx.new(|_| TrackedSectionView {
                            label: "Add-on status".into(),
                            theme: ctx.theme,
                            locale: ctx.locale,
                            observed_theme: Rc::new(Cell::new(ThemeMode::Light)),
                            observed_locale: Rc::new(Cell::new(Locale::En)),
                            drops: Rc::new(Cell::new(0)),
                        })
                        .into()
                    }),
                },
            );
        });
        cx.notify();
    });
    app.run_until_parked();

    // 1. Account page: contrib.account_usage sits after Storage and before Devices; invalid ID absent.
    app.click(Page::Account.id());
    app.run_until_parked();
    assert!(!app.shows("bad.account_section"));
    assert!(app.shows("contrib.account_usage"));
    assert!(!app.shows("contrib.billing_addon"));
    let (storage_y, contrib_y, devices_y) = app.shell(|_, window, _| {
        let snap = window.frame_snapshot();
        let storage = snap
            .elements
            .iter()
            .find(|(k, _)| k.starts_with("desktop.settings.account.quota"))
            .map(|(_, el)| el.bounds.y)
            .expect("account storage/quota element");
        let contrib = snap.elements["contrib.account_usage"].bounds.y;
        let devices = snap
            .elements
            .iter()
            .find(|(k, _)| k.starts_with("desktop.settings.account.devices"))
            .map(|(_, el)| el.bounds.y)
            .expect("account devices element");
        (storage, contrib, devices)
    });
    assert!(
        storage_y < contrib_y && contrib_y < devices_y,
        "AccountAfterStorage must sit between Storage ({storage_y}) and Devices ({devices_y}), got {contrib_y}"
    );
    app.shell(|shell, _, _| {
        assert_eq!(shell.contributions.settings_sections.len(), 2);
    });

    // 2. Account Billing page: contrib.billing_addon sits before plan card.
    app.click(Page::Billing.id());
    app.run_until_parked();
    assert!(app.shows("contrib.billing_addon"));
    assert!(!app.shows("contrib.account_usage"));
    let contrib_y = app.bounds("contrib.billing_addon").origin.y;
    let plan_y = app.bounds("desktop.settings.billing.plan.0").origin.y;
    assert!(
        contrib_y < plan_y,
        "BillingBeforePlans ({contrib_y:?}) must render before plan card ({plan_y:?})"
    );

    // 3. WorkspaceBilling page must NOT show account BillingBeforePlans sections.
    app.click(Page::WorkspaceBilling.id());
    app.run_until_parked();
    assert!(
        !app.shows("contrib.billing_addon"),
        "WorkspaceBilling must not render BillingBeforePlans sections"
    );
}

#[test]
fn section_view_cache_survives_theme_and_locale_and_evicts_on_epoch_visibility_and_close() {
    let (app, _) = cloud_billing_session(true, false);
    let visible = Rc::new(Cell::new(true));
    let builds = Rc::new(Cell::new(0usize));
    let drops = Rc::new(Cell::new(0usize));
    let observed_theme = Rc::new(Cell::new(ThemeMode::Light));
    let observed_locale = Rc::new(Cell::new(Locale::En));

    let visible_cb = visible.clone();
    let builds_cb = builds.clone();
    let drops_cb = drops.clone();
    let theme_cb = observed_theme.clone();
    let locale_cb = observed_locale.clone();
    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_settings_section(
                SettingsSectionAnchor::AccountAfterStorage,
                SettingsSection {
                    id: "contrib.cached_section",
                    visible: Some(Rc::new(move |_, _| visible_cb.get())),
                    build: Rc::new(move |ctx: SettingsSectionContext, _, cx| {
                        builds_cb.set(builds_cb.get() + 1);
                        let theme = ctx.theme;
                        let locale = ctx.locale;
                        let observed_theme = theme_cb.clone();
                        let observed_locale = locale_cb.clone();
                        let drops = drops_cb.clone();
                        cx.new(|_| TrackedSectionView {
                            label: "Cached section".into(),
                            theme,
                            locale,
                            observed_theme,
                            observed_locale,
                            drops,
                        })
                        .into()
                    }),
                },
            );
        });
        cx.notify();
    });

    app.click(Page::Account.id());
    app.run_until_parked();
    assert_eq!(builds.get(), 1);
    assert_eq!(drops.get(), 0);
    assert_eq!(observed_theme.get(), ThemeMode::Light);
    assert_eq!(observed_locale.get(), Locale::En);

    // Normal redraw + theme switch + locale switch must NOT rebuild the view.
    app.shell(|shell, _, cx| {
        shell.state.theme = ThemeMode::Dark;
        shell.state.display_language = "zh-Hans".into();
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(
        builds.get(),
        1,
        "theme/locale change must reuse cached section view"
    );
    assert_eq!(drops.get(), 0);
    assert_eq!(observed_theme.get(), ThemeMode::Dark);
    assert_eq!(observed_locale.get(), Locale::ZhHans);

    // Flipping visible to false must drop immediately; flipping back to true rebuilds cleanly.
    visible.set(false);
    app.shell(|_, _, cx| cx.notify());
    app.run_until_parked();
    assert!(!app.shows("contrib.cached_section"));
    assert_eq!(drops.get(), 1, "hidden section must drop cached view");

    visible.set(true);
    app.shell(|_, _, cx| cx.notify());
    app.run_until_parked();
    assert!(app.shows("contrib.cached_section"));
    assert_eq!(builds.get(), 2, "re-shown section must rebuild cleanly");

    // Closing Settings via dismiss_modal must clear cache synchronously and drop immediately.
    app.shell(|shell, window, cx| {
        shell.dismiss_modal(window, cx);
        assert!(
            shell
                .contributions
                .settings_sections
                .iter()
                .all(|(_, _, _, cached)| cached.is_none()),
            "dismiss_modal must clear cached section handles synchronously"
        );
    });
    app.run_until_parked();
    assert_eq!(
        drops.get(),
        2,
        "dismiss_modal must immediately drop cached section view"
    );

    // Reopening Settings builds a fresh view for the new open cycle.
    app.shell(|shell, window, cx| {
        shell.open_settings(window, cx);
    });
    app.run_until_parked();
    app.click(Page::Account.id());
    app.run_until_parked();
    assert_eq!(builds.get(), 3, "reopening Settings must build fresh view");
    assert_eq!(drops.get(), 2);

    // Bumping session_epoch must drop and rebuild.
    app.shell(|shell, _, cx| {
        let scope = test_scope();
        let entry = shell.cloud.session_epochs.entry(scope).or_insert(0);
        *entry += 1;
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(builds.get(), 4, "session_epoch bump must rebuild view");
    assert_eq!(drops.get(), 3, "stale view must be dropped on epoch bump");

    // External close_modal must also drop on next sync frame.
    app.shell(|shell, _, cx| {
        shell.state.close_modal();
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(
        drops.get(),
        4,
        "external close_modal must drop cached section view on sync"
    );
}

#[test]
fn section_navigate_switches_to_billing_only_when_account_billing_is_visible() {
    use ui::{InteractiveElement, StatefulInteractiveElement};

    struct NavButtonView {
        navigate: Rc<dyn Fn(SettingsNavigationTarget, &mut Window, &mut App)>,
    }

    impl Render for NavButtonView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let navigate = self.navigate.clone();
            div()
                .id("contrib.nav_to_billing_btn")
                .snapshot(
                    ui::snap_id!("contrib.nav_to_billing_btn"),
                    Some(ui::snap_id!("desktop.settings.modal")),
                )
                .px(px(12.0))
                .py(px(6.0))
                .on_click(move |_, window, app| {
                    navigate(SettingsNavigationTarget::Billing, window, app);
                })
                .child("Open billing")
        }
    }

    let cases = [
        ("payment_enabled_switches_to_billing", true, true),
        ("payment_disabled_stays_on_account", false, false),
    ];

    for (label, payment, expect_billing) in cases {
        let (app, _) = cloud_billing_session(payment, false);
        app.shell(|shell, _, cx| {
            shell.configure_for_test(|slots| {
                slots.add_settings_section(
                    SettingsSectionAnchor::AccountAfterStorage,
                    SettingsSection {
                        id: "contrib.nav_section",
                        visible: None,
                        build: Rc::new(|ctx, _, cx| {
                            let navigate = ctx.navigate.clone();
                            cx.new(|_| NavButtonView { navigate }).into()
                        }),
                    },
                );
            });
            cx.notify();
        });
        app.click(Page::Account.id());
        app.run_until_parked();
        assert!(app.shows("desktop.settings.account.title"), "{label}");

        app.scroll_page(-260.0);
        app.click("contrib.nav_to_billing_btn");
        app.run_until_parked();

        if expect_billing {
            assert!(
                app.shows("desktop.settings.billing.title"),
                "{label}: expected navigation to Page::Billing"
            );
        } else {
            assert!(
                app.shows("desktop.settings.account.title"),
                "{label}: expected safe no-op staying on Page::Account"
            );
            assert!(!app.shows("desktop.settings.billing.title"), "{label}");
        }
    }
}
