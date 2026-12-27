//! Free self-hosted OSS gating tests for the workspace license page and the admin modal
//! capability probe, delayed-reply self-healing, busy-runtime recovery, and cooldown paths.

use std::time::Duration;

use super::{
    license_write::{
        ACTIVATE, DEACTIVATE, KEY_INPUT, has, installed, license_page_with_caps, text,
    },
    *,
};
use crate::admin_modal::{AdminPorts, AdminTab, tests::Fake as StubAdmin};

fn selfhosted_caps(has_oss: bool, has_pro: bool) -> ServerCapabilities {
    ServerCapabilities {
        deployment: ServerDeployment::Selfhosted,
        has_payment: false,
        has_selfhosted_oss: has_oss,
        has_selfhosted_pro: has_pro,
    }
}

fn open_unknown_admin_session(
    caps: Option<ServerCapabilities>,
    hold_replies: bool,
) -> (Session, Rc<RefCell<BillingMock>>, StubAdmin) {
    let billing = Rc::new(RefCell::new(BillingMock {
        caps,
        ..BillingMock::default()
    }));
    let session = billing_session(&billing, true, false);
    let admin = StubAdmin::default();
    billing.borrow_mut().calls.clear();
    if hold_replies {
        hold(true);
    }
    session.shell(|view, _, cx| {
        for s in &mut view.cloud.servers {
            s.capabilities = None;
            s.captcha_required = None;
        }
        view.cloud.billing = Default::default();
        view.admin.attach(AdminPorts {
            admin: Box::new(admin.clone()),
            setup: Box::new(admin.clone()),
        });
        let scope = test_scope();
        let epoch = view.cloud.session_epochs.get(&scope).copied().unwrap_or(1);
        view.cloud.admin_viewers.insert(scope, (epoch, true));
        view.open_admin_panel(cx);
    });
    settle(&session);
    (session, billing, admin)
}

fn caps_calls(billing: &Rc<RefCell<BillingMock>>) -> usize {
    billing
        .borrow()
        .calls
        .iter()
        .filter(|c| c.as_str() == "caps")
        .count()
}

fn mail_delivery_calls(admin: &StubAdmin) -> usize {
    admin
        .calls()
        .iter()
        .filter(|c| c.as_str() == "mail_delivery")
        .count()
}

#[test]
fn license_page_gates_free_oss_and_keeps_legacy_and_pro_ungated() {
    let owner = Rc::new(RefCell::new(MockState {
        is_owner: true,
        ..MockState::default()
    }));
    let cases = [
        ("free_oss", Some(installed(None)), true, false, true),
        ("legacy_027", None, false, false, false),
        ("selfhosted_pro", None, false, true, false),
    ];
    for (label, license, has_oss, has_pro, gated) in cases {
        let (session, billing, _) = license_page_with_caps(license, &owner, has_oss, has_pro);
        assert_eq!(
            has(&session, "desktop.settings.license.oss_notice"),
            gated,
            "{label}: oss notice visibility"
        );
        assert_eq!(
            has(&session, KEY_INPUT),
            !gated,
            "{label}: license key input visibility"
        );
        if gated {
            assert_eq!(
                text(&session, "desktop.settings.license.oss_notice").as_deref(),
                Some("Contact us for Pro image access"),
                "{label}"
            );
            assert!(has(&session, "desktop.settings.license.contact"), "{label}");
            assert!(!has(&session, ACTIVATE), "{label}");
            assert!(!has(&session, "desktop.settings.license.upload"), "{label}");
            assert!(!has(&session, DEACTIVATE), "{label}");
            session.shell(|view, _, cx| {
                assert!(view.license_write_key().is_none(), "{label}");
                // Defense-in-depth: direct fetch_billing(License) must stay a no-op for Free OSS.
                view.fetch_billing(crate::cloud::BillingTarget::License, 0, 1, cx);
            });
            settle(&session);
        }
        let fetched_license = billing
            .borrow()
            .calls
            .iter()
            .any(|call| call.starts_with("license:"));
        assert_eq!(fetched_license, !gated, "{label}: workspace license fetch");
    }
}

#[test]
fn admin_unknown_capabilities_probe_and_delayed_reply_self_heals_without_crosstalk() {
    let cases = [
        (
            "delayed_pro",
            selfhosted_caps(false, true),
            false,
            1usize,
            Some((true, "No server-wide license")),
        ),
        (
            "delayed_legacy_027",
            selfhosted_caps(false, false),
            false,
            1usize,
            None,
        ),
        (
            "delayed_free_oss",
            selfhosted_caps(true, false),
            false,
            0usize,
            Some((false, "Contact us for Pro image access")),
        ),
        (
            "closed_before_pro_reply",
            selfhosted_caps(false, true),
            true,
            0usize,
            None,
        ),
    ];
    for (label, caps, close_before_reply, expected_mail, expected_ui) in cases {
        let (session, billing, admin) = open_unknown_admin_session(Some(caps), true);
        assert!(caps_calls(&billing) >= 1, "{label}: probe dispatched");
        assert!(
            !has(&session, "desktop.admin.accounts.import"),
            "{label}: import closed while unknown"
        );
        session.shell(|view, _, cx| view.select_admin_tab(AdminTab::Settings, cx));
        settle(&session);
        assert_eq!(
            mail_delivery_calls(&admin),
            0,
            "{label}: unknown must not query mail_delivery"
        );
        if close_before_reply {
            session.shell(|view, window, cx| view.dismiss_modal(window, cx));
            settle(&session);
        }
        hold(false);
        settle(&session);
        assert_eq!(
            mail_delivery_calls(&admin),
            expected_mail,
            "{label}: mail_delivery count after reply"
        );
        if let Some((import_visible, about_license)) = expected_ui {
            session.shell(|view, _, cx| view.select_admin_tab(AdminTab::Accounts, cx));
            settle(&session);
            assert_eq!(
                has(&session, "desktop.admin.accounts.import"),
                import_visible,
                "{label}: import visibility"
            );
            session.shell(|view, _, cx| view.select_admin_tab(AdminTab::About, cx));
            settle(&session);
            assert_eq!(
                text(&session, "desktop.admin.about.license").as_deref(),
                Some(about_license),
                "{label}: about license text"
            );
        }
    }
}

#[test]
fn admin_cross_tab_delayed_reply_backfills_mail_delivery_once_on_return_to_settings() {
    let cases = [
        ("selfhosted_pro", selfhosted_caps(false, true), 1usize),
        ("legacy_027", selfhosted_caps(false, false), 1usize),
        ("free_oss", selfhosted_caps(true, false), 0usize),
    ];
    for (label, caps, expected_mail) in cases {
        let (session, _, admin) = open_unknown_admin_session(Some(caps), true);
        session.shell(|view, _, cx| view.select_admin_tab(AdminTab::Settings, cx));
        settle(&session);
        assert_eq!(mail_delivery_calls(&admin), 0, "{label}");
        session.shell(|view, _, cx| view.select_admin_tab(AdminTab::About, cx));
        settle(&session);
        hold(false);
        settle(&session);
        for _ in 0..2 {
            session.shell(|view, _, cx| view.select_admin_tab(AdminTab::Settings, cx));
            settle(&session);
            session.shell(|view, _, cx| view.select_admin_tab(AdminTab::About, cx));
            settle(&session);
        }
        assert_eq!(
            mail_delivery_calls(&admin),
            expected_mail,
            "{label}: return-to-settings backfill count"
        );
    }
}

fn drive_notified_frames(session: &Session, notifications: &std::cell::Cell<usize>) {
    for _ in 0..4 {
        session.platform.run_until_parked();
        if notifications.replace(0) > 0 {
            session.window.request_frame();
        }
    }
}

#[test]
fn admin_capability_probe_handles_busy_runtime_cooldown_and_tab_switch() {
    let billing = Rc::new(RefCell::new(BillingMock {
        caps: None,
        ..BillingMock::default()
    }));
    let session = billing_session(&billing, true, false);
    let admin = StubAdmin::default();
    let notifications = Rc::new(std::cell::Cell::new(0usize));
    let notifications_obs = Rc::clone(&notifications);
    session.shell(|_, _, cx| {
        let entity = cx.entity();
        cx.observe(&entity, move |_, _, _| {
            notifications_obs.set(notifications_obs.get() + 1);
        })
        .detach();
    });
    billing.borrow_mut().calls.clear();

    // 1. Busy cloud_runtime during open_admin_panel: 0 probes until runtime frees and notifies.
    let held_runtime = Rc::new(RefCell::new(None));
    let held_clone = Rc::clone(&held_runtime);
    session.shell(|view, _, cx| {
        for s in &mut view.cloud.servers {
            s.capabilities = None;
            s.captcha_required = None;
        }
        view.cloud.billing = Default::default();
        view.admin.attach(AdminPorts {
            admin: Box::new(admin.clone()),
            setup: Box::new(admin.clone()),
        });
        let scope = test_scope();
        let epoch = view.cloud.session_epochs.get(&scope).copied().unwrap_or(1);
        view.cloud.admin_viewers.insert(scope, (epoch, true));
        *held_clone.borrow_mut() = view.cloud_runtime.take();
        view.open_admin_panel(cx);
    });
    settle(&session);
    assert_eq!(caps_calls(&billing), 0, "busy runtime defers probe");

    // Restoring cloud_runtime and notifying triggers the initial probe (which fails with caps=None).
    let held_restore = Rc::clone(&held_runtime);
    session.shell(|view, _, cx| {
        view.cloud_runtime = held_restore.borrow_mut().take();
        cx.notify();
    });
    settle(&session);
    assert_eq!(caps_calls(&billing), 1, "freed runtime fires initial probe");

    // 2. Cooldown on the same tab: re-renders and re-selecting the same tab within 60s do not re-probe.
    for (seconds, expected) in [(0u64, 1usize), (30, 1), (29, 1)] {
        if seconds > 0 {
            session.platform.advance_clock(Duration::from_secs(seconds));
        }
        session.shell(|view, _, cx| view.select_admin_tab(AdminTab::Accounts, cx));
        session.window.request_frame();
        settle(&session);
        assert_eq!(
            caps_calls(&billing),
            expected,
            "same-tab cooldown after +{seconds}s"
        );
    }

    // 3. Cooldown expiry at 60s wakes the retry timer (`cx.notify()`) and re-probes without a forced frame.
    notifications.set(0);
    session.platform.advance_clock(Duration::from_secs(1));
    session.platform.run_until_parked();
    assert!(
        notifications.get() > 0,
        "retry timer must wake the shell via cx.notify()"
    );
    drive_notified_frames(&session, &notifications);
    assert_eq!(caps_calls(&billing), 2, "cooldown expiry retries once");

    // Still inside the second 60s cooldown (+10s): timer has not fired and same tab stays quiet.
    notifications.set(0);
    session.platform.advance_clock(Duration::from_secs(10));
    session.platform.run_until_parked();
    assert_eq!(
        notifications.get(),
        0,
        "shell receives no retry notification before second cooldown expires"
    );
    drive_notified_frames(&session, &notifications);
    assert_eq!(caps_calls(&billing), 2, "second cooldown holds on same tab");

    // 4. Switching to a different tab during cooldown clears failed state and re-probes immediately.
    billing.borrow_mut().caps = Some(selfhosted_caps(false, true));
    session.shell(|view, _, cx| view.select_admin_tab(AdminTab::Settings, cx));
    settle(&session);
    assert_eq!(
        caps_calls(&billing),
        3,
        "switching tabs bypasses failed cooldown and re-probes"
    );
    assert_eq!(
        mail_delivery_calls(&admin),
        1,
        "recovered Pro probe backfills mail_delivery on Settings"
    );
}

#[test]
fn admin_cooldown_does_not_probe_other_cloud_workspace() {
    let billing = Rc::new(RefCell::new(BillingMock {
        caps: None,
        ..BillingMock::default()
    }));
    let session = billing_session(&billing, true, true);
    let admin = StubAdmin::default();
    let other_origin = CanonicalOrigin::parse("https://cloud-b.example.com").expect("origin");
    let other_scope = AccountScope {
        origin: other_origin.clone(),
        user_id: "kai".into(),
    };
    billing.borrow_mut().calls.clear();
    billing.borrow_mut().cap_origins.clear();

    session.shell(|view, _, cx| {
        for s in &mut view.cloud.servers {
            s.capabilities = None;
            s.captcha_required = None;
        }
        view.cloud.billing = Default::default();
        view.admin.attach(AdminPorts {
            admin: Box::new(admin.clone()),
            setup: Box::new(admin.clone()),
        });
        let scope = test_scope();
        let epoch = view.cloud.session_epochs.get(&scope).copied().unwrap_or(1);
        view.cloud.admin_viewers.insert(scope, (epoch, true));
        view.open_admin_panel(cx);
    });
    settle(&session);
    assert_eq!(
        billing.borrow().cap_origins,
        vec![test_scope().origin.as_str().to_owned()],
        "initial open probes admin A once and puts it in cooldown"
    );

    // Now bind active cloud workspace B on another origin whose capabilities are still due.
    // General billing would pick workspace B, but rendering AdminModal while admin A is in
    // cooldown must NOT probe workspace B.
    session.shell(|view, _, _| {
        view.cloud.servers.push(affine_client::server::ServerEntry {
            id: "cloud-b".into(),
            base_url: other_origin.as_str().to_owned(),
            is_self_hosted: true,
            built_in: false,
            capabilities: None,
            captcha_required: None,
            oauth_providers: None,
            config: None,
        });
        view.cloud.access.insert(
            other_scope.clone(),
            affine_client::auth::AccountAccess::Active,
        );
        view.cloud.binding.as_mut().expect("cloud workspace").scope = other_scope.clone();
        assert_eq!(
            view.capability_read_scope(),
            Some(other_scope.clone()),
            "general billing still sees workspace B as due"
        );
        assert_eq!(
            view.admin_capability_probe_scope(),
            None,
            "admin modal only considers its own session scope"
        );
    });
    session.window.request_frame();
    settle(&session);
    assert_eq!(
        billing.borrow().cap_origins,
        vec![test_scope().origin.as_str().to_owned()],
        "admin cooldown must never trigger a probe for another workspace origin"
    );
}

#[test]
fn license_page_hides_writes_for_readonly_and_handles_offline_mode() {
    use affine_client::remote::{LicenseActivationMode, LicenseScopeKind, LicenseVariant};

    let owner = Rc::new(RefCell::new(MockState {
        is_owner: true,
        ..MockState::default()
    }));

    // 1. Free OSS upgrade CTA points to the exact subscribe URL without sensitive params.
    let (oss_session, _, _) = license_page_with_caps(None, &owner, true, false);
    let opened = Rc::new(RefCell::new(Vec::<String>::new()));
    let opened_obs = Rc::clone(&opened);
    oss_session.shell(|_, _, cx| {
        cx.set_global(ExternalUrlObserver(Box::new(move |url| {
            opened_obs.borrow_mut().push(url.to_owned());
        })));
    });
    oss_session.click("desktop.settings.license.contact");
    settle(&oss_session);
    assert_eq!(
        opened.borrow().as_slice(),
        ["https://app.affine.pro/subscribe?plan=selfhost-team&from_selfhost=1"]
    );

    // 2. Embedded read-only license hides all write buttons and shows mode/scope/org/read-only.
    let embedded = WorkspaceLicense {
        activation_mode: Some(LicenseActivationMode::Embedded),
        scope: Some(LicenseScopeKind::Instance),
        organization: Some("Acme Corp".into()),
        read_only: true,
        ..installed(Some(LicenseVariant::Onetime))
    };
    let (session, _, _) = license_page_with_caps(Some(embedded), &owner, false, true);
    let card_text = text(&session, "desktop.settings.license.card").expect("license card text");
    for expected in ["Embedded", "Instance", "Read-only", "Acme Corp"] {
        assert!(
            card_text.contains(expected),
            "embedded card missing {expected:?}: {card_text:?}"
        );
    }
    assert!(has(&session, "desktop.settings.license.read_only"));
    assert!(!has(&session, ACTIVATE));
    assert!(!has(&session, "desktop.settings.license.upload"));
    assert!(!has(&session, "desktop.settings.license.replace"));
    assert!(!has(&session, DEACTIVATE));

    // 3. Offline editable license keeps Replace + Deactivate and shows Offline/Instance/org.
    let offline = WorkspaceLicense {
        activation_mode: Some(LicenseActivationMode::Offline),
        scope: Some(LicenseScopeKind::Instance),
        organization: Some("Airgap Team".into()),
        read_only: false,
        ..installed(None)
    };
    let (session, _, _) = license_page_with_caps(Some(offline), &owner, false, true);
    let card_text = text(&session, "desktop.settings.license.card").expect("license card text");
    for expected in ["Offline", "Instance", "Airgap Team"] {
        assert!(
            card_text.contains(expected),
            "offline card missing {expected:?}: {card_text:?}"
        );
    }
    assert!(!has(&session, "desktop.settings.license.read_only"));
    assert!(has(&session, "desktop.settings.license.replace"));
    assert!(has(&session, DEACTIVATE));
}

#[test]
#[ignore = "writes screenshots"]
fn license_oss_vs_pro_screenshots() {
    let out = std::path::PathBuf::from(
        std::env::var("W18P_SHOTS").unwrap_or_else(|_| "w18p-shots".into()),
    );
    std::fs::create_dir_all(&out).expect("screenshot directory");
    let owner = Rc::new(RefCell::new(MockState {
        is_owner: true,
        ..MockState::default()
    }));
    for (tag, is_oss) in [("oss", true), ("pro", false)] {
        let (session, _, _) = license_page_with_caps(None, &owner, is_oss, !is_oss);
        session.window.request_frame();
        session.shell(|_, window, _| {
            window
                .render_to_image()
                .expect("offscreen render")
                .save(out.join(format!("license-{tag}.png")))
                .expect("save license shot");
        });
    }
}
