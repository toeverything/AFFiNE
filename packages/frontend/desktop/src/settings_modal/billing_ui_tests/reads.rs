//! How the billing reads end an expired session, read a failed team probe again, pick the
//! account whose server capabilities they read, and pick the first page of a workspace.

use std::time::Duration;

use affine_client::{auth::AccountAccess, server::ServerEntry};

use super::*;

fn selfhosted() -> Option<ServerCapabilities> {
    Some(ServerCapabilities {
        deployment: ServerDeployment::Selfhosted,
        has_payment: false,
        has_selfhosted_oss: false,
        has_selfhosted_pro: true,
    })
}

#[test]
fn a_billing_or_license_read_that_finds_the_session_ended_ends_it() {
    let cases = [
        (cloud(true), Page::Billing, RemoteError::SessionExpired),
        (cloud(true), Page::Billing, RemoteError::AccountDeleted),
        (selfhosted(), Page::License, RemoteError::SessionExpired),
        (selfhosted(), Page::License, RemoteError::AccountDeleted),
    ];
    for (caps, page, error) in cases {
        let case = format!("{page:?} read with {error:?}");
        let billing = Rc::new(RefCell::new(BillingMock {
            caps,
            fail_reads: Some(error),
            ..BillingMock::default()
        }));
        let license = page == Page::License;
        let session = billing_session(&billing, license, license);
        // The settings read the account billing when they open, and the license on its page.
        if license {
            session.click(page.id());
            settle(&session);
        }
        assert_eq!(
            calls(&billing, "account:") + calls(&billing, "license:"),
            1,
            "{case}"
        );
        session.shell(|view, _, _| {
            assert_ne!(
                view.cloud.access(&test_scope()),
                AccountAccess::Active,
                "{case}: the session ends"
            );
            let billing = &view.cloud.billing;
            assert!(
                billing.account.is_none() && billing.license.is_none(),
                "{case}"
            );
        });
    }
}

#[test]
fn a_failed_team_probe_reads_again_60_seconds_later() {
    let billing = Rc::new(RefCell::new(BillingMock {
        caps: cloud(true),
        team: true,
        fail_workspace: 1,
        ..BillingMock::default()
    }));
    let session = billing_session(&billing, true, true);
    assert_eq!(calls(&billing, "workspace:"), 1);
    // (seconds to wait, workspace reads, the workspace page shows)
    for (seconds, reads, shown) in [(59, 1, false), (1, 2, true)] {
        session.platform.advance_clock(Duration::from_secs(seconds));
        session.window.request_frame();
        settle(&session);
        assert_eq!(calls(&billing, "workspace:"), reads, "after {seconds} s");
        assert_eq!(nav(&session)[1], shown, "after {seconds} s");
    }
}

#[test]
fn capabilities_are_read_for_the_account_of_the_active_cloud_workspace() {
    let billing = Rc::new(RefCell::new(BillingMock {
        caps: cloud(true),
        ..BillingMock::default()
    }));
    let session = billing_session(&billing, true, true);
    let other = AccountScope {
        origin: CanonicalOrigin::parse("https://affine.example.com").expect("origin"),
        user_id: "kai".into(),
    };
    session.shell(|view, _, _| {
        assert_eq!(
            view.capability_read_scope(),
            None,
            "the active server is known"
        );
        view.cloud.binding.as_mut().expect("cloud workspace").scope = other.clone();
        view.cloud.servers.push(ServerEntry {
            id: "selfhosted".into(),
            base_url: other.origin.as_str().to_owned(),
            is_self_hosted: true,
            built_in: false,
            capabilities: None,
            captcha_required: None,
            oauth_providers: None,
            config: None,
        });
        // (access of the workspace account, the account to read for)
        for (access, expected) in [
            (AccountAccess::Active, Some(other.clone())),
            (AccountAccess::ReauthRequired, None),
        ] {
            view.cloud.access.insert(other.clone(), access);
            assert_eq!(view.capability_read_scope(), expected, "{access:?}");
        }
    });
}

#[test]
fn another_team_workspace_probes_its_first_billing_page() {
    let billing = Rc::new(RefCell::new(BillingMock {
        caps: cloud(true),
        team: true,
        invoices: 11,
        ..BillingMock::default()
    }));
    let session = billing_session(&billing, true, true);
    session.click(Page::WorkspaceBilling.id());
    settle(&session);
    scroll_to_end(&session);
    session.click("desktop.settings.workspace_billing.next");
    settle(&session);
    assert!(
        (billing.borrow().calls).contains(&"workspace:ws-cloud:8:8".to_owned()),
        "page 2 of the first workspace"
    );
    session.shell(|view, window, cx| {
        view.dismiss_modal(window, cx);
        view.select_cloud_workspace(test_scope(), "ws-team-b".into(), "Team B".into(), cx);
    });
    settle(&session);
    session.shell(|view, window, cx| view.open_settings(window, cx));
    settle(&session);
    let first = (billing.borrow().calls.iter())
        .find(|call| call.starts_with("workspace:ws-team-b:"))
        .cloned();
    assert_eq!(first.as_deref(), Some("workspace:ws-team-b:0:8"));
}
