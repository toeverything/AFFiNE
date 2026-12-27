//! The license changes of the `License` page: the checks before a request, the requests and
//! the reads after them, the deactivation confirmation, the errors that end the session or
//! stay on the page, and the change state that another workspace or view drops.

use affine_client::{
    auth::AccountAccess,
    remote::{
        LicenseMutationError, LicenseMutationFuture, LicensePort, LicenseVariant,
        MAX_LICENSE_FILE_BYTES,
    },
};
use ui::PlatformWindow as _;

use super::*;
use crate::cloud::BillingKey;

pub(super) const KEY_INPUT: &str = "desktop.settings.license.key";
pub(super) const ACTIVATE: &str = "desktop.settings.license.activate";
const OUTCOME: &str = "desktop.settings.license.outcome";
pub(super) const DEACTIVATE: &str = "desktop.settings.license.deactivate";
const CONFIRM: &str = "desktop.settings.license.deactivate_confirm";

/// The license changes that the server received, and the error of the next one.
#[derive(Default)]
pub(super) struct LicenseMock {
    calls: Vec<String>,
    refuse: Option<LicenseMutationError>,
    /// Answers each change at once, also while the test holds the billing reads.
    unheld: bool,
}

struct MockLicense(Rc<RefCell<BillingMock>>, Rc<RefCell<LicenseMock>>);

pub(super) fn installed(variant: Option<LicenseVariant>) -> WorkspaceLicense {
    WorkspaceLicense {
        quantity: 25,
        interval: BillingInterval::Year,
        installed_at_ms: 1_767_571_200_000,
        validated_at_ms: 1_796_688_000_000,
        expired_at_ms: Some(1_799_107_200_000),
        variant,
        activation_mode: None,
        scope: None,
        organization: None,
        read_only: false,
    }
}

impl MockLicense {
    /// Record `call` and answer it once no test holds the answers. A change that succeeds
    /// changes the license that the next read gives.
    fn change<'a, T: 'a>(
        &mut self,
        call: String,
        license: Option<WorkspaceLicense>,
        ok: T,
    ) -> LicenseMutationFuture<'a, T> {
        let mut state = self.1.borrow_mut();
        state.calls.push(call);
        let result = match state.refuse.take() {
            Some(error) => Err(error),
            None => {
                self.0.borrow_mut().license = license;
                Ok(ok)
            }
        };
        if state.unheld {
            return Box::pin(async move { result });
        }
        let held = answer(Ok(()));
        Box::pin(async move {
            let _ = held.await;
            result
        })
    }
}

impl LicensePort for MockLicense {
    fn activate_workspace_license<'a>(
        &'a mut self,
        _: &'a AccountScope,
        workspace_id: &'a str,
        license_key: &'a str,
    ) -> LicenseMutationFuture<'a, WorkspaceLicense> {
        let license = installed(None);
        let call = format!("activate:{workspace_id}:{license_key}");
        self.change(call, Some(license.clone()), license)
    }

    fn install_workspace_license<'a>(
        &'a mut self,
        _: &'a AccountScope,
        workspace_id: &'a str,
        filename: &'a str,
        license_bytes: &'a [u8],
    ) -> LicenseMutationFuture<'a, WorkspaceLicense> {
        let license = installed(Some(LicenseVariant::Onetime));
        let call = format!("install:{workspace_id}:{filename}:{}", license_bytes.len());
        self.change(call, Some(license.clone()), license)
    }

    fn deactivate_workspace_license<'a>(
        &'a mut self,
        _: &'a AccountScope,
        workspace_id: &'a str,
    ) -> LicenseMutationFuture<'a, ()> {
        self.change(format!("deactivate:{workspace_id}"), None, ())
    }
}

/// The `License` page of an owned self-hosted workspace with `license` installed, on a server
/// with a license port.
fn license_page(
    license: Option<WorkspaceLicense>,
) -> (Session, Rc<RefCell<BillingMock>>, Rc<RefCell<LicenseMock>>) {
    let owner = Rc::new(RefCell::new(MockState {
        is_owner: true,
        ..MockState::default()
    }));
    license_page_of(license, &owner)
}

/// The `License` page whose workspace members and capabilities come from `members`.
fn license_page_of(
    license: Option<WorkspaceLicense>,
    members: &Rc<RefCell<MockState>>,
) -> (Session, Rc<RefCell<BillingMock>>, Rc<RefCell<LicenseMock>>) {
    license_page_with_caps(license, members, false, true)
}

pub(super) fn license_page_with_caps(
    license: Option<WorkspaceLicense>,
    members: &Rc<RefCell<MockState>>,
    has_selfhosted_oss: bool,
    has_selfhosted_pro: bool,
) -> (Session, Rc<RefCell<BillingMock>>, Rc<RefCell<LicenseMock>>) {
    let billing = Rc::new(RefCell::new(BillingMock {
        caps: Some(ServerCapabilities {
            deployment: ServerDeployment::Selfhosted,
            has_payment: false,
            has_selfhosted_oss,
            has_selfhosted_pro,
        }),
        license,
        ..BillingMock::default()
    }));
    let changes = Rc::new(RefCell::new(LicenseMock::default()));
    let session = members_billing_session(&billing, members, true);
    let port = MockLicense(billing.clone(), changes.clone());
    session.shell(|view, _, cx| {
        view.cloud_runtime =
            (view.cloud_runtime.take()).map(|cloud| cloud.with_license(Box::new(port)));
        view.cloud.has_license_port = true;
        cx.notify();
    });
    session.click(Page::License.id());
    settle(&session);
    (session, billing, changes)
}

pub(super) fn text(session: &Session, id: &str) -> Option<String> {
    session.shell(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        elements.get(id).and_then(|element| element.text.clone())
    })
}

pub(super) fn has(session: &Session, id: &str) -> bool {
    session.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
}

/// Types `value` into the license key input.
fn type_key(session: &Session, value: &str) {
    session.click(KEY_INPUT);
    session.run_until_parked();
    let mut window = session.window.clone();
    let mut input = window.take_input_handler().expect("focused key input");
    input.replace_text_in_range(None, value);
    window.set_input_handler(input);
    session.run_until_parked();
}

fn page_key(session: &Session) -> BillingKey {
    session.shell(|view, _, _| view.license_write_key().expect("license key"))
}

fn install(session: &Session, name: &str, size: usize) {
    let (key, name) = (page_key(session), name.to_owned());
    session.shell(|view, _, cx| view.install_license(key, name, vec![b'L'; size], cx));
    settle(session);
}

/// The sign-in generation of the workspace members and whether the account owns the
/// workspace.
fn members(session: &Session) -> (u64, bool) {
    session.shell(|view, _, _| {
        let members = &view.collab.members;
        let owner = members.capabilities().is_some_and(|caps| caps.is_owner);
        (members.generation, owner)
    })
}

#[test]
fn blank_keys_and_bad_files_show_their_error_and_send_nothing() {
    let cases: [(&str, Option<&str>, usize, &str); 4] = [
        ("empty key", Some(""), 0, "Enter a license key."),
        ("blank key", Some(" \t "), 0, "Enter a license key."),
        ("empty file", None, 0, "The license file is empty."),
        (
            "file over 1 MiB",
            None,
            MAX_LICENSE_FILE_BYTES + 1,
            "The license file is larger than 1 MB.",
        ),
    ];
    for (case, key, size, expected) in cases {
        let (session, _, changes) = license_page(None);
        match key {
            Some(key) => {
                if !key.is_empty() {
                    type_key(&session, key);
                }
                session.click(ACTIVATE);
                settle(&session);
            }
            None => install(&session, "team.lic", size),
        }
        assert_eq!(text(&session, OUTCOME).as_deref(), Some(expected), "{case}");
        assert!(changes.borrow().calls.is_empty(), "{case}: no request");
    }
}

#[test]
fn a_key_or_a_file_activates_and_reads_the_license_and_the_members_again() {
    // (case, the change, its request, the message)
    type Change = fn(&Session);
    let cases: [(&str, Change, &str, &str); 3] = [
        (
            "key",
            |session| {
                type_key(session, "  KEY-0001-AAAA  ");
                session.click(ACTIVATE);
            },
            "activate:ws-cloud:KEY-0001-AAAA",
            "License activated successfully.",
        ),
        (
            "key with Enter",
            |session| {
                type_key(session, "KEY-0002");
                session.press_key("enter");
            },
            "activate:ws-cloud:KEY-0002",
            "License activated successfully.",
        ),
        (
            "file of 1 MiB",
            |session| install(session, "team.lic", MAX_LICENSE_FILE_BYTES),
            "install:ws-cloud:team.lic:1048576",
            "License applied successfully.",
        ),
    ];
    for (case, change, request, message) in cases {
        let (session, billing, changes) = license_page(None);
        let reads = |prefix| calls(&billing, prefix);
        assert_eq!((reads("license:"), reads("caps")), (1, 1), "{case}");
        let (generation, _) = members(&session);
        change(&session);
        settle(&session);
        assert_eq!(changes.borrow().calls, [request], "{case}");
        assert_eq!(text(&session, OUTCOME).as_deref(), Some(message), "{case}");
        assert_eq!(
            (reads("license:"), reads("caps"), reads("workspace:")),
            (2, 1, 0),
            "{case}: only the license reads again"
        );
        assert!(
            members(&session).0 > generation,
            "{case}: the members read again"
        );
        assert!(has(&session, "desktop.settings.license.card"), "{case}");
        assert!(!has(&session, KEY_INPUT), "{case}: the form goes");
    }
}

#[test]
fn a_new_key_draft_starts_empty_after_an_activation() {
    let (session, billing, changes) = license_page(None);
    type_key(&session, "KEY-0003");
    session.click(ACTIVATE);
    settle(&session);
    // The server forgets the license, so the form shows again with an empty key.
    billing.borrow_mut().license = None;
    session.shell(|view, _, cx| {
        view.cloud.billing.license = None;
        cx.notify();
    });
    session.window.request_frame();
    settle(&session);
    session.click(ACTIVATE);
    settle(&session);
    assert_eq!(
        changes.borrow().calls.len(),
        1,
        "the empty draft sends nothing"
    );
    assert_eq!(
        text(&session, OUTCOME).as_deref(),
        Some("Enter a license key.")
    );
}

#[test]
fn only_a_one_time_license_can_be_replaced_with_a_file() {
    for (variant, replace) in [(Some(LicenseVariant::Onetime), true), (None, false)] {
        let (session, _, _) = license_page(Some(installed(variant.clone())));
        assert_eq!(
            has(&session, "desktop.settings.license.replace"),
            replace,
            "{variant:?}"
        );
        assert!(has(&session, DEACTIVATE), "{variant:?}");
        assert!(!has(&session, KEY_INPUT), "{variant:?}");
    }
}

#[test]
fn deactivation_asks_first_and_the_confirmation_stays_while_it_runs() {
    let (session, _, changes) = license_page(Some(installed(Some(LicenseVariant::Onetime))));
    let close: [(&str, fn(&Session)); 3] = [
        ("Escape", |session| {
            session.press_key("escape");
        }),
        ("Cancel", |session| {
            session.click(&format!("{CONFIRM}.cancel"))
        }),
        ("close", |session| {
            session.click(&format!("{CONFIRM}.close"))
        }),
    ];
    for (case, close) in close {
        session.click(DEACTIVATE);
        settle(&session);
        assert!(has(&session, CONFIRM), "{case}: the confirmation opens");
        close(&session);
        settle(&session);
        assert!(!has(&session, CONFIRM), "{case}: the confirmation closes");
    }
    assert!(changes.borrow().calls.is_empty());

    session.click(DEACTIVATE);
    settle(&session);
    // A deactivation that runs keeps the confirmation open.
    hold(true);
    session.click(&format!("{CONFIRM}.confirm"));
    session.run_until_parked();
    session.press_key("escape");
    session.run_until_parked();
    assert!(
        has(&session, CONFIRM),
        "the confirmation stays while the request runs"
    );
    hold(false);
    settle(&session);
    assert_eq!(changes.borrow().calls, ["deactivate:ws-cloud"]);
    assert!(!has(&session, CONFIRM));
    assert_eq!(
        text(&session, OUTCOME).as_deref(),
        Some("License deactivated successfully.")
    );
    assert!(has(&session, "desktop.settings.license.none"));
}

#[test]
fn tab_stays_in_the_deactivation_confirmation() {
    let (session, _, _) = license_page(Some(installed(None)));
    session.click(DEACTIVATE);
    settle(&session);
    let focused = |session: &Session| {
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            ["close", "cancel", "confirm"]
                .into_iter()
                .find(|button| elements[&format!("{CONFIRM}.{button}")].focused)
        })
    };
    assert_eq!(focused(&session), Some("confirm"));
    for (key, expected) in [
        ("tab", "close"),
        ("tab", "cancel"),
        ("tab", "confirm"),
        ("shift-tab", "cancel"),
        ("shift-tab", "close"),
        ("shift-tab", "confirm"),
    ] {
        session.press_key(key);
        settle(&session);
        assert_eq!(focused(&session), Some(expected), "{key}");
    }
}

#[test]
fn a_refused_change_shows_on_the_page_and_reads_again_only_when_the_page_is_out_of_date() {
    // (refusal, message, the license reads again)
    let cases = [
        (
            LicenseMutationError::Remote(RemoteError::PermissionRevoked),
            "You do not have permission to change the license of this workspace.",
            false,
        ),
        (
            LicenseMutationError::InvalidLicense,
            "This license is not valid.",
            false,
        ),
        (
            LicenseMutationError::AlreadyExists,
            "This workspace already has a license.",
            true,
        ),
        (
            LicenseMutationError::NotFound,
            "No license is installed for this workspace.",
            true,
        ),
        (
            LicenseMutationError::Expired,
            "This license has expired.",
            false,
        ),
        (
            LicenseMutationError::Remote(RemoteError::TransientNetwork),
            "Cannot reach the server. Check your connection and try again.",
            false,
        ),
        (
            LicenseMutationError::Remote(RemoteError::Protocol("bad key KEY-SECRET".into())),
            "The server could not change the license. Try again.",
            false,
        ),
    ];
    for (error, expected, reread) in cases {
        let case = format!("{error:?}");
        let (session, billing, changes) = license_page(None);
        changes.borrow_mut().refuse = Some(error);
        type_key(&session, "KEY-SECRET");
        session.click(ACTIVATE);
        settle(&session);
        let shown = text(&session, OUTCOME).unwrap_or_default();
        assert_eq!(shown, expected, "{case}");
        assert!(!shown.contains("KEY-SECRET"), "{case}: the key never shows");
        let reads = 1 + usize::from(reread);
        assert_eq!(calls(&billing, "license:"), reads, "{case}: license reads");
        session.shell(|view, _, _| {
            assert_eq!(
                view.cloud.access(&test_scope()),
                AccountAccess::Active,
                "{case}"
            );
            assert!(
                view.cloud
                    .workspace_access
                    .values()
                    .all(|access| *access == AccountAccess::Active),
                "{case}: no fence"
            );
            assert!(
                view.cloud.write_fenced_workspaces.is_empty(),
                "{case}: no fence"
            );
        });
        assert!(has(&session, KEY_INPUT), "{case}: the form stays");
        // The typed key stays for another try.
        session.click(ACTIVATE);
        settle(&session);
        let calls = changes.borrow().calls.clone();
        assert_eq!(calls, ["activate:ws-cloud:KEY-SECRET"; 2], "{case}");
    }
}

#[test]
fn a_failed_deactivation_closes_the_confirmation_and_shows_its_error() {
    let (session, _, changes) = license_page(Some(installed(None)));
    changes.borrow_mut().refuse = Some(RemoteError::TransientNetwork.into());
    session.click(DEACTIVATE);
    settle(&session);
    session.click(&format!("{CONFIRM}.confirm"));
    settle(&session);
    assert_eq!(changes.borrow().calls, ["deactivate:ws-cloud"]);
    assert!(!has(&session, CONFIRM));
    assert_eq!(
        text(&session, OUTCOME).as_deref(),
        Some("Cannot reach the server. Check your connection and try again.")
    );
    assert!(has(&session, "desktop.settings.license.card"));
}

#[test]
fn a_license_change_keeps_the_page_while_the_license_and_the_members_read_again() {
    for members_fail in [false, true] {
        let shared = Rc::new(RefCell::new(MockState {
            is_owner: true,
            ..MockState::default()
        }));
        let (session, billing, changes) = license_page_of(None, &shared);
        changes.borrow_mut().unheld = true;
        shared.borrow_mut().settings.fail_capabilities = members_fail;
        let (generation, _) = members(&session);
        type_key(&session, "KEY-0006");
        // The change answers, and the license read after it waits.
        hold(true);
        session.click(ACTIVATE);
        settle(&session);
        let case = format!("members fail: {members_fail}");
        let page = |session: &Session| {
            assert!(has(session, Page::License.id()), "{case}: the page stays");
            assert!(
                has(session, "desktop.settings.license.card"),
                "{case}: the license that the change left shows"
            );
            assert_eq!(
                text(session, OUTCOME).as_deref(),
                Some("License activated successfully."),
                "{case}"
            );
        };
        page(&session);
        assert_eq!(calls(&billing, "license:"), 2, "{case}: the read runs");
        let (now, owner) = members(&session);
        assert!(now > generation, "{case}: the members read again");
        assert!(owner, "{case}: the account stays the owner");
        let error = session.shell(|view, _, _| view.collab.members.error.is_some());
        assert_eq!(error, members_fail, "{case}");
        hold(false);
        settle(&session);
        page(&session);
        let loading = session.shell(|view, _, _| {
            let entry = view.cloud.billing.license.as_ref().expect("license read");
            entry.loading
        });
        assert!(!loading, "{case}: the license read ends");
        session.window.request_frame();
        settle(&session);
        assert_eq!(calls(&billing, "license:"), 2, "{case}: no read after it");
        assert_eq!(calls(&billing, "caps"), 1, "{case}");
    }
}

#[test]
fn a_file_picked_for_another_key_is_dropped() {
    let (session, _, changes) = license_page(None);
    let key = page_key(&session);
    let other_sign_in = BillingKey {
        generation: key.generation.map(|generation| generation + 1),
        ..key.clone()
    };
    let other_workspace = BillingKey {
        workspace_id: Some("ws-other".into()),
        ..key
    };
    for (case, expected) in [("sign-in", other_sign_in), ("workspace", other_workspace)] {
        session.shell(|view, _, cx| {
            view.install_license(expected.clone(), "team.lic".into(), vec![b'L'; 8], cx);
            view.unreadable_license_file(expected.clone(), cx);
        });
        settle(&session);
        assert!(changes.borrow().calls.is_empty(), "{case}: no request");
        assert_eq!(text(&session, OUTCOME), None, "{case}: no outcome");
    }
}

#[test]
fn another_workspace_or_opening_drops_the_draft_the_outcome_and_the_confirmation() {
    let cases: [(&str, fn(&Session)); 2] = [
        ("another opening", |session| {
            reopen(session);
            session.click(Page::License.id());
            settle(session);
        }),
        ("another workspace", |session| {
            for workspace in ["ws-other", "ws-cloud"] {
                session.shell(|view, _, cx| {
                    view.select_cloud_workspace(test_scope(), workspace.into(), "Team".into(), cx)
                });
                settle(session);
            }
        }),
    ];
    for (case, leave) in cases {
        let (session, _, changes) = license_page(None);
        changes.borrow_mut().refuse = Some(LicenseMutationError::InvalidLicense);
        type_key(&session, "KEY-0007");
        session.click(ACTIVATE);
        settle(&session);
        assert!(text(&session, OUTCOME).is_some(), "{case}");
        let draft = session.shell(|view, _, _| view.cloud.billing.license_write.draft());
        leave(&session);
        assert!(has(&session, KEY_INPUT), "{case}: the page shows again");
        assert_eq!(text(&session, OUTCOME), None, "{case}: the outcome goes");
        let now = session.shell(|view, _, _| view.cloud.billing.license_write.draft());
        assert!(now > draft, "{case}: a new draft starts empty");

        let (session, _, _) = license_page(Some(installed(None)));
        session.click(DEACTIVATE);
        settle(&session);
        assert!(has(&session, CONFIRM), "{case}");
        leave(&session);
        assert!(has(&session, DEACTIVATE), "{case}: the page shows again");
        assert!(!has(&session, CONFIRM), "{case}: the confirmation closes");
    }
}

#[test]
fn an_expired_session_during_a_change_ends_the_session() {
    for error in [RemoteError::SessionExpired, RemoteError::AccountDeleted] {
        let (session, _, changes) = license_page(None);
        changes.borrow_mut().refuse = Some(LicenseMutationError::Remote(error.clone()));
        type_key(&session, "KEY-0004");
        session.click(ACTIVATE);
        settle(&session);
        session.shell(|view, _, _| {
            assert_ne!(
                view.cloud.access(&test_scope()),
                AccountAccess::Active,
                "{error:?}"
            );
            assert!(
                view.license_write_key().is_none(),
                "{error:?}: the page closes"
            );
        });
        assert!(!has(&session, KEY_INPUT), "{error:?}");
    }
}

#[test]
fn a_sign_out_drops_the_key_draft_and_the_outcome() {
    let (session, _, _) = license_page(None);
    session.click(ACTIVATE);
    settle(&session);
    let (key, draft) = session.shell(|view, _, _| {
        let key = view.license_write_key().expect("license key");
        let state = &view.cloud.billing.license_write;
        assert!(state.outcome(&key).is_some());
        (key, state.draft())
    });
    session.shell(|view, _, cx| view.request_sign_out(test_scope(), cx));
    settle(&session);
    session.shell(|view, _, _| {
        let state = &view.cloud.billing.license_write;
        assert!(state.outcome(&key).is_none() && state.busy(&key).is_none());
        assert!(state.draft() > draft, "a new draft starts empty");
    });
}

/// Renders the license changes in light and dark at 1280×800 into `$LICENSE_SHOTS`.
#[test]
#[ignore = "writes screenshots"]
fn license_change_screenshots() {
    let out = std::path::PathBuf::from(
        std::env::var("LICENSE_SHOTS").unwrap_or_else(|_| "license-shots".into()),
    );
    std::fs::create_dir_all(&out).expect("screenshot directory");
    let shot = |session: &Session, name: &str, theme: &str| {
        session.window.request_frame();
        session.shell(|_, window, _| {
            window
                .render_to_image()
                .expect("offscreen render")
                .save(out.join(format!("license-{name}-{theme}.png")))
                .expect("saving frame");
        });
    };
    for (theme, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let themed = |license| {
            let (session, billing, changes) = license_page(license);
            session.shell(|view, _, cx| {
                view.state_mut().theme = mode;
                cx.notify();
            });
            settle(&session);
            (session, billing, changes)
        };
        let (session, _, _) = themed(None);
        shot(&session, "activate", theme);
        type_key(&session, "KEY-0005");
        let key = page_key(&session);
        session
            .shell(|view, _, cx| view.install_license(key, "big.lic".into(), vec![0; 2 << 20], cx));
        settle(&session);
        shot(&session, "error", theme);

        let (session, _, _) = themed(Some(installed(Some(LicenseVariant::Onetime))));
        shot(&session, "one-time", theme);
        session.click(DEACTIVATE);
        settle(&session);
        shot(&session, "deactivate-confirm", theme);
    }
}
