//! The administration dialog end to end on a headless shell: which sign-in its answers belong
//! to, how a refused session closes it, its keys, its contributed pages, and the setup of a new
//! server from the sign-in dialog.

use std::{
    cell::RefCell,
    future::poll_fn,
    rc::Rc,
    task::{Poll, Waker},
};

use affine_client::{
    admin::{
        AdminError, AdminFuture, AdminPort, AdminSettings, AdminSetupPort, AdminUser, AdminViewer,
        ConfigOutcome, ImportOutcome, InitialAdmin, InitialAdminCreated, MailDeliverySummary,
        MailerConfig, NewUser, ServerAbout, ServerSetupStatus, SettingsChange, SigningKeysSummary,
        UserPage, UserPatch, UserQuery, ValidationIssue,
    },
    auth::{AccountAccess, SignInStep},
    remote::ServerDeployment,
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{
    AnyView, AppContext as _, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, IntoElement, ParentElement, Render, Window, WindowBounds, WindowHandle,
    WindowOptions, div, point, px, size,
};
use ui_tokens::{ThemeMode, icons};

use super::{
    AccountDialog, AdminNotice, AdminPage, AdminPorts, AdminSession, AdminTab, AdminTarget, Danger,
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
    /// Holds every answer while it is `true`, with the wakers of the held answers.
    held: bool,
    wakers: Vec<Waker>,
    calls: Vec<String>,
}

#[derive(Clone, Default)]
struct Fake(Rc<RefCell<Server>>);

impl Fake {
    fn call(&self, name: &str) {
        self.0.borrow_mut().calls.push(name.to_owned());
    }

    fn calls(&self) -> Vec<String> {
        self.0.borrow().calls.clone()
    }

    /// `result` once no test holds the answers.
    fn answer<'a, T: 'a>(&self, result: Result<T, AdminError>) -> AdminFuture<'a, T> {
        let server = self.0.clone();
        let mut result = Some(result);
        Box::pin(poll_fn(move |cx| {
            let mut server = server.borrow_mut();
            if server.held {
                server.wakers.push(cx.waker().clone());
                return Poll::Pending;
            }
            Poll::Ready(result.take().unwrap_or(Err(AdminError::Unsupported)))
        }))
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
        self.answer(Err(AdminError::Unsupported))
    }
    fn validate_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a SettingsChange,
    ) -> AdminFuture<'a, Vec<ValidationIssue>> {
        self.answer(Err(AdminError::Unsupported))
    }
    fn apply_settings<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a SettingsChange,
    ) -> AdminFuture<'a, ConfigOutcome> {
        self.answer(Err(AdminError::Unsupported))
    }
    fn send_test_email<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a MailerConfig,
    ) -> AdminFuture<'a, ()> {
        self.answer(Err(AdminError::Unsupported))
    }
    fn mail_delivery_summary<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> AdminFuture<'a, MailDeliverySummary> {
        self.answer(Err(AdminError::Unsupported))
    }
    fn signing_keys<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, SigningKeysSummary> {
        self.answer(Err(AdminError::Unsupported))
    }
    fn rotate_signing_key<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        self.answer(Err(AdminError::Unsupported))
    }
    fn delete_signing_key<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        self.answer(Err(AdminError::Unsupported))
    }
    fn about<'a>(&'a mut self, _: &'a AccountScope) -> AdminFuture<'a, ServerAbout> {
        self.call("about");
        self.answer(Ok(ServerAbout {
            server_version: "0.27.6".into(),
            deployment: Some(ServerDeployment::Selfhosted),
            available_upgrade: None,
            license: None,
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

    fn click(&self, id: &str) {
        let bounds = self.update(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            elements.get(id).unwrap_or_else(|| panic!("no {id}")).bounds
        });
        self.window.simulate_click(point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        ));
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn session<T>(&self, f: impl FnOnce(&mut AdminSession) -> T) -> T {
        self.update(|view, _, _| f(view.admin.session.as_mut().expect("admin session")))
    }

    fn type_into(&self, values: &[(&'static str, &str)]) {
        self.session(|session| {
            for (name, value) in values {
                session.form.insert(name, (*value).to_owned());
            }
        });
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
            view.open_account_dialog(AccountDialog::Confirm(Danger::Ban, target), cx);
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
        shell.update(|view, _, cx| {
            let target = user("ada", "ada@example.com");
            view.open_account_dialog(AccountDialog::Confirm(Danger::Ban, target), cx);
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
                    .get("desktop.admin.nav.2")
                    .map(|nav| nav.text.clone()),
                elements.contains_key("desktop.admin.nav.3"),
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
                Some(AccountDialog::Import {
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
            Some(AccountDialog::Import { outcomes, .. }) => outcomes.as_ref().map(Vec::len),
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
            Some(AccountDialog::Import { rows, .. }) => rows.len(),
            _ => usize::MAX,
        });
        assert_eq!(rows, 0);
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
        shell.update(|view, _, cx| {
            let target = user("u20", "u20@example.com");
            view.open_account_dialog(AccountDialog::Confirm(Danger::Delete, target), cx);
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
}
