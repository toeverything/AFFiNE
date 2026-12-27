//! The administration dialog end to end on a headless shell: which sign-in its answers belong
//! to, how a refused session closes it, its keys, its contributed pages, its settings and
//! signing keys, and the setup of a new server from the sign-in dialog.

use std::{
    cell::RefCell,
    future::poll_fn,
    rc::Rc,
    task::{Poll, Waker},
};

use affine_client::{
    admin::{
        AccessPasswordConfig, AdminError, AdminField, AdminFuture, AdminPort, AdminSettings,
        AdminSetupPort, AdminUser, AdminViewer, ConfigOutcome, ConfigSource, ImportOutcome,
        InfraSummary, InitialAdmin, InitialAdminCreated, IssueReason, MailDeliverySummary,
        MailerConfig, MailerSettings, NewUser, OAuthProviderSummary, ObjectStorageSummary,
        PasswordLimits, ServerAbout, ServerBasicsConfig, ServerSetupStatus, SettingsChange,
        SigningKey, SigningKeySource, SigningKeyStatus, SigningKeysSummary, UserPage, UserPatch,
        UserQuery, ValidationIssue,
    },
    auth::{AccountAccess, SignInStep},
    remote::{OAuthProvider, ServerDeployment},
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::PlatformWindow as _;
use ui::{
    AnyView, AppContext as _, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, IntoElement, ParentElement, Render, Window, WindowBounds, WindowHandle,
    WindowOptions, div, point, px, size,
};
use ui_tokens::{ThemeMode, icons};

use super::{
    AdminDialog, AdminNotice, AdminPage, AdminPorts, AdminSession, AdminTab, AdminTarget, Danger,
    ops::DEFAULT_PASSWORD_LIMITS,
};
use crate::{
    DesktopAppState, DesktopModal, DesktopShellView, cloud::CloudDialog, register_desktop_fonts,
};

#[derive(Default)]
struct Server {
    users: Vec<AdminUser>,
    seat_limit: Option<u32>,
    /// The error of every account list.
    fail_list: Option<AdminError>,
    needs_setup: bool,
    /// The answer of each settings save.
    outcome: Option<ConfigOutcome>,
    /// The refusal of each test email.
    fail_mail: Option<AdminError>,
    /// The refusal of each settings save.
    fail_apply: Option<AdminError>,
    /// The refusal of each settings read.
    fail_settings: Option<AdminError>,
    /// The settings that a read gives, in place of `settings()`.
    settings: Option<AdminSettings>,
    about_license: Option<affine_client::admin::ServerLicense>,
    keys: SigningKeysSummary,
    /// Holds every answer while it is `true`, with the wakers of the held answers.
    held: bool,
    /// Holds only `settings` reads while `true`.
    hold_settings: bool,
    wakers: Vec<Waker>,
    calls: Vec<String>,
}

#[derive(Clone, Default)]
pub(crate) struct Fake(Rc<RefCell<Server>>);

impl Fake {
    fn call(&self, name: &str) {
        self.0.borrow_mut().calls.push(name.to_owned());
    }

    pub(crate) fn calls(&self) -> Vec<String> {
        self.0.borrow().calls.clone()
    }

    fn answer_when<'a, T: 'a>(
        &self,
        result: Result<T, AdminError>,
        hold_settings: bool,
    ) -> AdminFuture<'a, T> {
        let server = self.0.clone();
        let mut result = Some(result);
        Box::pin(poll_fn(move |cx| {
            let mut server = server.borrow_mut();
            if server.held || (hold_settings && server.hold_settings) {
                server.wakers.push(cx.waker().clone());
                return Poll::Pending;
            }
            Poll::Ready(result.take().unwrap_or(Err(AdminError::Unsupported)))
        }))
    }

    /// `result` once no test holds the answers.
    fn answer<'a, T: 'a>(&self, result: Result<T, AdminError>) -> AdminFuture<'a, T> {
        self.answer_when(result, false)
    }

    fn hold(&self, held: bool) {
        let wakers = {
            let mut server = self.0.borrow_mut();
            server.held = held;
            std::mem::take(&mut server.wakers)
        };
        if !held {
            wakers.into_iter().for_each(Waker::wake);
        }
    }

    fn release_settings(&self) {
        let wakers = {
            let mut server = self.0.borrow_mut();
            server.hold_settings = false;
            std::mem::take(&mut server.wakers)
        };
        wakers.into_iter().for_each(Waker::wake);
    }

    fn done<'a>(&self, call: String) -> AdminFuture<'a, ()> {
        self.call(&call);
        self.answer(Ok(()))
    }
}

impl AdminSetupPort for Fake {
    fn server_status<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
    ) -> AdminFuture<'a, ServerSetupStatus> {
        self.call("server_status");
        let needs_setup = self.0.borrow().needs_setup;
        self.answer(Ok(ServerSetupStatus {
            version: "0.27.6".into(),
            initialized: !needs_setup,
            deployment: Some(ServerDeployment::Selfhosted),
        }))
    }

    fn create_initial_admin<'a>(
        &'a mut self,
        _: &'a CanonicalOrigin,
        admin: &'a InitialAdmin,
    ) -> AdminFuture<'a, InitialAdminCreated> {
        self.call(&format!(
            "create_initial_admin {} {}",
            admin.email, admin.password
        ));
        self.answer(Ok(InitialAdminCreated {
            user_id: "u-first".into(),
            email: admin.email.clone(),
        }))
    }
}

impl AdminPort for Fake {
    fn viewer<'a>(&'a mut self, scope: &'a AccountScope) -> AdminFuture<'a, AdminViewer> {
        self.call("viewer");
        self.answer(Ok(AdminViewer {
            user_id: scope.user_id.clone(),
            is_admin: true,
        }))
    }
    fn list_users<'a>(
        &'a mut self,
        _: &'a AccountScope,
        query: &'a UserQuery,
    ) -> AdminFuture<'a, UserPage> {
        let server = self.0.borrow();
        let result = match &server.fail_list {
            Some(error) => Err(error.clone()),
            None => {
                let keyword = query.keyword().unwrap_or("");
                let found: Vec<_> = (server.users.iter())
                    .filter(|user| user.email.contains(keyword))
                    .cloned()
                    .collect();
                Ok(UserPage {
                    total_count: found.len() as u32,
                    users: (found.into_iter())
                        .skip(query.offset() as usize)
                        .take(query.limit() as usize)
                        .collect(),
                    seat_limit: server.seat_limit,
                })
            }
        };
        drop(server);
        self.answer(result)
    }
    fn user_by_email<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, Option<AdminUser>> {
        self.answer(Err(AdminError::Unsupported))
    }
    fn create_user<'a>(
        &'a mut self,
        _: &'a AccountScope,
        user: &'a NewUser,
    ) -> AdminFuture<'a, String> {
        let password = user.password.as_deref().unwrap_or("-");
        self.call(&format!("create_user {} {password}", user.email));
        self.answer(Ok("new".into()))
    }
    fn update_user<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
        patch: &'a UserPatch,
    ) -> AdminFuture<'a, ()> {
        self.done(format!(
            "update_user {id} {:?} {:?}",
            patch.name, patch.email
        ))
    }
    fn suspend_user<'a>(&'a mut self, _: &'a AccountScope, _: &'a str) -> AdminFuture<'a, ()> {
        self.answer(Err(AdminError::Unsupported))
    }
    fn restore_user<'a>(&'a mut self, _: &'a AccountScope, id: &'a str) -> AdminFuture<'a, ()> {
        self.done(format!("restore_user {id}"))
    }
    fn ban_user<'a>(&'a mut self, _: &'a AccountScope, id: &'a str) -> AdminFuture<'a, ()> {
        self.done(format!("ban_user {id}"))
    }
    fn delete_user<'a>(&'a mut self, _: &'a AccountScope, id: &'a str) -> AdminFuture<'a, ()> {
        self.0.borrow_mut().users.retain(|user| user.id != id);
        self.done(format!("delete_user {id}"))
    }
    fn import_users<'a>(
        &'a mut self,
        _: &'a AccountScope,
        users: &'a [NewUser],
    ) -> AdminFuture<'a, Vec<ImportOutcome>> {
        let emails: Vec<_> = users.iter().map(|user| user.email.clone()).collect();
        self.call(&format!("import_users {}", emails.join(",")));
        let outcomes = (emails.into_iter())
            .map(|email| ImportOutcome::Created {
                email,
                user_id: "new".into(),
            })
            .collect();
        self.answer(Ok(outcomes))
    }
    fn password_reset_link<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
    ) -> AdminFuture<'a, String> {
        self.call(&format!("password_reset_link {id}"));
        self.answer(Ok(format!("https://affine.example.com/reset/{id}")))
    }
    fn set_admin<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
        admin: bool,
    ) -> AdminFuture<'a, ()> {
        self.done(format!("set_admin {id} {admin}"))
    }
    fn settings<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, AdminSettings> {
        self.call("settings");
        let server = self.0.borrow();
        let result = match &server.fail_settings {
            Some(error) => Err(error.clone()),
            None => Ok(server.settings.clone().unwrap_or_else(settings)),
        };
        drop(server);
        self.answer_when(result, true)
    }
    fn validate_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        change: &'a SettingsChange,
    ) -> AdminFuture<'a, Vec<ValidationIssue>> {
        self.call(&format!("validate {change:?}"));
        self.answer(Ok(Vec::new()))
    }
    fn apply_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        change: &'a SettingsChange,
    ) -> AdminFuture<'a, ConfigOutcome> {
        self.call(&format!("apply {change:?}"));
        let server = self.0.borrow();
        let answer = match (&server.fail_apply, &server.outcome) {
            (Some(error), _) => Err(error.clone()),
            (None, outcome) => Ok(outcome.clone().unwrap_or(ConfigOutcome::HotApplied)),
        };
        drop(server);
        self.answer(answer)
    }
    fn send_test_email<'a>(
        &'a mut self,
        _: &'a AccountScope,
        mailer: &'a MailerConfig,
    ) -> AdminFuture<'a, ()> {
        self.call(&format!("test_email {}", mailer.host));
        let failure = self.0.borrow().fail_mail.clone();
        self.answer(failure.map_or(Ok(()), Err))
    }
    fn mail_delivery_summary<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> AdminFuture<'a, MailDeliverySummary> {
        self.call("mail_delivery");
        self.answer(Ok(MailDeliverySummary {
            window_hours: 24,
            total: 12,
            sent: 12,
            failed: 0,
            queued: 0,
            sending: 0,
            retry_wait: 0,
            canceled: 0,
            skipped: 0,
            success_rate: 1.0,
        }))
    }
    fn signing_keys<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, SigningKeysSummary> {
        self.call("signing_keys");
        let keys = self.0.borrow().keys.clone();
        self.answer(Ok(keys))
    }
    fn rotate_signing_key<'a>(
        &'a mut self,
        _: &'a AccountScope,
        expected: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        self.call(&format!("rotate {expected}"));
        let keys = {
            let mut server = self.0.borrow_mut();
            for key in &mut server.keys.keys {
                key.status = SigningKeyStatus::Retiring;
                key.can_delete = true;
            }
            server.keys.keys.insert(0, signing_key("new", true));
            server.keys.clone()
        };
        self.answer(Ok(keys))
    }
    fn delete_signing_key<'a>(
        &'a mut self,
        _: &'a AccountScope,
        id: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        self.call(&format!("delete_key {id}"));
        let keys = {
            let mut server = self.0.borrow_mut();
            server.keys.keys.retain(|key| key.id != id);
            server.keys.clone()
        };
        self.answer(Ok(keys))
    }
    fn about<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, ServerAbout> {
        self.call("about");
        let license = self.0.borrow().about_license.clone();
        self.answer(Ok(ServerAbout {
            server_version: "0.27.6".into(),
            deployment: Some(ServerDeployment::Selfhosted),
            available_upgrade: None,
            license,
        }))
    }
}

fn origin() -> CanonicalOrigin {
    CanonicalOrigin::parse("https://affine.example.com").unwrap()
}

fn scope(user_id: &str) -> AccountScope {
    AccountScope {
        origin: origin(),
        user_id: user_id.into(),
    }
}

fn user(id: &str, email: &str) -> AdminUser {
    AdminUser {
        id: id.into(),
        name: id.to_uppercase(),
        email: email.into(),
        email_verified: true,
        has_password: Some(true),
        avatar_url: None,
        disabled: false,
        is_admin: false,
    }
}

fn settings() -> AdminSettings {
    AdminSettings {
        basics: ServerBasicsConfig {
            name: Some("Notes".into()),
            external_url: String::new(),
            hosts: Vec::new(),
        },
        access: AccessPasswordConfig {
            allow_signup: true,
            allow_signup_for_oauth: true,
            require_email_domain_verification: false,
            password_requirements: PasswordLimits {
                min_length: 8,
                max_length: 32,
            },
        },
        mailer: MailerSettings {
            config: MailerConfig {
                host: "smtp.example.com".into(),
                port: 465,
                ..MailerConfig::default()
            },
            password_configured: true,
        },
        storage: ObjectStorageSummary::default(),
        oauth: Vec::new(),
        infra: InfraSummary::default(),
    }
}

fn signing_key(id: &str, active: bool) -> SigningKey {
    SigningKey {
        id: id.into(),
        status: if active {
            SigningKeyStatus::Active
        } else {
            SigningKeyStatus::Retiring
        },
        source: SigningKeySource::Auto,
        created_at_ms: Some(1_796_860_800_000),
        retired_at_ms: None,
        verify_until_ms: None,
        can_delete: !active,
    }
}

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    window: HeadlessWindow,
    handle: WindowHandle<DesktopShellView>,
    server: Fake,
}

impl Shell {
    /// A shell whose account `lin` is signed in, in its first sign-in, with the fake ports.
    fn new() -> Self {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(800.0)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..WindowOptions::default()
            };
            cx.open_window(options, |_, cx| {
                cx.new(|cx| {
                    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
                    DesktopShellView::new(state, cx)
                })
            })
            .expect("desktop window")
        });
        let window = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let server = Fake::default();
        server.0.borrow_mut().users = vec![
            user("lin", "lin@example.com"),
            user("ada", "ada@example.com"),
        ];
        let shell = Self {
            platform,
            app,
            window,
            handle,
            server: server.clone(),
        };
        shell.update(|view, _, _| {
            view.admin.attach(AdminPorts {
                admin: Box::new(server.clone()),
                setup: Box::new(server),
            });
            let cloud = &mut view.cloud;
            cloud.access.insert(scope("lin"), AccountAccess::Active);
            cloud.session_epochs.insert(scope("lin"), 1);
            cloud.active_scope = Some(scope("lin"));
            cloud.servers.push(affine_client::ServerEntry {
                id: "selfhosted-default".into(),
                base_url: origin().as_str().into(),
                is_self_hosted: true,
                built_in: false,
                capabilities: Some(affine_client::remote::ServerCapabilities {
                    deployment: ServerDeployment::Selfhosted,
                    has_payment: false,
                    has_selfhosted_oss: false,
                    has_selfhosted_pro: false,
                }),
                captcha_required: Some(false),
                oauth_providers: None,
                config: None,
            });
        });
        shell
    }

    fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        // Each step renders the shell again, as an input or an answer would.
        let result = self.app.update(|cx| {
            (self.handle)
                .update(cx, |view, window, cx| {
                    let result = f(view, window, cx);
                    cx.notify();
                    result
                })
                .expect("desktop view")
        });
        self.platform.run_until_parked();
        self.window.request_frame();
        result
    }

    /// Read the administrator flag and open the dialog.
    fn open(&self) {
        self.update(|view, _, cx| view.read_admin_viewer(scope("lin"), cx));
        self.update(|view, _, cx| view.open_admin_panel(cx));
    }

    fn open_now(&self) -> bool {
        self.update(|view, _, _| {
            view.state.modal == Some(DesktopModal::Admin) && view.admin.session.is_some()
        })
    }

    /// Click the element `id`, after scrolling the page of the dialog until it shows.
    fn click(&self, id: &str) {
        for _ in 0..20 {
            let (bounds, modal) = self.update(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let bounds = elements.get(id).unwrap_or_else(|| panic!("no {id}")).bounds;
                (
                    bounds,
                    elements
                        .get(super::view::MODAL_ID)
                        .map(|modal| modal.bounds),
                )
            });
            let center = point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            );
            let step = modal.and_then(|modal| {
                let (top, bottom) = (modal.y + 24.0, modal.y + modal.height - 24.0);
                let y = bounds.y + bounds.height / 2.0;
                let page = point(
                    px(modal.x + modal.width - 80.0),
                    px(modal.y + modal.height / 2.0),
                );
                (y > bottom)
                    .then_some((page, -240.0))
                    .or((y < top).then_some((page, 240.0)))
            });
            let Some((page, delta)) = step else {
                self.window.simulate_click(center);
                self.platform.run_until_parked();
                self.window.request_frame();
                return;
            };
            self.window
                .dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: page,
                    pressed_button: None,
                    modifiers: ui::Modifiers::default(),
                }));
            self.window
                .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                    position: page,
                    delta: ui::ScrollDelta::Pixels(point(px(0.0), px(delta))),
                    ..Default::default()
                }));
            self.platform.run_until_parked();
            self.window.request_frame();
        }
        panic!("{id} does not scroll into the dialog");
    }

    fn session<T>(&self, f: impl FnOnce(&mut AdminSession) -> T) -> T {
        self.update(|view, _, _| f(view.admin.session.as_mut().expect("admin session")))
    }

    fn replace_input(&self, id: &str, name: &str, text: &str) {
        self.click(id);
        let utf16_len = self.session(|session| session.value(name).encode_utf16().count());
        let mut window = self.window.clone();
        let mut input = window.take_input_handler().expect("focused input");
        input.replace_text_in_range(Some(0..utf16_len), text);
        window.set_input_handler(input);
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn input_text(&self, id: &str) -> String {
        self.click(id);
        let mut window = self.window.clone();
        let mut input = window.take_input_handler().expect("focused input");
        let text = input
            .text_for_range(0..usize::MAX, &mut None)
            .unwrap_or_default();
        window.set_input_handler(input);
        text
    }

    fn type_into(&self, values: &[(&'static str, &str)]) {
        self.session(|session| {
            for (name, value) in values {
                session.set_field(name, (*value).to_owned());
            }
        });
    }

    /// Type `text` into the focused input, one character for each frame, through the input
    /// handler of the window, as a keyboard does.
    fn type_keys(&self, text: &str) {
        for ch in text.chars() {
            let mut window = self.window.clone();
            let mut input = window.take_input_handler().expect("focused input");
            input.replace_text_in_range(None, &ch.to_string());
            window.set_input_handler(input);
            self.platform.run_until_parked();
            self.window.request_frame();
        }
    }

    /// Paste `text` into the focused input at once.
    fn paste(&self, text: &str) {
        let mut window = self.window.clone();
        let mut input = window.take_input_handler().expect("focused input");
        input.replace_text_in_range(None, text);
        window.set_input_handler(input);
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn clipboard(&self) -> Option<String> {
        self.app
            .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }

    fn press(&self, key: &'static str) {
        self.app.update(|cx| {
            ui::AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(ui::Keystroke::parse(key).unwrap(), cx)
                })
                .unwrap()
        });
        self.platform.run_until_parked();
        self.window.request_frame();
    }
}

#[cfg(test)]
mod cases {
    use super::*;

    #[test]
    fn the_dialog_drops_its_answers_when_its_sign_in_ends() {
        let changes: [(&str, fn(&mut DesktopShellView)); 4] = [
            ("new sign-in", |view| {
                view.cloud.session_epochs.insert(scope("lin"), 2);
            }),
            ("expired session", |view| {
                view.cloud
                    .access
                    .insert(scope("lin"), AccountAccess::ReauthRequired);
            }),
            ("other account", |view| {
                view.cloud.active_scope = Some(scope("ada"))
            }),
            ("settings over it", |view| view.state.open_settings()),
        ];
        for (label, change) in changes {
            let shell = Shell::new();
            shell.open();
            let loaded = shell.update(|view, _, _| {
                let session = view.admin.session.as_ref();
                session
                    .and_then(|session| session.users.as_ref())
                    .map(|page| page.users.len())
            });
            assert_eq!(loaded, Some(2), "{label}");
            assert!(shell.open_now(), "{label}");
            shell.update(|view, _, _| change(view));
            assert!(
                shell.update(|view, _, _| view.admin.session.is_none()),
                "{label}"
            );
            let modal = shell.update(|view, _, _| view.state.modal);
            assert_ne!(modal, Some(DesktopModal::Admin), "{label}");
        }
    }

    #[test]
    fn a_refused_session_closes_the_dialog_and_keeps_the_account_signed_in() {
        for (error, still_admin) in [
            (AdminError::Forbidden, false),
            (AdminError::SessionExpired, false),
        ] {
            let shell = Shell::new();
            shell.update(|view, _, cx| view.read_admin_viewer(scope("lin"), cx));
            shell.server.0.borrow_mut().fail_list = Some(error.clone());
            shell.update(|view, _, cx| view.open_admin_panel(cx));
            assert!(!shell.open_now(), "{error:?}");
            let (admin, access) = shell.update(|view, _, _| {
                (
                    view.cloud.is_server_admin(&scope("lin")),
                    view.cloud.access(&scope("lin")),
                )
            });
            assert_eq!(admin, still_admin, "{error:?}");
            // The account stays signed in: an expired session asks for a new sign-in, never a
            // sign-out.
            assert_ne!(access, AccountAccess::SignedOut, "{error:?}");
        }
    }

    #[test]
    fn escape_closes_the_confirmation_before_the_dialog() {
        let shell = Shell::new();
        shell.open();
        shell.update(|view, window, cx| {
            let target = user("ada", "ada@example.com");
            view.open_account_dialog(AdminDialog::Confirm(Danger::Ban, target), window, cx);
            window.focus(&view.settings_focus, cx);
        });
        shell.press("escape");
        let dialog = shell.update(|view, _, _| {
            view.admin
                .session
                .as_ref()
                .map(|session| session.dialog.is_some())
        });
        assert_eq!(dialog, Some(false));
        assert!(shell.open_now());
        shell.press("escape");
        assert!(!shell.open_now());
    }

    #[test]
    fn a_ban_waits_for_the_typed_email_of_its_account() {
        let shell = Shell::new();
        shell.open();
        shell.update(|view, window, cx| {
            let target = user("ada", "ada@example.com");
            view.open_account_dialog(AdminDialog::Confirm(Danger::Ban, target), window, cx);
        });
        for (typed, sent) in [("ada@example.co", false), ("ada@example.com", true)] {
            shell.update(|view, _, _| {
                let session = view.admin.session.as_mut().unwrap();
                session.form.insert("confirm.email", typed.into());
            });
            let bounds = shell.update(|_, window, _| {
                window.frame_snapshot().elements["desktop.admin.dialog.submit"].bounds
            });
            shell.window.simulate_click(point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            ));
            shell.platform.run_until_parked();
            shell.window.request_frame();
            let banned = shell
                .server
                .0
                .borrow()
                .calls
                .iter()
                .any(|call| call == "ban_user ada");
            assert_eq!(banned, sent, "{typed}");
        }
    }

    #[test]
    fn a_full_license_blocks_new_accounts() {
        let shell = Shell::new();
        shell.server.0.borrow_mut().seat_limit = Some(2);
        shell.open();
        assert!(shell.update(|view, _, _| view.admin.session.as_ref().unwrap().seats_full()));
        let bounds = shell.update(|_, window, _| {
            window.frame_snapshot().elements["desktop.admin.accounts.add"].bounds
        });
        shell.window.simulate_click(point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        ));
        shell.platform.run_until_parked();
        let dialog = shell.update(|view, _, _| view.admin.session.as_ref().unwrap().dialog.clone());
        assert_eq!(dialog, None);
    }

    struct Probe;

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child("probe")
        }
    }

    #[test]
    fn contributed_pages_show_switch_and_drop_their_views_with_the_scope() {
        let shell = Shell::new();
        let builds = Rc::new(RefCell::new(Vec::new()));
        let seen = builds.clone();
        shell.update(|view, _, _| {
            for id in ["contrib.admin.audit", "contrib.other", "audit"] {
                let seen = seen.clone();
                view.admin.add_page(AdminPage {
                    id,
                    label: "Audit",
                    label_in: None,
                    icon: icons::INFORMATION,
                    visible: None,
                    build: Rc::new(move |scope, app| {
                        seen.borrow_mut().push(scope.account.user_id.clone());
                        AnyView::from(app.new(|_| Probe))
                    }),
                });
            }
        });
        assert_eq!(shell.update(|view, _, _| view.admin.pages.len()), 1);
        shell.open();
        let nav = shell.update(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            (
                elements
                    .get("desktop.admin.nav.4")
                    .map(|nav| nav.text.clone()),
                elements.contains_key("desktop.admin.nav.5"),
            )
        });
        assert_eq!(nav, (Some(Some("Audit".into())), false));
        shell.update(|view, _, cx| {
            view.select_admin_tab(AdminTab::Contributed("contrib.admin.audit"), cx)
        });
        shell.update(|_, _, _| {});
        assert_eq!(builds.borrow().as_slice(), ["lin"]);
        assert_eq!(shell.update(|view, _, _| view.admin.views.len()), 1);
        shell.update(|view, _, _| {
            view.cloud.session_epochs.insert(scope("lin"), 2);
        });
        assert_eq!(shell.update(|view, _, _| view.admin.views.len()), 0);
        assert!(!shell.open_now());
    }

    #[test]
    fn a_new_self_hosted_server_opens_setup_in_place_of_the_sign_in() {
        for needs_setup in [true, false] {
            let shell = Shell::new();
            shell.server.0.borrow_mut().needs_setup = needs_setup;
            shell.update(|view, _, cx| {
                view.cloud.dialog = Some(CloudDialog::SignIn {
                    origin: origin(),
                    required_scope: None,
                    step: SignInStep::Idle,
                    methods: Vec::new(),
                    email: String::new(),
                    oauth_error: false,
                    server_draft: None,
                });
                view.check_admin_setup(cx);
            });
            let target = shell.update(|view, _, _| {
                view.admin
                    .session
                    .as_ref()
                    .map(|session| session.target.clone())
            });
            let expected = needs_setup.then(|| AdminTarget::Setup { origin: origin() });
            assert_eq!(target, expected, "{needs_setup}");
            let sign_in_open = shell.update(|view, _, _| view.cloud.dialog.is_some());
            assert_eq!(sign_in_open, !needs_setup, "{needs_setup}");
        }
    }

    #[test]
    fn account_changes_send_their_requests_and_copy_the_reset_link() {
        type Step = fn(&Shell);
        let cases: [(&str, Step, &str); 4] = [
            (
                "add",
                |shell| {
                    shell.click("desktop.admin.accounts.add");
                    let values = [
                        ("add.email", "new@example.com"),
                        ("add.password", "pw secret"),
                    ];
                    shell.type_into(&values);
                    shell.click("desktop.admin.dialog.submit");
                },
                "create_user new@example.com pw secret",
            ),
            (
                "edit",
                |shell| {
                    shell.click("desktop.admin.accounts.edit");
                    shell.type_into(&[("edit.name", "Ada L")]);
                    shell.click("desktop.admin.dialog.submit");
                },
                "update_user ada Some(\"Ada L\") None",
            ),
            (
                "make admin",
                |shell| shell.click("desktop.admin.accounts.admin"),
                "set_admin ada true",
            ),
            (
                "reset link",
                |shell| shell.click("desktop.admin.accounts.reset_link"),
                "password_reset_link ada",
            ),
        ];
        for (label, step, call) in cases {
            let shell = Shell::new();
            shell.open();
            shell.click("desktop.admin.accounts.row.1");
            step(&shell);
            assert!(
                shell.server.calls().iter().any(|made| made == call),
                "{label}: {:?}",
                shell.server.calls()
            );
            let (dialog, form, notice) = shell.session(|session| {
                (
                    session.dialog.clone(),
                    session.form.clone(),
                    session.notice.clone(),
                )
            });
            assert_eq!(dialog, None, "{label}");
            assert!(form.is_empty(), "{label}");
            let copied = shell.clipboard();
            if label == "reset link" {
                assert_eq!(notice, Some(AdminNotice::LinkCopied));
                assert_eq!(
                    copied.as_deref(),
                    Some("https://affine.example.com/reset/ada")
                );
            } else {
                assert_eq!(notice, Some(AdminNotice::Saved), "{label}");
                assert_eq!(copied, None, "{label}");
            }
        }
    }

    #[test]
    fn an_unchanged_edit_sends_nothing() {
        let shell = Shell::new();
        shell.open();
        shell.click("desktop.admin.accounts.row.1");
        shell.click("desktop.admin.accounts.edit");
        shell.click("desktop.admin.dialog.submit");
        assert!(
            !shell
                .server
                .calls()
                .iter()
                .any(|call| call.starts_with("update_user"))
        );
        assert!(shell.session(|session| session.dialog.is_some()));
    }

    #[test]
    fn import_uses_the_default_password_lengths_and_creates_the_valid_rows() {
        let shell = Shell::new();
        shell.open();
        // The server reports no password lengths: the page shows no error and still imports.
        let (limits, notice, error) = shell.session(|session| {
            (
                session.limits,
                session.notice.clone(),
                session.users_error.clone(),
            )
        });
        assert_eq!(limits, Some(DEFAULT_PASSWORD_LIMITS));
        assert_eq!((notice, error), (None, None));
        shell.click("desktop.admin.accounts.import");
        let draft = shell.session(|session| (session.open, session.draft));
        let csv = "Username,Email,Password\r\nA,a@example.com,longenough\r\nB,bad,\r\n";
        let rows = |shell: &Shell| {
            shell.session(|session| match &session.dialog {
                Some(AdminDialog::Import {
                    rows, unreadable, ..
                }) => (rows.len(), *unreadable),
                other => panic!("{other:?}"),
            })
        };
        shell.update(|view, _, cx| {
            view.read_import_file(draft, Ok(Some(csv.as_bytes().to_vec())), cx)
        });
        assert_eq!(rows(&shell), (2, false));
        // A canceled picker keeps the rows; a file that cannot be read shows as unreadable.
        shell.update(|view, _, cx| view.read_import_file(draft, Ok(None), cx));
        assert_eq!(rows(&shell), (2, false));
        shell.update(|view, _, cx| view.read_import_file(draft, Ok(Some(vec![0xff, 0xfe])), cx));
        assert_eq!(rows(&shell), (0, true));
        shell.update(|view, _, cx| {
            view.read_import_file(draft, Ok(Some(csv.as_bytes().to_vec())), cx)
        });
        shell.click("desktop.admin.dialog.submit");
        assert!(
            shell
                .server
                .calls()
                .contains(&"import_users a@example.com".to_owned())
        );
        let outcomes = shell.session(|session| match &session.dialog {
            Some(AdminDialog::Import { outcomes, .. }) => outcomes.as_ref().map(Vec::len),
            _ => None,
        });
        assert_eq!(outcomes, Some(1));
    }

    #[test]
    fn setup_creates_the_first_admin_and_signs_in_with_its_email() {
        let shell = Shell::new();
        shell.server.0.borrow_mut().needs_setup = true;
        shell.update(|view, _, cx| {
            view.cloud.dialog = Some(sign_in_dialog(String::new()));
            view.check_admin_setup(cx);
        });
        shell.type_into(&[
            ("setup.email", "first@example.com"),
            ("setup.password", "first secret"),
        ]);
        shell.click("desktop.admin.setup.submit");
        assert!(
            shell
                .server
                .calls()
                .contains(&"create_initial_admin first@example.com first secret".to_owned())
        );
        let (created, form) =
            shell.session(|session| (session.created.clone(), session.form.clone()));
        assert_eq!(created.as_deref(), Some("first@example.com"));
        assert!(form.is_empty(), "the password leaves the form");
        shell.server.0.borrow_mut().needs_setup = false;
        shell.click("desktop.admin.setup.sign_in");
        let (modal, email) = shell.update(|view, _, _| {
            let email = match &view.cloud.dialog {
                Some(CloudDialog::SignIn { email, .. }) => Some(email.clone()),
                _ => None,
            };
            (view.state.modal, email)
        });
        assert_eq!(modal, None);
        assert_eq!(email.as_deref(), Some("first@example.com"));
    }

    #[test]
    fn an_answer_of_an_earlier_opening_changes_nothing() {
        let shell = Shell::new();
        shell.open();
        shell.click("desktop.admin.accounts.row.1");
        shell.server.hold(true);
        shell.click("desktop.admin.accounts.reset_link");
        let earlier = shell.session(|session| (session.open, session.draft));
        shell.update(|view, window, cx| view.dismiss_modal(window, cx));
        shell.update(|view, _, cx| view.open_admin_panel(cx));
        shell.server.hold(false);
        shell.update(|_, _, _| {});
        assert_eq!(shell.clipboard(), None);
        assert_eq!(shell.session(|session| session.notice.clone()), None);
        shell.click("desktop.admin.accounts.import");
        let csv = b"Username,Email,Password\nA,a@example.com,\n".to_vec();
        shell.update(|view, _, cx| view.read_import_file(earlier, Ok(Some(csv)), cx));
        let rows = shell.session(|session| match &session.dialog {
            Some(AdminDialog::Import { rows, .. }) => rows.len(),
            _ => usize::MAX,
        });
        assert_eq!(rows, 0);
    }

    #[test]
    fn the_dialog_enters_on_the_modal_curve_and_shows_at_once_without_motion() {
        let shell = Shell::new();
        shell.update(|view, _, cx| view.read_admin_viewer(scope("lin"), cx));
        crate::motion::modal_enter_tests::EnterProbe {
            platform: &shell.platform,
            app: &shell.app,
            handle: &shell.handle,
            window: &shell.window,
            card: crate::admin_modal::view::MODAL_ID,
            title: Some("desktop.admin.title"),
            open: &|view, _, cx| view.open_admin_panel(cx),
            close: &|view, window, cx| view.dismiss_modal(window, cx),
        }
        .check("admin");
    }

    #[test]
    fn the_seats_count_every_account_whatever_the_search() {
        let shell = Shell::new();
        shell.server.0.borrow_mut().seat_limit = Some(2);
        shell.open();
        shell.update(|view, _, cx| view.search_admin_users("ada".into(), cx));
        let (shown, used, full) = shell.session(|session| {
            let shown = session.users.as_ref().map(|page| page.total_count);
            (shown, session.used_seats, session.seats_full())
        });
        assert_eq!((shown, used, full), (Some(1), Some(2), true));
        for id in [
            "desktop.admin.accounts.add",
            "desktop.admin.accounts.import",
        ] {
            shell.click(id);
            assert_eq!(
                shell.session(|session| session.dialog.clone()),
                None,
                "{id}"
            );
        }
    }

    #[test]
    fn a_change_that_empties_the_last_page_shows_the_page_before() {
        let shell = Shell::new();
        shell.server.0.borrow_mut().users = (0..21)
            .map(|index| user(&format!("u{index}"), &format!("u{index}@example.com")))
            .collect();
        shell.open();
        shell.update(|view, _, cx| view.page_admin_users(20, cx));
        let last = shell.session(|session| session.users.as_ref().map(|page| page.users.len()));
        assert_eq!(last, Some(1));
        shell.update(|view, window, cx| {
            let target = user("u20", "u20@example.com");
            view.open_account_dialog(AdminDialog::Confirm(Danger::Delete, target), window, cx);
        });
        shell.type_into(&[("confirm.email", "u20@example.com")]);
        shell.click("desktop.admin.dialog.submit");
        let (offset, shown) = shell.session(|session| {
            (
                session.offset,
                session.users.as_ref().map(|page| page.users.len()),
            )
        });
        assert_eq!((offset, shown), (0, Some(20)));
    }

    /// Open the dialog on the `Settings` page, with the form that the settings read started.
    fn open_settings(shell: &Shell) {
        shell.open();
        shell.update(|view, _, cx| view.select_admin_tab(AdminTab::Settings, cx));
    }

    fn calls_with(shell: &Shell, prefix: &str) -> Vec<String> {
        (shell.server.calls().into_iter())
            .filter(|call| call.starts_with(prefix))
            .collect()
    }

    #[test]
    fn settings_saves_send_only_changed_groups_and_drop_the_secrets() {
        let shell = Shell::new();
        open_settings(&shell);
        let name = shell.session(|session| session.value("basics.name"));
        assert_eq!(name, "Notes", "the read starts the draft");
        // The prefilled form changes nothing, so its buttons send nothing.
        shell.click("desktop.admin.settings.basics.save");
        shell.click("desktop.admin.settings.mailer.check");
        assert_eq!(calls_with(&shell, "apply"), Vec::<String>::new());
        assert_eq!(calls_with(&shell, "validate"), Vec::<String>::new());
        let reads = calls_with(&shell, "settings").len();
        shell.type_into(&[("basics.name", "Team notes")]);
        shell.click("desktop.admin.settings.basics.check");
        shell.click("desktop.admin.settings.basics.save");
        let basics = "Basics(ServerBasicsPatch { name: Some(Some(\"Team notes\")), external_url: None, hosts: None })";
        assert_eq!(
            calls_with(&shell, "validate"),
            [format!("validate {basics}")]
        );
        assert_eq!(calls_with(&shell, "apply"), [format!("apply {basics}")]);
        assert_eq!(
            calls_with(&shell, "settings").len(),
            reads + 1,
            "a save reads the settings again"
        );
        let basics_draft = shell.session(|session| session.draft_for("basics.name"));
        let mailer_pw_draft = shell.session(|session| session.draft_for("mailer.password"));
        shell.click("desktop.admin.field.basics.name");
        shell.type_into(&[
            ("mailer.password", "smtp-secret"),
            ("storage.secret", "s3-secret"),
        ]);
        shell.click("desktop.admin.settings.mailer.save");
        let applied = calls_with(&shell, "apply");
        assert!(
            applied[1].contains("password: Some(\"<redacted>\")"),
            "{applied:?}"
        );
        assert!(!applied.concat().contains("secret\""), "{applied:?}");
        let (form, notice, basics_draft_after, mailer_pw_draft_after) = shell.session(|session| {
            (
                session.form.clone(),
                session.notice.clone(),
                session.draft_for("basics.name"),
                session.draft_for("mailer.password"),
            )
        });
        assert!(!form.contains_key("mailer.password"));
        assert_eq!(
            form.get("storage.secret").map(String::as_str),
            Some("s3-secret"),
            "cross-group secret draft stays"
        );
        assert_eq!(notice, Some(AdminNotice::HotApplied));
        assert!(
            mailer_pw_draft_after > mailer_pw_draft,
            "submitted group secret input gets a new draft key"
        );
        assert_eq!(
            basics_draft_after, basics_draft,
            "other inputs keep their draft key and focus"
        );
        shell.type_keys("!");
        assert_eq!(
            shell.session(|session| session.value("basics.name")),
            "Notes!"
        );
        // Another page drops every value of the form.
        shell.type_into(&[("oauth.secret", "client-secret")]);
        shell.update(|view, _, cx| view.select_admin_tab(AdminTab::About, cx));
        assert!(shell.session(|session| session.form.is_empty()));
    }

    #[test]
    fn settings_issues_show_at_their_fields() {
        let shell = Shell::new();
        open_settings(&shell);
        // The client refuses the lengths itself and sends nothing.
        shell.type_into(&[("access.min", "40")]);
        shell.click("desktop.admin.settings.access.save");
        assert_eq!(calls_with(&shell, "apply"), Vec::<String>::new());
        let shown = |shell: &Shell| {
            shell.update(|_, window, _| {
                (window.frame_snapshot().elements.iter())
                    .filter(|(id, _)| id.starts_with("desktop.admin.issue"))
                    .filter_map(|(_, element)| element.text.clone())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(shown(&shell), ["The minimum must be below the maximum."]);
        let reads = calls_with(&shell, "settings").len();
        // The server refuses a field with its own text.
        let refused = ValidationIssue {
            field: AdminField::SmtpHost,
            reason: IssueReason::Server("unknown host".into()),
        };
        shell.server.0.borrow_mut().outcome = Some(ConfigOutcome::Invalid(vec![refused.clone()]));
        shell.type_into(&[("access.min", "8"), ("mailer.host", "smtp.invalid")]);
        shell.click("desktop.admin.settings.mailer.save");
        let (issues, notice) =
            shell.session(|session| (session.issues.clone(), session.notice.clone()));
        assert_eq!(
            (issues, notice),
            (vec![refused], Some(AdminNotice::Invalid))
        );
        assert_eq!(shown(&shell), ["unknown host"]);
        assert_eq!(
            calls_with(&shell, "settings").len(),
            reads,
            "a refused save keeps the draft"
        );
    }

    #[test]
    fn a_test_email_waits_for_the_stored_password_and_tells_whether_the_mail_server_took_it() {
        for (failure, notice) in [
            (None, AdminNotice::MailSent),
            (
                Some(AdminError::MailDeliveryFailed),
                AdminNotice::Failed(AdminError::MailDeliveryFailed),
            ),
        ] {
            let shell = Shell::new();
            shell.server.0.borrow_mut().fail_mail = failure;
            open_settings(&shell);
            // The server holds a password and sends no test email without it.
            shell.click("desktop.admin.settings.mailer.test");
            assert_eq!(calls_with(&shell, "test_email"), Vec::<String>::new());
            shell.type_into(&[("mailer.password", "smtp-secret")]);
            shell.click("desktop.admin.settings.mailer.test");
            assert_eq!(
                calls_with(&shell, "test_email"),
                ["test_email smtp.example.com"]
            );
            assert_eq!(
                shell.session(|session| session.notice.clone()),
                Some(notice)
            );
        }
    }

    #[test]
    fn signing_key_changes_wait_for_their_confirmation() {
        let shell = Shell::new();
        shell.server.0.borrow_mut().keys = SigningKeysSummary {
            keys: vec![signing_key("k2", true), signing_key("k1", false)],
        };
        shell.open();
        shell.update(|view, _, cx| view.select_admin_tab(AdminTab::SigningKeys, cx));
        type Step = fn(&Shell);
        let cases: [(Step, AdminDialog, &str, &[&str]); 2] = [
            (
                |shell| shell.click("desktop.admin.keys.rotate"),
                AdminDialog::RotateKey("k2".into()),
                "rotate k2",
                &["new", "k2", "k1"],
            ),
            (
                |shell| shell.click("desktop.admin.keys.delete-2"),
                AdminDialog::DeleteKey("k1".into()),
                "delete_key k1",
                &["new", "k2"],
            ),
        ];
        for (open, dialog, call, ids) in cases {
            open(&shell);
            assert_eq!(
                shell.session(|session| session.dialog.clone()),
                Some(dialog)
            );
            assert!(!shell.server.calls().contains(&call.to_owned()), "{call}");
            shell.click("desktop.admin.dialog.submit");
            assert!(shell.server.calls().contains(&call.to_owned()), "{call}");
            let shown = shell.session(|session| {
                let keys = session.keys.as_ref().map(|keys| keys.keys.clone());
                (keys.unwrap_or_default().into_iter())
                    .map(|key| key.id)
                    .collect::<Vec<_>>()
            });
            assert_eq!(shown, ids, "{call}");
            assert_eq!(shell.session(|session| session.dialog.clone()), None);
        }
    }

    #[test]
    fn a_full_list_answered_after_a_search_still_counts_the_seats() {
        let shell = Shell::new();
        {
            let mut server = shell.server.0.borrow_mut();
            server.users = (0..20)
                .map(|index| user(&format!("u{index}"), &format!("u{index}@example.com")))
                .collect();
            server.seat_limit = Some(20);
        }
        shell.update(|view, _, cx| view.read_admin_viewer(scope("lin"), cx));
        shell.server.hold(true);
        shell.update(|view, _, cx| view.open_admin_panel(cx));
        shell.update(|view, _, cx| view.search_admin_users("u19".into(), cx));
        shell.server.hold(false);
        shell.update(|_, _, _| {});
        let (shown, seats) = shell.session(|session| {
            let shown = session.users.as_ref().map(|page| page.users.len());
            (shown, session.used_seats.zip(session.seat_limit))
        });
        assert_eq!((shown, seats), (Some(1), Some((20, 20))));
        for id in [
            "desktop.admin.accounts.add",
            "desktop.admin.accounts.import",
        ] {
            shell.click(id);
            assert_eq!(
                shell.session(|session| session.dialog.clone()),
                None,
                "{id}"
            );
        }
    }

    #[test]
    fn a_dialog_over_a_page_takes_the_keyboard_escape_and_a_press_beside_it() {
        let shell = Shell::new();
        shell.open();
        shell.click("desktop.admin.accounts.add");
        shell.click("desktop.admin.field.add.email");
        // The shell keeps the focus in the dialog from frame to frame, so each key lands.
        shell.type_keys("new@example.com");
        let typed = shell.session(|session| session.value("add.email"));
        assert_eq!(typed, "new@example.com");
        let dialog_open = |shell: &Shell| shell.session(|session| session.dialog.is_some());
        type Step = fn(&Shell);
        let steps: [(&str, Step); 2] = [
            ("escape", |shell| shell.press("escape")),
            ("press beside", |shell| {
                shell.window.simulate_click(point(px(40.0), px(760.0)));
                shell.platform.run_until_parked();
                shell.window.request_frame();
            }),
        ];
        for (label, step) in steps {
            for busy in [true, false] {
                shell.update(|view, window, cx| {
                    let dialog = AdminDialog::Add;
                    view.open_account_dialog(dialog, window, cx);
                    window.focus(&view.settings_focus, cx);
                });
                shell.session(|session| session.busy = busy);
                step(&shell);
                // A running change keeps its dialog; otherwise only the dialog closes.
                assert_eq!(dialog_open(&shell), busy, "{label} busy={busy}");
                assert!(shell.open_now(), "{label} busy={busy}");
                shell.session(|session| session.busy = false);
                shell.update(|view, _, cx| view.close_account_dialog(cx));
            }
        }
    }

    #[test]
    fn app_tab_commands_keep_the_admin_form_and_its_running_request() {
        let shell = Shell::new();
        let is_mac = shell.update(|view, _, cx| {
            for _ in 0..3 {
                view.state.open_app_tab(crate::DocViewMode::Page);
            }
            let split = &mut view.state.split;
            assert!(split.close_app_tab(split.panes[0].active_tab().id));
            cx.platform_info().is_mac()
        });
        shell.open();
        shell.click("desktop.admin.accounts.add");
        shell.click("desktop.admin.field.add.email");
        shell.paste("new@example.com");
        let primary = |mac, other| if is_mac { mac } else { other };
        for busy in [false, true] {
            if busy {
                shell.type_into(&[("add.password", "test password")]);
                shell.server.hold(true);
                shell.click("desktop.admin.dialog.submit");
                assert_eq!(calls_with(&shell, "create_user").len(), 1);
                shell.update(|_, _, _| {});
            }
            let (focus, tab, tabs) = shell.update(|view, window, cx| {
                let pane = &view.state.split.panes[0];
                let focus = window.focused(cx);
                assert!(view.settings_focus.contains_focused(window, cx));
                (focus, pane.active_tab().id, pane.tabs.len())
            });
            assert!(shell.session(|session| session.busy == busy));
            shell.update(|view, window, cx| {
                assert!(!view.open_app_tab_from_menu(window, cx));
                assert!(!view.reopen_app_tab_from_menu(window, cx));
                assert!(!view.cycle_app_tab_from_menu(true, window, cx));
                assert!(!view.cycle_app_tab_from_menu(false, window, cx));
                assert!(view.close_view(window, cx));
                assert_eq!(window.focused(cx), focus, "menu, busy={busy}");
            });
            for key in [
                primary("cmd-t", "ctrl-t"),
                primary("cmd-shift-t", "ctrl-shift-t"),
                "ctrl-tab",
                "ctrl-shift-tab",
                primary("cmd-1", "ctrl-1"),
                primary("cmd-w", "ctrl-w"),
            ] {
                shell.press(key);
                shell.update(|_, window, cx| {
                    assert_eq!(window.focused(cx), focus, "{key}, busy={busy}");
                });
            }
            shell.update(|view, window, cx| {
                let pane = &view.state.split.panes[0];
                assert_eq!(pane.tabs.len(), tabs);
                assert_eq!(pane.active_tab().id, tab);
                assert_eq!(window.focused(cx), focus);
            });
            assert!(shell.open_now());
            assert_eq!(
                shell.session(|session| session.value("add.email")),
                "new@example.com"
            );
        }
        shell.server.hold(false);
        shell.update(|_, _, _| {});
        assert_eq!(
            shell.session(|session| (session.busy, session.notice.clone())),
            (false, Some(AdminNotice::Saved))
        );
    }

    #[test]
    fn a_pasted_apple_key_keeps_its_line_breaks() {
        let shell = Shell::new();
        open_settings(&shell);
        shell.click("desktop.admin.settings.oauth.apple");
        shell.click("desktop.admin.field.oauth.apple_p8");
        let pem = "-----BEGIN PRIVATE KEY-----\nMIGT\nAgEA\n-----END PRIVATE KEY-----";
        shell.paste(pem);
        assert_eq!(
            shell.session(|session| session.value("oauth.apple_p8")),
            pem
        );
    }

    #[test]
    fn a_settings_read_after_a_save_keeps_the_edits_of_the_other_groups() {
        let shell = Shell::new();
        open_settings(&shell);
        shell.click("desktop.admin.settings.storage.s3");
        shell.click("desktop.admin.settings.oauth.github");
        shell.type_into(&[
            ("mailer.host", "smtp.edited.example.com"),
            ("basics.name", "Team notes"),
        ]);
        // Another administrator changed the external URL meanwhile.
        let mut changed = settings();
        changed.basics.name = Some("Team notes".into());
        changed.basics.external_url = "https://new.example.com".into();
        shell.server.0.borrow_mut().settings = Some(changed);
        shell.server.hold(true);
        shell.click("desktop.admin.settings.basics.save");
        // An edit while the save runs stays too.
        shell.type_into(&[("mailer.port", "2525")]);
        shell.server.hold(false);
        shell.update(|_, _, _| {});
        let form = shell.session(|session| session.form.clone());
        for (name, value) in [
            ("basics.name", "Team notes"),
            ("basics.url", "https://new.example.com"),
            ("mailer.host", "smtp.edited.example.com"),
            ("mailer.port", "2525"),
            ("storage.kind", "s3"),
            ("oauth.provider", "1"),
        ] {
            assert_eq!(form.get(name).map(String::as_str), Some(value), "{name}");
        }
    }

    #[test]
    fn an_edit_or_another_kind_drops_the_issues_that_it_answers() {
        let shell = Shell::new();
        open_settings(&shell);
        shell.type_into(&[("access.min", "40")]);
        shell.click("desktop.admin.settings.access.save");
        assert_eq!(shell.session(|session| session.issues.len()), 1);
        shell.click("desktop.admin.field.access.min");
        shell.paste("0");
        // `400` is still refused by the client, but the issue waits for the next check.
        let (issues, notice) =
            shell.session(|session| (session.issues.clone(), session.notice.clone()));
        assert_eq!((issues, notice), (Vec::new(), None));
        shell.click("desktop.admin.settings.storage.save");
        let refused = shell.session(|session| session.issues.clone());
        assert!(
            refused
                .iter()
                .any(|issue| issue.field == AdminField::StorageBucket),
            "{refused:?}"
        );
        shell.click("desktop.admin.settings.storage.r2");
        let (issues, notice) =
            shell.session(|session| (session.issues.clone(), session.notice.clone()));
        assert_eq!((issues, notice), (Vec::new(), None));
    }

    #[test]
    fn a_failed_save_drops_only_its_group_secrets_and_keeps_cross_group_drafts() {
        let shell = Shell::new();
        shell.server.0.borrow_mut().fail_apply = Some(AdminError::TransientNetwork);
        open_settings(&shell);
        shell.type_into(&[
            ("mailer.password", "smtp-secret"),
            ("oauth.secret", "client-secret"),
            ("basics.name", "Team notes"),
        ]);
        shell.click("desktop.admin.settings.mailer.save");
        let (form, notice) =
            shell.session(|session| (session.form.clone(), session.notice.clone()));
        assert!(!form.contains_key("mailer.password"));
        assert_eq!(
            form.get("oauth.secret").map(String::as_str),
            Some("client-secret")
        );
        assert_eq!(
            form.get("basics.name").map(String::as_str),
            Some("Team notes")
        );
        assert_eq!(
            notice,
            Some(AdminNotice::Failed(AdminError::TransientNetwork))
        );
    }

    #[test]
    fn settings_cancel_shows_only_for_dirty_groups_and_discards_only_its_group() {
        let shell = Shell::new();
        open_settings(&shell);
        let cancel_ids = |shell: &Shell| {
            shell.update(|_, window, _| {
                (window.frame_snapshot().elements.keys())
                    .filter(|id| {
                        id.starts_with("desktop.admin.settings.") && id.ends_with(".cancel")
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
        };
        assert!(cancel_ids(&shell).is_empty());

        shell.type_into(&[
            ("access.min", "40"),
            ("mailer.host", "smtp.dirty.example.com"),
        ]);
        assert_eq!(
            cancel_ids(&shell),
            [
                "desktop.admin.settings.access.cancel",
                "desktop.admin.settings.mailer.cancel"
            ]
        );
        shell.click("desktop.admin.settings.access.save");
        assert!(!shell.session(|session| session.issues.is_empty()));

        shell.click("desktop.admin.settings.access.cancel");
        assert_eq!(
            shell.session(|session| (
                session.value("access.min"),
                session.value("mailer.host"),
                session.issues.clone(),
                session.notice.clone(),
            )),
            (
                "8".to_owned(),
                "smtp.dirty.example.com".to_owned(),
                Vec::new(),
                None,
            )
        );
        assert_eq!(cancel_ids(&shell), ["desktop.admin.settings.mailer.cancel"]);

        shell.click("desktop.admin.settings.storage.s3");
        shell.type_into(&[("storage.bucket", "blobs")]);
        assert_eq!(
            cancel_ids(&shell),
            [
                "desktop.admin.settings.mailer.cancel",
                "desktop.admin.settings.storage.cancel"
            ]
        );
        shell.click("desktop.admin.settings.storage.cancel");
        assert_eq!(
            shell.session(|session| (
                session.value("storage.kind"),
                session.value("storage.bucket")
            )),
            ("local".to_owned(), String::new())
        );
        assert_eq!(cancel_ids(&shell), ["desktop.admin.settings.mailer.cancel"]);

        // Switching OAuth provider alone does not mark the group dirty; Cancel keeps provider.
        shell.click("desktop.admin.settings.oauth.github");
        assert_eq!(cancel_ids(&shell), ["desktop.admin.settings.mailer.cancel"]);
        shell.type_into(&[("oauth.client_id", "gh-client")]);
        assert_eq!(
            cancel_ids(&shell),
            [
                "desktop.admin.settings.mailer.cancel",
                "desktop.admin.settings.oauth.cancel"
            ]
        );
        shell.click("desktop.admin.settings.oauth.cancel");
        assert_eq!(
            shell.session(|session| (
                session.value("oauth.provider"),
                session.value("oauth.client_id"),
            )),
            ("1".to_owned(), String::new())
        );
        assert_eq!(cancel_ids(&shell), ["desktop.admin.settings.mailer.cancel"]);
    }

    #[test]
    fn save_reread_takes_normalized_value_unless_edited_in_flight_even_back_to_original() {
        let shell = Shell::new();
        open_settings(&shell);

        // 1. Focused SettingsTextInput save path syncs rendered text to server-normalized value.
        let mut normalized = settings();
        normalized.basics.name = Some("Normalized B".into());
        shell.server.0.borrow_mut().settings = Some(normalized);
        shell.replace_input(
            "desktop.admin.field.basics.name",
            "basics.name",
            "  Raw B  ",
        );
        assert_eq!(
            shell.input_text("desktop.admin.field.basics.name"),
            "  Raw B  "
        );
        shell.click("desktop.admin.settings.basics.save");
        assert_eq!(
            shell.session(|session| session.value("basics.name")),
            "Normalized B"
        );
        assert_eq!(
            shell.input_text("desktop.admin.field.basics.name"),
            "Normalized B"
        );

        // 2. Blurred SettingsTextInput whitespace-trimming path ("  Raw B  " -> "Raw B").
        let mut trimmed = settings();
        trimmed.basics.name = Some("Raw B".into());
        shell.server.0.borrow_mut().settings = Some(trimmed);
        shell.replace_input(
            "desktop.admin.field.basics.name",
            "basics.name",
            "  Raw B  ",
        );
        shell.click("desktop.admin.field.basics.url");
        shell.click("desktop.admin.settings.basics.save");
        assert_eq!(shell.input_text("desktop.admin.field.basics.name"), "Raw B");

        // 3. Held reread: user edits field back to original A while reread is in-flight.
        let mut next_server = settings();
        next_server.basics.name = Some("Server B".into());
        shell.server.0.borrow_mut().settings = Some(next_server);
        shell.type_into(&[("basics.name", "Draft B")]);
        shell.server.0.borrow_mut().hold_settings = true;
        shell.click("desktop.admin.settings.basics.save");

        // User edits back to "Raw B" (the pre-save value A) while reread is pending.
        shell.type_into(&[("basics.name", "Raw B")]);
        shell.server.release_settings();
        shell.update(|_, _, _| {});

        assert_eq!(
            shell.session(|session| (
                session.value("basics.name"),
                session
                    .settings
                    .as_ref()
                    .and_then(|s| s.basics.name.clone()),
            )),
            ("Raw B".to_owned(), Some("Server B".to_owned()))
        );
    }

    #[test]
    fn stale_settings_read_is_ignored_and_failed_read_clears_saved_group() {
        let shell = Shell::new();
        open_settings(&shell);

        // 1. Failed settings reread after save clears `settings_read_saved_group`.
        shell.server.0.borrow_mut().fail_settings = Some(AdminError::TransientNetwork);
        shell.type_into(&[("basics.name", "Team notes")]);
        shell.click("desktop.admin.settings.basics.save");
        assert_eq!(
            shell.session(|session| (
                session.settings_error.clone(),
                session.settings_read_saved_group,
            )),
            (Some(AdminError::TransientNetwork), None)
        );
        shell.server.0.borrow_mut().fail_settings = None;

        // 2. Out-of-order stale `Read::Settings` replies (both Ok and Err) are ignored.
        let (target, open, latest_read) =
            shell.session(|session| (session.target.clone(), session.open, session.settings_read));
        let stale_read = latest_read.saturating_sub(1);
        let mut stale_settings = settings();
        stale_settings.basics.name = Some("Stale Server".into());
        shell.update(|view, _, cx| {
            view.finish_read(
                &target,
                open,
                crate::admin_modal::ops::Read::Settings(stale_read),
                Ok(crate::admin_modal::ops::Reply::Settings(stale_settings)),
                cx,
            );
            view.finish_read(
                &target,
                open,
                crate::admin_modal::ops::Read::Settings(stale_read),
                Err(AdminError::QuotaExceeded),
                cx,
            );
        });
        assert_eq!(
            shell.session(|session| (
                session
                    .settings
                    .as_ref()
                    .and_then(|s| s.basics.name.clone()),
                session.settings_error.clone(),
            )),
            (Some("Notes".to_owned()), Some(AdminError::TransientNetwork))
        );
    }

    #[test]
    fn storage_and_provider_saves_send_whole_settings_and_reset_only_saved_providers() {
        let shell = Shell::new();
        let mut read = settings();
        read.oauth = [
            (OAuthProvider::Google, ConfigSource::Environment),
            (OAuthProvider::GitHub, ConfigSource::Database),
        ]
        .into_iter()
        .map(|(provider, source)| OAuthProviderSummary {
            provider,
            configured: true,
            source,
        })
        .collect();
        shell.server.0.borrow_mut().settings = Some(read);
        open_settings(&shell);
        shell.click("desktop.admin.settings.storage.s3");
        shell.type_into(&[
            ("storage.bucket", "blobs"),
            ("storage.region", "us-east-1"),
            ("storage.secret", "s3-secret"),
        ]);
        shell.click("desktop.admin.settings.storage.save");
        // A provider other than Apple sends nothing without its client secret.
        shell.type_into(&[("oauth.client_id", "google-id")]);
        shell.click("desktop.admin.settings.oauth.save");
        // The Google setting comes from the deployment, so it cannot be reset here.
        shell.click("desktop.admin.settings.oauth.remove");
        shell.click("desktop.admin.settings.oauth.github");
        shell.click("desktop.admin.settings.oauth.remove");
        let applied = calls_with(&shell, "apply");
        assert_eq!(applied.len(), 2, "{applied:?}");
        assert!(
            applied[0].starts_with("apply Storage(S3 { bucket: \"blobs\", region: \"us-east-1\"")
        );
        assert!(!applied[0].contains("s3-secret"), "{applied:?}");
        assert_eq!(applied[1], "apply OAuth(Clear(GitHub))");
    }

    fn sign_in_dialog(email: String) -> CloudDialog {
        CloudDialog::SignIn {
            origin: origin(),
            required_scope: None,
            step: SignInStep::Idle,
            methods: Vec::new(),
            email,
            oauth_error: false,
            server_draft: None,
        }
    }

    fn set_server_caps(shell: &Shell, caps: Option<affine_client::remote::ServerCapabilities>) {
        shell.update(|view, _, _| {
            if let Some(entry) = view
                .cloud
                .servers
                .iter_mut()
                .find(|e| e.base_url == origin().as_str())
            {
                entry.capabilities = caps;
            }
        });
    }

    fn has_snap(shell: &Shell, id: &str) -> bool {
        shell.update(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    fn snap_text(shell: &Shell, id: &str) -> Option<String> {
        shell.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get(id)
                .and_then(|el| el.text.clone())
        })
    }

    #[test]
    fn free_oss_admin_gates_mail_delivery_csv_import_and_about_license() {
        let free_oss_caps = affine_client::remote::ServerCapabilities {
            deployment: ServerDeployment::Selfhosted,
            has_payment: false,
            has_selfhosted_oss: true,
            has_selfhosted_pro: false,
        };
        let legacy_027_caps = affine_client::remote::ServerCapabilities {
            deployment: ServerDeployment::Selfhosted,
            has_payment: false,
            has_selfhosted_oss: false,
            has_selfhosted_pro: false,
        };
        let pro_caps = affine_client::remote::ServerCapabilities {
            deployment: ServerDeployment::Selfhosted,
            has_payment: false,
            has_selfhosted_oss: false,
            has_selfhosted_pro: true,
        };

        // 1. Free OSS: SelfhostedOss without SelfhostedPro
        let oss = Shell::new();
        set_server_caps(&oss, Some(free_oss_caps));
        oss.open();
        assert!(
            !has_snap(&oss, "desktop.admin.accounts.import"),
            "free OSS hides CSV import button"
        );
        assert!(has_snap(&oss, "desktop.admin.accounts.add"));
        // Direct open_account_dialog(Import) & admin_write(Import) must be blocked (0 backend calls)
        oss.update(|view, window, cx| {
            view.open_account_dialog(
                AdminDialog::Import {
                    rows: Vec::new(),
                    unreadable: false,
                    outcomes: None,
                },
                window,
                cx,
            );
            view.admin_write(
                crate::admin_modal::ops::Request::Import(vec![NewUser {
                    name: Some("Blocked".into()),
                    email: "blocked@example.com".into(),
                    password: Some("password123".into()),
                }]),
                cx,
            );
        });
        assert!(oss.session(|s| s.dialog.is_none()));
        assert!(
            !oss.server.calls().iter().any(|c| c.starts_with("import")),
            "free OSS must never call import_users: {:?}",
            oss.server.calls()
        );

        // Settings page skips Request::MailDelivery
        oss.update(|view, _, cx| view.select_admin_tab(AdminTab::Settings, cx));
        assert!(
            !oss.server.calls().iter().any(|c| c == "mail_delivery"),
            "free OSS must skip mail_delivery query: {:?}",
            oss.server.calls()
        );

        // About page shows Pro image contact prompt & link instead of commercial license
        oss.update(|view, _, cx| view.select_admin_tab(AdminTab::About, cx));
        assert_eq!(
            snap_text(&oss, "desktop.admin.about.license").as_deref(),
            Some("Contact us for Pro image access")
        );
        assert!(has_snap(&oss, "desktop.admin.about.pro_contact"));

        // 2. Unknown capabilities: fail-closed (no import, no mail_delivery, no license row)
        let unknown = Shell::new();
        set_server_caps(&unknown, None);
        unknown.open();
        assert!(!has_snap(&unknown, "desktop.admin.accounts.import"));
        unknown.update(|view, _, cx| view.select_admin_tab(AdminTab::Settings, cx));
        assert!(!unknown.server.calls().iter().any(|c| c == "mail_delivery"));
        unknown.update(|view, _, cx| view.select_admin_tab(AdminTab::About, cx));
        assert!(!has_snap(&unknown, "desktop.admin.about.license"));
        assert!(!has_snap(&unknown, "desktop.admin.about.pro_contact"));

        // 3. Legacy 0.27.5 (neither flag) and SelfhostedPro both stay ungated
        for caps in [legacy_027_caps, pro_caps] {
            let allowed = Shell::new();
            set_server_caps(&allowed, Some(caps));
            allowed.open();
            assert!(has_snap(&allowed, "desktop.admin.accounts.import"));
            allowed.update(|view, _, cx| view.select_admin_tab(AdminTab::Settings, cx));
            assert!(
                allowed.server.calls().iter().any(|c| c == "mail_delivery"),
                "allowed server queries mail_delivery"
            );
            allowed.update(|view, _, cx| view.select_admin_tab(AdminTab::About, cx));
            assert_eq!(
                snap_text(&allowed, "desktop.admin.about.license").as_deref(),
                Some("No server-wide license")
            );
            assert!(!has_snap(&allowed, "desktop.admin.about.pro_contact"));
        }
    }

    #[test]
    fn about_page_shows_server_license_mode_scope_organization_and_readonly() {
        use affine_client::{
            admin::ServerLicense,
            remote::{LicenseActivationMode, LicenseScopeKind, ServerCapabilities},
        };

        let pro_caps = ServerCapabilities {
            deployment: ServerDeployment::Selfhosted,
            has_payment: false,
            has_selfhosted_oss: false,
            has_selfhosted_pro: true,
        };
        let cases = [
            (
                "embedded_readonly",
                ServerLicense {
                    seat_limit: Some(50),
                    expires_at_ms: Some(1_814_400_000_000),
                    activation_mode: Some(LicenseActivationMode::Embedded),
                    scope: Some(LicenseScopeKind::Instance),
                    organization: Some("Acme Corp".into()),
                    read_only: true,
                },
                &[
                    "Embedded",
                    "Instance",
                    "Read-only",
                    "Acme Corp",
                    "Seats: 50",
                ][..],
            ),
            (
                "offline_file_readonly",
                ServerLicense {
                    seat_limit: Some(25),
                    expires_at_ms: None,
                    activation_mode: Some(LicenseActivationMode::Offline),
                    scope: Some(LicenseScopeKind::Instance),
                    organization: Some("Airgap Lab".into()),
                    read_only: true,
                },
                &[
                    "Offline file",
                    "Instance",
                    "Read-only",
                    "Airgap Lab",
                    "Seats: 25",
                ][..],
            ),
            (
                "online_workspace",
                ServerLicense {
                    seat_limit: Some(15),
                    expires_at_ms: None,
                    activation_mode: Some(LicenseActivationMode::Online),
                    scope: Some(LicenseScopeKind::Workspace),
                    organization: None,
                    read_only: false,
                },
                &["Online", "Workspace", "Seats: 15"][..],
            ),
        ];

        for (label, license, expected_parts) in cases {
            let shell = Shell::new();
            shell.server.0.borrow_mut().about_license = Some(license);
            set_server_caps(&shell, Some(pro_caps));
            shell.open();
            shell.update(|view, _, cx| view.select_admin_tab(AdminTab::About, cx));
            let rendered =
                snap_text(&shell, "desktop.admin.about.license").expect("about license text");
            for part in expected_parts {
                assert!(
                    rendered.contains(part),
                    "{label}: expected {part:?} in {rendered:?}"
                );
            }
            if label == "online_workspace" {
                assert!(
                    !rendered.contains("Read-only"),
                    "{label}: writable online license must not show Read-only"
                );
                assert!(
                    snap_text(&shell, "desktop.admin.about.upgrade").is_some(),
                    "{label}: online license keeps upgrade link"
                );
            } else {
                assert!(
                    snap_text(&shell, "desktop.admin.about.upgrade").is_none(),
                    "{label}: offline or read-only license must hide external upgrade link"
                );
            }
        }

        // Pro loading (about == None) and Pro initial error (about == None, about_error == Some)
        // must both hide the external upgrade link until license state is confirmed.
        let shell = Shell::new();
        set_server_caps(&shell, Some(pro_caps));
        shell.open();
        shell.update(|view, _, cx| {
            view.select_admin_tab(AdminTab::About, cx);
            if let Some(session) = view.admin.session.as_mut() {
                session.about = None;
                session.about_error = None;
            }
            cx.notify();
        });
        assert!(
            snap_text(&shell, "desktop.admin.about.upgrade").is_none(),
            "Pro loading state must hide upgrade link"
        );
        shell.update(|view, _, cx| {
            if let Some(session) = view.admin.session.as_mut() {
                session.about = None;
                session.about_error = Some(AdminError::TransientNetwork);
            }
            cx.notify();
        });
        assert!(
            snap_text(&shell, "desktop.admin.about.upgrade").is_none(),
            "Pro error state must hide upgrade link"
        );
    }

    #[test]
    #[ignore = "writes screenshots"]
    fn admin_oss_vs_pro_screenshots() {
        let out = std::path::PathBuf::from(
            std::env::var("W18P_SHOTS").unwrap_or_else(|_| "w18p-shots".into()),
        );
        std::fs::create_dir_all(&out).expect("screenshot directory");
        for (tag, is_oss) in [("oss", true), ("pro", false)] {
            let shell = Shell::new();
            set_server_caps(
                &shell,
                Some(affine_client::remote::ServerCapabilities {
                    deployment: ServerDeployment::Selfhosted,
                    has_payment: false,
                    has_selfhosted_oss: is_oss,
                    has_selfhosted_pro: !is_oss,
                }),
            );
            shell.open();
            shell.update(|view, _, cx| view.select_admin_tab(AdminTab::About, cx));
            shell.update(|_, window, _| {
                window
                    .render_to_image()
                    .expect("offscreen render")
                    .save(out.join(format!("admin-about-{tag}.png")))
                    .expect("save admin about shot");
            });
            shell.update(|view, _, cx| view.select_admin_tab(AdminTab::Accounts, cx));
            shell.update(|_, window, _| {
                window
                    .render_to_image()
                    .expect("offscreen render")
                    .save(out.join(format!("admin-accounts-{tag}.png")))
                    .expect("save admin accounts shot");
            });
        }
    }
}
