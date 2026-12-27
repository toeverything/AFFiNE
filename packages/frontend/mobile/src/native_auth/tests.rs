use super::*;
use crate::{Locale, cloud_actions::HostCheckout, seed_showcase_state};
use affine_client::remote::{RemoteError, RemoteWorkspace};
use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
use ui_tokens::ThemeMode;

#[test]
fn server_features_probe_and_persist_for_active_restored_accounts() {
    assert_startup_probe(PlatformKind::Android, Some(true), true);
}

#[test]
fn server_features_probe_ios_self_hosted_account_without_restore_flag() {
    assert_startup_probe(PlatformKind::Ios, None, false);
}

fn assert_startup_probe(platform_kind: PlatformKind, restored: Option<bool>, use_at_start: bool) {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use affine_client::remote::{RemoteFuture, ServerProbe, ServerProbePort};

    struct Probe {
        calls: Arc<AtomicUsize>,
        catalog: Catalog,
        platform: PlatformKind,
    }
    impl crate::state::MobileCloudHost for Probe {
        fn probe_port(&mut self) -> Option<&mut dyn ServerProbePort> {
            Some(self)
        }

        fn catalog_port(&mut self) -> Option<&mut dyn affine_client::remote::CatalogPort> {
            Some(&mut self.catalog)
        }
    }
    impl ServerProbePort for Probe {
        fn probe<'a>(&'a mut self, origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
            assert_eq!(origin.as_str(), "https://notes.example.com");
            let previous = self.calls.fetch_add(1, Ordering::Relaxed);
            assert_eq!(self.catalog.reads.load(Ordering::Relaxed), previous + 1);
            assert_eq!(
                self.catalog.profile_reads.load(Ordering::Relaxed),
                if self.platform == PlatformKind::Android {
                    previous + 1
                } else {
                    0
                }
            );
            if self.platform == PlatformKind::Android && previous == 0 {
                return Box::pin(async { Err(RemoteError::TransientNetwork) });
            }
            Box::pin(async {
                Ok(ServerProbe {
                    name: "Notes".into(),
                    version: "0.28.0".into(),
                    captcha_required: false,
                    capabilities: None,
                    oauth_providers: None,
                    config: Some(serde_json::json!({"features": ["Sync"]})),
                })
            })
        }
    }
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_mobile_fonts(cx).unwrap();
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let catalog = Catalog::default();
    let prefs = ShellPreferencesStore::in_memory();
    let win = app
        .update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
                    state.cloud.set_platform(platform_kind);
                    let mut shell = MobileShellView::new(state, cx);
                    shell.native_auth.preferences = Some(prefs.clone());
                    shell.set_cloud_host(Box::new(Probe {
                        calls: calls.clone(),
                        catalog: catalog.clone(),
                        platform: platform_kind,
                    }));
                    if use_at_start {
                        shell.configure(|slots| {
                            slots.server_features();
                        });
                    }
                    shell
                })
            })
        })
        .unwrap();
    platform.run_until_parked();
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let scope = AccountScope {
        origin: CanonicalOrigin::parse("https://notes.example.com").unwrap(),
        user_id: "lin".into(),
    };
    if use_at_start {
        app.update(|cx| {
            win.update(cx, |shell, _, _| {
                shell
                    .state
                    .cloud
                    .registry
                    .add_self_hosted_server(
                        "notes",
                        scope.origin.as_str(),
                        Some(serde_json::json!({"version": "0.28.0", "features": ["Indexer"]})),
                    )
                    .unwrap();
            })
            .unwrap();
        });
    }
    app.update(|cx| {
        win.update(cx, |shell, _, cx| {
            let mut event = serde_json::json!({
                "type": "account", "origin": scope.origin.as_str(), "userId": scope.user_id,
                "access": "active",
            });
            if let Some(restored) = restored {
                event["restored"] = restored.into();
            }
            assert!(shell.apply_native_cloud_event(&event.to_string(), cx));
            assert!(shell.apply_native_cloud_event(&event.to_string(), cx));
            assert_eq!(shell.state.cloud.active_account.as_ref(), Some(&scope));
            let entry = shell
                .state
                .cloud
                .registry
                .get_by_origin(&scope.origin)
                .unwrap();
            assert!(entry.is_self_hosted);
            assert_eq!(shell.state.cloud.accounts[&scope].server_id, entry.id);
        })
    })
    .unwrap();
    platform.run_until_parked();
    if use_at_start {
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        app.update(|cx| {
            win.update(cx, |shell, _, cx| {
                let entry = shell
                    .state
                    .cloud
                    .registry
                    .get_by_origin(&scope.origin)
                    .unwrap();
                assert_eq!(
                    entry.feature_names().unwrap().collect::<Vec<_>>(),
                    ["Indexer"]
                );
                shell.refresh_native_catalog(scope.clone(), restored.unwrap_or(false), cx);
            })
            .unwrap();
        });
        platform.run_until_parked();
    } else {
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        app.update(|cx| {
            win.update(cx, |shell, _, _| {
                shell.configure(|slots| {
                    slots.server_features();
                });
            })
            .unwrap();
        });
        platform.run_until_parked();
    }
    let expected = if use_at_start { 2 } else { 1 };
    assert_eq!(calls.load(Ordering::Relaxed), expected);
    assert_eq!(catalog.reads.load(Ordering::Relaxed), expected);
    app.update(|cx| {
        win.update(cx, |shell, _, cx| {
            let event = serde_json::json!({
                "type": "account", "origin": scope.origin.as_str(), "userId": "mei",
                "access": "active",
            });
            assert!(shell.apply_native_cloud_event(&event.to_string(), cx));
        })
        .unwrap();
    });
    platform.run_until_parked();
    assert_eq!(catalog.reads.load(Ordering::Relaxed), expected + 1);
    assert_eq!(calls.load(Ordering::Relaxed), expected);
    let json = prefs.get_extension_pref("cloud", "servers").unwrap();
    let stored: Vec<affine_client::ServerEntry> = serde_json::from_str(&json).unwrap();
    assert_eq!(
        stored
            .iter()
            .find(|entry| entry.base_url == scope.origin.as_str())
            .unwrap()
            .feature_names()
            .unwrap()
            .collect::<Vec<_>>(),
        ["Sync"]
    );
}

#[test]
fn sign_in_probe_serves_catalog_reads_and_late_feature_access() {
    use affine_client::remote::{RemoteFuture, ServerProbe, ServerProbePort};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct Host(Catalog, Arc<AtomicUsize>);

    impl crate::state::MobileCloudHost for Host {
        fn probe_port(&mut self) -> Option<&mut dyn ServerProbePort> {
            Some(self)
        }

        fn catalog_port(&mut self) -> Option<&mut dyn affine_client::remote::CatalogPort> {
            Some(&mut self.0)
        }
    }

    impl ServerProbePort for Host {
        fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
            self.1.fetch_add(1, Ordering::Relaxed);
            Box::pin(async {
                Ok(ServerProbe {
                    name: "Notes".into(),
                    version: "0.28.0".into(),
                    captcha_required: false,
                    capabilities: None,
                    oauth_providers: None,
                    config: Some(serde_json::json!({"features": ["Sync"]})),
                })
            })
        }
    }

    fn use_features(shell: &mut MobileShellView) {
        shell.configure(|slots| {
            slots.server_features();
        });
    }

    for platform_kind in [PlatformKind::Android, PlatformKind::Ios] {
        for use_at_start in [true, false] {
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_mobile_fonts(cx).unwrap();
            });
            let probes = Arc::new(AtomicUsize::new(0));
            let catalog = Catalog::default();
            let window = app
                .update(|cx| {
                    cx.open_window(WindowOptions::default(), |_, cx| {
                        cx.new(|cx| {
                            let mut state =
                                seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
                            state.cloud.set_platform(platform_kind);
                            let mut shell = MobileShellView::new(state, cx);
                            shell.set_cloud_host(Box::new(Host(catalog.clone(), probes.clone())));
                            shell.set_native_auth_dispatch(|_, action| {
                                assert!(matches!(action, NativeAuthAction::Email { .. }));
                                Some(1)
                            });
                            if use_at_start {
                                use_features(&mut shell);
                            }
                            shell
                        })
                    })
                })
                .unwrap();
            let scope = app.update(|cx| {
                window
                    .update(cx, |shell, _, cx| {
                        shell.state.open_sign_in_sheet(None, None, None, 0.0);
                        shell.state.cloud.email_field.set("lin@example.com");
                        let origin = shell
                            .state
                            .cloud
                            .selected_server_entry()
                            .unwrap()
                            .base_url
                            .parse()
                            .unwrap();
                        shell.submit_email_action(cx);
                        AccountScope {
                            origin,
                            user_id: "lin".into(),
                        }
                    })
                    .unwrap()
            });
            platform.run_until_parked();
            assert_eq!(probes.load(Ordering::Relaxed), 1);
            app.update(|cx| {
                window
                    .update(cx, |shell, _, cx| {
                        assert!(shell.native_auth.request.is_some());
                        let event = serde_json::json!({
                            "type": "signedIn", "attempt": 1, "access": "active",
                            "origin": scope.origin.as_str(), "userId": scope.user_id,
                        });
                        assert!(shell.apply_native_cloud_event(&event.to_string(), cx));
                    })
                    .unwrap();
            });
            platform.run_until_parked();
            assert_eq!(catalog.reads.load(Ordering::Relaxed), 1);
            assert_eq!(probes.load(Ordering::Relaxed), 1);
            app.update(|cx| {
                window
                    .update(cx, |shell, _, _| use_features(shell))
                    .unwrap();
            });
            platform.run_until_parked();
            assert_eq!(probes.load(Ordering::Relaxed), 1);
            app.update(|cx| {
                window
                    .update(cx, |shell, _, cx| {
                        shell.refresh_native_catalog(scope, false, cx);
                    })
                    .unwrap();
            });
            platform.run_until_parked();
            assert_eq!(catalog.reads.load(Ordering::Relaxed), 2);
            assert_eq!(probes.load(Ordering::Relaxed), 1);
        }
    }
}

#[test]
fn background_account_events_keep_selection_until_the_current_attempt_signs_in() {
    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let a = AccountScope {
        origin: origin.clone(),
        user_id: "alice".into(),
    };
    let b = AccountScope {
        origin: origin.clone(),
        user_id: "bob".into(),
    };
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    Application::with_platform(platform).run_embedded(move |cx| {
        crate::register_mobile_fonts(cx).unwrap();
        let window = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    MobileShellView::new(
                        seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01"),
                        cx,
                    )
                })
            })
            .unwrap();
        window
            .update(cx, |shell, _, cx| {
                shell.state.register_signed_in_account(
                    a.clone(),
                    "alice@example.com",
                    "Cloud",
                    0.0,
                );
                shell
                    .state
                    .register_signed_in_account(b.clone(), "bob@example.com", "Cloud", 0.0);
                shell.state.add_joined_workspace(
                    &b,
                    "bob-workspace",
                    Some("Bob's workspace".into()),
                );
                let bob_workspace = shell
                    .state
                    .workspace_store
                    .iter()
                    .position(|ws| ws.summary.id == "bob-workspace")
                    .unwrap();
                shell.state.select_workspace(bob_workspace, 0.0);
                shell.state.open_sign_in_sheet(
                    None,
                    Some(MobileSheet::WorkspaceSelector),
                    None,
                    0.0,
                );
                shell
                    .state
                    .cloud
                    .email_field
                    .set("alice@example.com".to_owned());
                shell.native_auth.request =
                    Some((origin.clone(), 20, shell.state.cloud.sign_in_session_gen));

                let event = |kind: &str, attempt: u64| {
                    serde_json::json!({
                        "type": kind, "attempt": attempt,
                        "origin": origin.as_str(), "userId": a.user_id, "access": "active"
                    })
                    .to_string()
                };

                for kind in ["account", "accessChanged", "signedIn"] {
                    shell.state.mark_vault_locked(&a);
                    assert!(shell.apply_native_cloud_event(&event(kind, 19), cx));
                    assert_eq!(shell.state.cloud.accounts[&a].access, AccountAccess::Active);
                    assert_eq!(shell.state.cloud.active_account.as_ref(), Some(&b));
                    assert_eq!(shell.state.active_workspace().summary.id, "bob-workspace");
                    assert_eq!(shell.state.active_sheet, MobileSheet::SignIn);
                }

                assert!(shell.apply_native_cloud_event(&event("signedIn", 20), cx));
                assert_eq!(shell.state.cloud.active_account.as_ref(), Some(&a));
                assert_eq!(shell.state.active_sheet, MobileSheet::WorkspaceSelector);
                assert!(shell.native_auth.request.is_none());
            })
            .unwrap();
    });
}

/// A workspace list that fails with the queued errors first.
#[derive(Clone, Default)]
struct Catalog {
    failures: std::sync::Arc<std::sync::Mutex<Vec<RemoteError>>>,
    reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    profile_reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl affine_client::remote::CatalogPort for Catalog {
    fn list_workspaces<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> affine_client::remote::RemoteFuture<'a, Vec<RemoteWorkspace>> {
        self.reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let failure = self.failures.lock().unwrap().pop();
        Box::pin(std::future::ready(match failure {
            Some(error) => Err(error),
            None => Ok(vec![RemoteWorkspace {
                id: "ws-cloud".into(),
                name: "Cloud Space".into(),
                read_only: false,
            }]),
        }))
    }

    fn create_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: Option<Vec<u8>>,
    ) -> affine_client::remote::RemoteFuture<'a, RemoteWorkspace> {
        Box::pin(std::future::ready(Err(RemoteError::TransientNetwork)))
    }

    fn delete_workspace<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> affine_client::remote::RemoteFuture<'a, ()> {
        Box::pin(std::future::ready(Err(RemoteError::TransientNetwork)))
    }

    fn account_profile<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::AccountProfile> {
        self.profile_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Box::pin(std::future::ready(Ok(
            affine_client::remote::AccountProfile {
                id: scope.user_id.clone(),
                email: Some("lin@example.com".into()),
                name: Some("Lin".into()),
                avatar_url: None,
            },
        )))
    }

    fn quota<'a>(
        &'a mut self,
        _: &'a AccountScope,
    ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::Quota> {
        Box::pin(std::future::ready(Err(RemoteError::TransientNetwork)))
    }
}

impl crate::state::MobileCloudHost for Catalog {
    fn catalog_port(&mut self) -> Option<&mut dyn affine_client::remote::CatalogPort> {
        Some(self)
    }
}

#[test]
fn android_sign_in_reads_profile_once_after_catalog_success() {
    let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
    let alice = AccountScope {
        origin: origin.clone(),
        user_id: "alice".into(),
    };
    let half_second = std::time::Duration::from_millis(500);
    let rate_limited = |retry_after_ms| RemoteError::RateLimited { retry_after_ms };
    // (case, host held until the first half second, sign out and in again while it is held,
    // failures of the reads (the last one first), half seconds until the list shows, reads)
    let cases: [(&str, bool, bool, Vec<RemoteError>, Option<u32>, usize); 7] = [
        ("free host", false, false, vec![], Some(0), 1),
        ("held host", true, false, vec![], Some(1), 1),
        ("new sign-in", true, true, vec![], Some(1), 1),
        (
            "offline",
            false,
            false,
            vec![RemoteError::TransientNetwork],
            Some(2),
            2,
        ),
        (
            "offline twice",
            false,
            false,
            vec![RemoteError::TransientNetwork, rate_limited(None)],
            Some(6),
            3,
        ),
        (
            "retry after",
            false,
            false,
            vec![rate_limited(Some(4_000))],
            Some(8),
            2,
        ),
        (
            "revoked",
            false,
            false,
            vec![RemoteError::PermissionRevoked],
            None,
            1,
        ),
    ];
    for (case, held, sign_in_again, failures, listed_at, reads) in cases {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let catalog = Catalog::default();
        *catalog.failures.lock().unwrap() = failures;
        let read_count = catalog.reads.clone();
        let profile_count = catalog.profile_reads.clone();
        let window = std::rc::Rc::new(std::cell::Cell::new(None));
        let out = window.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).unwrap();
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut view = MobileShellView::new(
                            seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-11"),
                            cx,
                        );
                        view.state.cloud.set_platform(PlatformKind::Android);
                        view.set_cloud_host(Box::new(catalog));
                        view
                    })
                })
                .unwrap();
            out.set(Some(handle));
        });
        let view = window.take().unwrap();
        let listed = || {
            app.update(|cx| {
                view.update(cx, |shell, _, _| {
                    shell
                        .state
                        .workspace_store
                        .iter()
                        .any(|ws| ws.summary.id == "ws-cloud")
                })
            })
            .unwrap()
        };
        let mut held_host = app
            .update(|cx| {
                view.update(cx, |shell, _, cx| {
                    let held = held
                        .then(|| shell.cloud_host.as_ref().and_then(HostCheckout::take))
                        .flatten();
                    let event = |access: &str| {
                        serde_json::json!({
                            "type": "account", "origin": origin.as_str(),
                            "userId": alice.user_id, "access": access
                        })
                        .to_string()
                    };
                    assert!(shell.apply_native_cloud_event(&event("active"), cx));
                    if sign_in_again {
                        assert!(shell.apply_native_cloud_event(&event("signed_out"), cx));
                        assert!(shell.apply_native_cloud_event(&event("active"), cx));
                    }
                    held
                })
            })
            .unwrap();
        platform.run_until_parked();
        let mut first_listed = listed().then_some(0);
        let assert_profile_count = |listed: bool| {
            assert_eq!(
                profile_count.load(std::sync::atomic::Ordering::Relaxed),
                usize::from(listed),
                "{case}: profile only follows a successful catalog read"
            );
        };
        assert_profile_count(first_listed.is_some());
        for step in 1..=20 {
            drop(held_host.take());
            platform.advance_clock(half_second);
            platform.run_until_parked();
            if first_listed.is_none() && listed() {
                first_listed = Some(step);
            }
            assert_profile_count(first_listed.is_some());
        }
        assert_eq!(first_listed, listed_at, "{case}: half seconds until listed");
        assert_eq!(
            read_count.load(std::sync::atomic::Ordering::Relaxed),
            reads,
            "{case}: reads"
        );
        if first_listed.is_some() {
            app.update(|cx| {
                view.update(cx, |shell, _, _| {
                    let account = &shell.state.cloud.accounts[&alice];
                    assert_eq!(account.email, "lin@example.com", "{case}");
                    assert_eq!(account.display_name, "Lin", "{case}");
                })
            })
            .unwrap();
        }
    }
}

#[test]
fn android_restore_lists_locked_and_expired_accounts_on_their_server() {
    let platform = HeadlessPlatform::new(390, 844, 1.0);
    Application::with_platform(platform).run_embedded(|cx| {
        crate::register_mobile_fonts(cx).unwrap();
        let window = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-11");
                    state.cloud.set_platform(PlatformKind::Android);
                    state
                        .cloud
                        .registry
                        .add_self_hosted_server("srv-17", "https://team.example.com", None)
                        .unwrap();
                    MobileShellView::new(state, cx)
                })
            })
            .unwrap();
        window
            .update(cx, |shell, _, cx| {
                for (user, access, expected) in [
                    ("locked", "vault_locked", AccountAccess::VaultLocked),
                    ("expired", "reauth_required", AccountAccess::ReauthRequired),
                ] {
                    let scope = AccountScope {
                        origin: CanonicalOrigin::parse("https://team.example.com").unwrap(),
                        user_id: user.into(),
                    };
                    let event = serde_json::json!({
                        "type": "account", "origin": scope.origin.as_str(),
                        "userId": scope.user_id, "access": access, "restored": true,
                    });
                    assert!(shell.apply_native_cloud_event(&event.to_string(), cx));
                    let account = &shell.state.cloud.accounts[&scope];
                    assert_eq!(account.server_id, "srv-17");
                    assert_eq!(account.access, expected);
                }
            })
            .unwrap();
    });
}

#[test]
fn finish_probe_clears_busy_when_origin_changes_without_request() {
    let origin_a = CanonicalOrigin::parse("https://a.example.com").unwrap();
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-07");
    state
        .cloud
        .registry
        .add_self_hosted_server("self-a", "https://a.example.com", None)
        .unwrap();
    state
        .cloud
        .registry
        .add_self_hosted_server("self-b", "https://b.example.com", None)
        .unwrap();
    state.cloud.select_server("self-a");
    state.open_sign_in_sheet(None, None, None, 0.0);

    let platform = HeadlessPlatform::new(390, 844, 1.0);
    Application::with_platform(platform).run_embedded(move |cx| {
        crate::register_mobile_fonts(cx).unwrap();
        let window = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| MobileShellView::new(state, cx))
            })
            .unwrap();
        window
            .update(cx, |shell, _, _| {
                let (probe_gen, session_gen) = shell
                    .begin_native_auth_probe(origin_a.clone())
                    .expect("begin probe");
                assert!(shell.state.cloud.native_sign_in_busy);
                shell.state.cloud.select_server("self-b");
                shell.state.cloud.sign_in_session_gen = session_gen;
                assert!(!shell.finish_native_auth_probe(&origin_a, probe_gen, session_gen));
                assert!(shell.native_auth.pending_probe.is_none());
                assert!(!shell.state.cloud.native_sign_in_busy);
            })
            .unwrap();
    });
}
