//! Cloud settings pages end to end: notification mails, the account profile, the security
//! mails, account deletion, the workspace quota and sharing switches, the role retry, and the
//! sign-in generation guard.

use std::{cell::RefCell, rc::Rc};

use affine_client::{
    auth::AccountAccess,
    remote::{
        AccountMail, AccountPort, AccountProfile, AccountSecurity, RemoteError, RemoteFuture,
        UserSettings, UserSettingsPatch, UserSettingsPort, WorkspaceQuota, WorkspaceSettingsPort,
        WorkspaceSharing, WorkspaceSharingPatch,
    },
};
use affine_i18n::Key;
use affine_store::AccountScope;
use ui::PlatformWindow as _;
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    Page,
    account_avatar::{AVATAR_MAX_BYTES, ProfileInputError, avatar_mime},
    settings_controls_tests::{MockCloud, MockState, attach_mock_cloud, test_scope},
    tests::Session,
};
use crate::{WorkspaceKind, cloud::NotificationMail};

/// What the cloud settings ports of `MockCloud` answer and record.
pub(super) struct SettingsMock {
    pub(super) user_settings: UserSettings,
    pub(super) settings_patches: Vec<UserSettingsPatch>,
    pub(super) fail_settings_update: bool,
    pub(super) sign_in: AccountSecurity,
    pub(super) renamed: Vec<String>,
    pub(super) rename_error: Option<RemoteError>,
    pub(super) avatars: Vec<(String, usize)>,
    pub(super) mails: Vec<AccountMail>,
    pub(super) delete_calls: usize,
    pub(super) delete_error: Option<RemoteError>,
    pub(super) sharing: WorkspaceSharing,
    pub(super) sharing_patches: Vec<WorkspaceSharingPatch>,
    pub(super) fail_sharing_update: bool,
    pub(super) fail_capabilities: bool,
}

impl Default for SettingsMock {
    fn default() -> Self {
        Self {
            user_settings: UserSettings {
                receive_comment_email: true,
                receive_invitation_email: true,
                receive_mention_email: false,
            },
            settings_patches: Vec::new(),
            fail_settings_update: false,
            sign_in: AccountSecurity {
                email: "lin@example.com".into(),
                email_verified: true,
                has_password: false,
            },
            renamed: Vec::new(),
            rename_error: None,
            avatars: Vec::new(),
            mails: Vec::new(),
            delete_calls: 0,
            delete_error: None,
            sharing: WorkspaceSharing {
                sharing_enabled: true,
                url_preview_enabled: false,
            },
            sharing_patches: Vec::new(),
            fail_sharing_update: false,
            fail_capabilities: false,
        }
    }
}

impl UserSettingsPort for MockCloud {
    fn user_settings<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, UserSettings> {
        let settings = self.0.borrow().settings.user_settings;
        Box::pin(async move { Ok(settings) })
    }

    fn update_user_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        patch: UserSettingsPatch,
    ) -> RemoteFuture<'a, ()> {
        let mut state = self.0.borrow_mut();
        state.settings.settings_patches.push(patch);
        let result = if state.settings.fail_settings_update {
            Err(RemoteError::TransientNetwork)
        } else {
            let stored = &mut state.settings.user_settings;
            for (value, field) in [
                (
                    patch.receive_comment_email,
                    &mut stored.receive_comment_email,
                ),
                (
                    patch.receive_invitation_email,
                    &mut stored.receive_invitation_email,
                ),
                (
                    patch.receive_mention_email,
                    &mut stored.receive_mention_email,
                ),
            ] {
                if let Some(value) = value {
                    *field = value;
                }
            }
            Ok(())
        };
        Box::pin(async move { result })
    }
}

fn profile(name: &str, avatar_url: Option<&str>) -> AccountProfile {
    AccountProfile {
        id: "lin".into(),
        email: Some("lin@example.com".into()),
        name: Some(name.into()),
        avatar_url: avatar_url.map(str::to_owned),
    }
}

impl AccountPort for MockCloud {
    fn account_security<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountSecurity> {
        let meta = self.0.borrow().settings.sign_in.clone();
        Box::pin(async move { Ok(meta) })
    }

    fn rename_account<'a>(
        &'a mut self,
        _: &'a AccountScope,
        name: &'a str,
    ) -> RemoteFuture<'a, AccountProfile> {
        let mut state = self.0.borrow_mut();
        state.settings.renamed.push(name.to_owned());
        let result = match state.settings.rename_error.clone() {
            Some(error) => Err(error),
            None => Ok(profile(name, None)),
        };
        Box::pin(async move { result })
    }

    fn upload_avatar<'a>(
        &'a mut self,
        _: &'a AccountScope,
        mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, AccountProfile> {
        self.0
            .borrow_mut()
            .settings
            .avatars
            .push((mime.to_owned(), bytes.len()));
        Box::pin(async {
            Ok(profile(
                "Lin Chen",
                Some("https://app.affine.pro/api/avatars/lin"),
            ))
        })
    }

    fn remove_avatar<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn send_account_mail<'a>(
        &'a mut self,
        _: &'a AccountScope,
        mail: AccountMail,
    ) -> RemoteFuture<'a, ()> {
        self.0.borrow_mut().settings.mails.push(mail);
        Box::pin(async { Ok(()) })
    }

    fn delete_account<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
        let mut state = self.0.borrow_mut();
        state.settings.delete_calls += 1;
        let result = state.settings.delete_error.clone().map_or(Ok(()), Err);
        Box::pin(async move { result })
    }
}

impl WorkspaceSettingsPort for MockCloud {
    fn workspace_quota<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceQuota> {
        Box::pin(async {
            Ok(WorkspaceQuota {
                plan: "Team".into(),
                blob_limit_bytes: 100 << 20,
                storage_limit_bytes: 100 << 30,
                storage_used_bytes: 36 << 30,
                history_period_seconds: 30 * 86_400,
                member_limit: 10,
                member_count: 2,
                overcapacity_member_count: 0,
            })
        })
    }

    fn workspace_sharing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, WorkspaceSharing> {
        let sharing = self.0.borrow().settings.sharing;
        Box::pin(async move { Ok(sharing) })
    }

    fn update_workspace_sharing<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        patch: WorkspaceSharingPatch,
    ) -> RemoteFuture<'a, WorkspaceSharing> {
        let mut state = self.0.borrow_mut();
        state.settings.sharing_patches.push(patch);
        let result = if state.settings.fail_sharing_update {
            Err(RemoteError::TransientNetwork)
        } else {
            let sharing = &mut state.settings.sharing;
            if let Some(value) = patch.sharing_enabled {
                sharing.sharing_enabled = value;
            }
            if let Some(value) = patch.url_preview_enabled {
                sharing.url_preview_enabled = value;
            }
            Ok(*sharing)
        };
        Box::pin(async move { result })
    }
}

fn signed_in_session(state: MockState) -> (Session, Rc<RefCell<MockState>>) {
    let shared = Rc::new(RefCell::new(state));
    let session = Session::new(1280, 800, ThemeMode::Light);
    attach_mock_cloud(&session, &shared);
    (session, shared)
}

fn has(session: &Session, id: &str) -> bool {
    session.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
}

fn text(session: &Session, id: &str) -> Option<String> {
    session.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .get(id)
            .and_then(|element| element.text.clone())
    })
}

/// Replaces the text of the focused settings input.
fn type_text(session: &Session, value: &str) {
    let mut window = session.window.clone();
    let mut input = window.take_input_handler().expect("focused input");
    input.replace_text_in_range(None, value);
    window.set_input_handler(input);
    session.run_until_parked();
}

/// Focuses the input `id`, which holds `current`, and replaces its text with `value`.
fn replace_input(session: &Session, id: &str, current: &str, value: &str) {
    click_in_settings(session, id);
    session.run_until_parked();
    let mut window = session.window.clone();
    let mut input = window.take_input_handler().expect("focused input");
    input.replace_text_in_range(Some(0..current.encode_utf16().count()), value);
    window.set_input_handler(input);
    session.run_until_parked();
}

/// Scrolls the settings page from its top until `id` lies wholly inside the page viewport.
fn find_in_settings(session: &Session, id: &str) -> bool {
    scroll_settings(session, 4000.0);
    for _ in 0..30 {
        let inside = session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            let (Some(element), Some(pane)) =
                (elements.get(id), elements.get("desktop.settings.scroll"))
            else {
                return false;
            };
            let (e, p) = (element.bounds, pane.bounds);
            e.y >= p.y && e.y + e.height <= p.y + p.height
        });
        if inside {
            return true;
        }
        scroll_settings(session, -120.0);
    }
    false
}

fn click_in_settings(session: &Session, id: &str) {
    assert!(find_in_settings(session, id), "{id} never came into view");
    session.click(id);
}

fn scroll_to_end(session: &Session) {
    scroll_settings(session, -4000.0);
}

/// Scrolls the settings page by `dy`: up for a positive value.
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
    session.run_until_parked();
}

#[test]
fn notification_mails_load_toggle_and_roll_back_on_failure() {
    let (session, shared) = signed_in_session(MockState::default());
    session.click(Page::Notifications.id());
    session.run_until_parked();
    for id in [
        "desktop.settings.notifications.mention",
        "desktop.settings.notifications.invites",
        "desktop.settings.notifications.comments",
    ] {
        assert!(has(&session, id), "{id}");
    }

    click_in_settings(&session, "desktop.settings.notifications.mention");
    session.run_until_parked();
    let settings = |session: &Session| {
        session.shell(|view, _, _| {
            view.cloud.settings.notifications[&test_scope()]
                .settings
                .expect("loaded settings")
        })
    };
    assert!(NotificationMail::Mention.get(&settings(&session)));
    assert_eq!(
        shared.borrow().settings.settings_patches,
        vec![UserSettingsPatch {
            receive_mention_email: Some(true),
            ..Default::default()
        }]
    );

    // A refused change returns the switch to its previous value and explains why.
    shared.borrow_mut().settings.fail_settings_update = true;
    click_in_settings(&session, "desktop.settings.notifications.invites");
    session.run_until_parked();
    assert!(NotificationMail::Invitation.get(&settings(&session)));
    let locale = Locale::En;
    assert_eq!(
        text(&session, "desktop.settings.notifications.error").as_deref(),
        Some(Key::SettingsCloudErrNetwork.t(locale))
    );
}

#[test]
fn settings_drop_late_answers_after_the_sign_in_changes() {
    let (session, _shared) = signed_in_session(MockState::default());
    session.shell(|view, _, cx| {
        view.fetch_notification_settings(test_scope(), cx);
        // The session expires while the request is out. The account error waits for the
        // runtime, and the late answer must not outlive it.
        view.cloud_remote_error(test_scope(), None, RemoteError::SessionExpired, cx);
    });
    session.run_until_parked();
    session.shell(|view, _, _| {
        assert!(
            !view
                .cloud
                .settings
                .notifications
                .contains_key(&test_scope())
        );
    });

    // Signing out drops the cached settings of the account.
    session.shell(|view, _, cx| view.fetch_notification_settings(test_scope(), cx));
    session.run_until_parked();
    session.shell(|view, _, cx| view.sign_out_cloud(test_scope(), None, cx));
    session.run_until_parked();
    session.shell(|view, _, _| {
        assert_eq!(view.cloud.access(&test_scope()), AccountAccess::SignedOut);
        assert!(view.cloud.settings.notifications.is_empty());
        assert!(view.cloud.settings.accounts.is_empty());
    });
}

#[test]
fn account_profile_rename_avatar_checks_and_security_mails() {
    let (session, shared) = signed_in_session(MockState::default());
    session.click(Page::Account.id());
    session.run_until_parked();
    let locale = Locale::En;

    // An empty name never reaches the server.
    replace_input(&session, "desktop.settings.account.name", "Lin Chen", "   ");
    session.press_key("enter");
    session.run_until_parked();
    assert!(shared.borrow().settings.renamed.is_empty());
    assert_eq!(
        text(&session, "desktop.settings.account.profile.error").as_deref(),
        Some(Key::SettingsCloudNameRequired.t(locale))
    );

    replace_input(
        &session,
        "desktop.settings.account.name",
        "   ",
        "Lin Chen 2",
    );
    click_in_settings(&session, "desktop.settings.account.name.save");
    session.run_until_parked();
    assert_eq!(shared.borrow().settings.renamed, vec!["Lin Chen 2"]);
    session.shell(|view, _, _| {
        let account = &view.cloud.accounts[&test_scope()];
        assert_eq!(
            account.profile.as_ref().and_then(|p| p.name.as_deref()),
            Some("Lin Chen 2")
        );
    });

    // A protocol failure shows plain copy, never the wire details.
    shared.borrow_mut().settings.rename_error = Some(RemoteError::Protocol("raw wire".into()));
    replace_input(
        &session,
        "desktop.settings.account.name",
        "Lin Chen 2",
        "Lin",
    );
    session.press_key("enter");
    session.run_until_parked();
    let error = text(&session, "desktop.settings.account.profile.error").expect("profile error");
    assert_eq!(error, Key::SettingsCloudErrUnexpected.t(locale));

    // The avatar goes up with the type that its bytes show.
    let png = [b"\x89PNG\r\n\x1a\n".as_slice(), &[0; 8]].concat();
    session.shell(|view, _, cx| {
        let mime = avatar_mime(&png).expect("png");
        view.upload_account_avatar(test_scope(), mime, png.clone(), cx);
    });
    session.run_until_parked();
    assert_eq!(
        shared.borrow().settings.avatars,
        vec![("image/png".to_owned(), 16)]
    );
    assert!(find_in_settings(
        &session,
        "desktop.settings.account.avatar.remove"
    ));

    // A verified email changes, and an account without a password sets one.
    click_in_settings(&session, "desktop.settings.account.email.action");
    session.run_until_parked();
    assert_eq!(
        text(&session, "desktop.settings.account.mail_sent").as_deref(),
        Some(Key::SettingsCloudEmailLinkSent.t(locale))
    );
    click_in_settings(&session, "desktop.settings.account.password.action");
    session.run_until_parked();
    assert_eq!(
        shared.borrow().settings.mails,
        vec![AccountMail::ChangeEmail, AccountMail::SetPassword]
    );
    assert_eq!(
        text(&session, "desktop.settings.account.mail_sent").as_deref(),
        Some(Key::SettingsCloudSetPasswordSent.t(locale))
    );
}

#[test]
fn avatar_mime_accepts_images_and_refuses_other_files() {
    let big = vec![0xff; AVATAR_MAX_BYTES + 1];
    let cases: [(&[u8], Result<&str, ProfileInputError>); 8] = [
        (b"\x89PNG\r\n\x1a\nrest", Ok("image/png")),
        (&[0xff, 0xd8, 0xff, 0xe0], Ok("image/jpeg")),
        (b"GIF89a...", Ok("image/gif")),
        (b"RIFF\0\0\0\0WEBPVP8 ", Ok("image/webp")),
        (
            b"\xef\xbb\xbf <?xml version=\"1.0\"?>\x3csvg/>",
            Ok("image/svg+xml"),
        ),
        (
            b"  \x3csvg xmlns=\"http://www.w3.org/2000/svg\"/>",
            Ok("image/svg+xml"),
        ),
        (b"", Err(ProfileInputError::EmptyImage)),
        (&big, Err(ProfileInputError::ImageTooLarge)),
    ];
    for (bytes, expected) in cases {
        assert_eq!(
            avatar_mime(bytes),
            expected,
            "{:?}",
            &bytes[..bytes.len().min(12)]
        );
    }
    assert_eq!(avatar_mime(b"%PDF-1.7"), Err(ProfileInputError::NotImage));
}

#[test]
fn delete_account_needs_the_exact_email_reports_team_owners_and_seals_the_account() {
    let (session, shared) = signed_in_session(MockState::default());
    shared.borrow_mut().settings.delete_error = Some(RemoteError::OwnsTeamWorkspace);
    session.click(Page::Account.id());
    session.run_until_parked();
    scroll_to_end(&session);
    click_in_settings(&session, "desktop.settings.account.delete");
    session.run_until_parked();
    assert!(has(&session, "desktop.settings.account.delete_confirm"));

    // The confirm button does nothing until the input holds the account email.
    type_text(&session, "lin@example");
    session.click("desktop.settings.account.delete_confirm.confirm");
    session.press_key("enter");
    session.run_until_parked();
    assert_eq!(shared.borrow().settings.delete_calls, 0);

    // Escape closes the confirmation and keeps the settings open.
    session.press_key("escape");
    session.run_until_parked();
    assert!(!has(&session, "desktop.settings.account.delete_confirm"));
    assert!(has(&session, "desktop.settings.modal"));

    click_in_settings(&session, "desktop.settings.account.delete");
    session.run_until_parked();
    type_text(&session, "lin@example.com");
    session.press_key("enter");
    // Escape, the close button, and the backdrop keep the confirmation while the request is out.
    session.press_key("escape");
    assert!(has(&session, "desktop.settings.account.delete_confirm"));
    session.run_until_parked();
    assert_eq!(shared.borrow().settings.delete_calls, 1);
    let locale = Locale::En;
    assert_eq!(
        text(&session, "desktop.settings.account.delete_confirm.title").as_deref(),
        Some(Key::SettingsCloudTeamWarningTitle.t(locale))
    );
    session.shell(|view, _, _| assert_eq!(view.cloud.access(&test_scope()), AccountAccess::Active));
    session.click("desktop.settings.account.delete_confirm.confirm");
    session.run_until_parked();
    assert!(!has(&session, "desktop.settings.account.delete_confirm"));

    // A deletion seals the account and leaves its cloud workspace.
    shared.borrow_mut().settings.delete_error = None;
    session.shell(|view, _, cx| {
        view.select_cloud_workspace(test_scope(), "ws-cloud".into(), "Cloud Team".into(), cx);
    });
    session.run_until_parked();
    session.shell(|view, window, cx| view.open_settings(window, cx));
    session.run_until_parked();
    session.click(Page::Account.id());
    session.run_until_parked();
    scroll_to_end(&session);
    click_in_settings(&session, "desktop.settings.account.delete");
    session.run_until_parked();
    type_text(&session, "lin@example.com");
    session.click("desktop.settings.account.delete_confirm.confirm");
    session.run_until_parked();
    assert_eq!(shared.borrow().settings.delete_calls, 2);
    assert_eq!(
        text(&session, "desktop.settings.account.delete_confirm.title").as_deref(),
        Some(Key::SettingsCloudDeletedTitle.t(locale))
    );
    session.shell(|view, _, _| {
        assert_ne!(view.cloud.access(&test_scope()), AccountAccess::Active);
        assert_eq!(
            view.state.store.active_workspace().kind,
            WorkspaceKind::Local
        );
    });
}

fn open_cloud_preference(session: &Session) {
    session.shell(|view, _, cx| {
        view.select_cloud_workspace(test_scope(), "ws-cloud".into(), "Cloud Team".into(), cx);
    });
    session.run_until_parked();
    session.shell(|view, window, cx| {
        view.open_settings(window, cx);
        view.load_workspace_members(true, cx);
    });
    session.run_until_parked();
    session.click(Page::Preference.id());
    session.run_until_parked();
}

#[test]
fn open_system_property_menu_cannot_write_after_workspace_becomes_readonly() {
    let (session, _) = signed_in_session(MockState::default());
    open_cloud_preference(&session);
    session.click(Page::Properties.id());
    let more = "desktop.settings.properties.item.tags.more";
    let choice = "desktop.settings.properties.menu.visibility.always-hide";
    session.click(more);
    let target = session.bounds(choice).center();

    let snapshot = |session: &Session| {
        session.shell(|view, _, _| {
            let store = &mut view.state.store;
            let rows = store.workspace_property_definitions();
            let now = store.writer_now();
            let pending = store
                .with_session(now, |session| Ok(session.pending_persist_count()))
                .expect("bound cloud workspace")
                .expect("pending writes");
            (rows, pending)
        })
    };
    let before = snapshot(&session);
    session.shell(|view, _, _| {
        assert!(!view.is_workspace_readonly());
        let account = view
            .cloud
            .accounts
            .get_mut(&test_scope())
            .expect("cloud account");
        let workspace = account
            .workspaces
            .iter_mut()
            .find(|ws| ws.id == "ws-cloud")
            .expect("active cloud workspace");
        workspace.read_only = true;
        assert!(view.is_workspace_readonly() && !view.state.store.is_readonly_sqlite());
    });

    // The old frame still contains the option. The callback must read current permissions.
    assert!(has(&session, choice));
    session.click_point(target);
    assert_eq!(snapshot(&session), before);
}

pub(super) fn open_cloud_properties() -> Session {
    let (session, _) = signed_in_session(MockState::default());
    open_cloud_preference(&session);
    session.click(Page::Properties.id());
    session
}

#[test]
fn workspace_quota_for_members_and_sharing_switches_for_the_owner() {
    let (session, _) = signed_in_session(MockState::default());
    open_cloud_preference(&session);
    assert!(find_in_settings(
        &session,
        "desktop.settings.preference.storage"
    ));
    assert_eq!(
        text(&session, "desktop.settings.preference.storage").as_deref(),
        Some("36.00 GB/100.00 GB")
    );
    assert!(!has(&session, "desktop.settings.preference.sharing"));

    let (session, shared) = signed_in_session(MockState {
        is_owner: true,
        ..Default::default()
    });
    open_cloud_preference(&session);
    scroll_to_end(&session);
    click_in_settings(&session, "desktop.settings.preference.url_preview");
    session.run_until_parked();
    let sharing = |session: &Session| {
        session.shell(|view, _, _| {
            view.cloud
                .settings
                .workspace
                .as_ref()
                .and_then(|ws| ws.sharing)
                .expect("sharing")
        })
    };
    assert!(sharing(&session).url_preview_enabled);

    // A refused change returns the switch to its previous value.
    shared.borrow_mut().settings.fail_sharing_update = true;
    click_in_settings(&session, "desktop.settings.preference.sharing");
    session.run_until_parked();
    assert!(sharing(&session).sharing_enabled);
    assert_eq!(shared.borrow().settings.sharing_patches.len(), 2);
    assert!(has(&session, "desktop.settings.preference.sharing.error"));
}

#[test]
fn workspace_role_failure_offers_a_retry() {
    let (session, shared) = signed_in_session(MockState::default());
    shared.borrow_mut().settings.fail_capabilities = true;
    open_cloud_preference(&session);
    scroll_to_end(&session);
    assert!(find_in_settings(
        &session,
        "desktop.settings.preference.workspace_access.error"
    ));
    assert!(!has(
        &session,
        "desktop.settings.preference.workspace_access_loading"
    ));

    shared.borrow_mut().settings.fail_capabilities = false;
    click_in_settings(
        &session,
        "desktop.settings.preference.workspace_access.retry",
    );
    session.run_until_parked();
    scroll_to_end(&session);
    assert!(find_in_settings(
        &session,
        "desktop.settings.preference.leave_workspace"
    ));
}

#[test]
fn delete_account_confirmation_closes_on_an_ended_session_and_drops_its_late_failure() {
    let (session, shared) = signed_in_session(MockState::default());
    session.click(Page::Account.id());
    session.run_until_parked();
    scroll_to_end(&session);
    click_in_settings(&session, "desktop.settings.account.delete");
    session.run_until_parked();
    type_text(&session, "lin@example.com");

    // The session ends while the confirmation is open: the confirmation closes, never reports
    // a deletion, and never sends one.
    session.shell(|view, _, cx| {
        view.cloud
            .access
            .insert(test_scope(), AccountAccess::ReauthRequired);
        cx.notify();
    });
    session.run_until_parked();
    session.run_until_parked();
    assert!(!has(&session, "desktop.settings.account.delete_confirm"));
    session.shell(|view, _, _| assert_eq!(view.cloud.settings.deleted_account, None));
    assert_eq!(shared.borrow().settings.delete_calls, 0);

    // A failure that comes back after the session expired leaves no error for a later sign-in.
    session.shell(|view, _, cx| {
        view.cloud
            .access
            .insert(test_scope(), AccountAccess::Active);
        cx.notify();
    });
    shared.borrow_mut().settings.delete_error = Some(RemoteError::TransientNetwork);
    session.shell(|view, _, cx| {
        view.delete_cloud_account(test_scope(), cx);
        view.cloud_remote_error(test_scope(), None, RemoteError::SessionExpired, cx);
    });
    session.run_until_parked();
    session.run_until_parked();
    assert_eq!(shared.borrow().settings.delete_calls, 1);
    session.shell(|view, _, _| {
        assert_ne!(view.cloud.access(&test_scope()), AccountAccess::Active);
        assert!(!view.cloud.settings.accounts.contains_key(&test_scope()));
        assert_eq!(view.cloud.settings.deleted_account, None);
    });
}
