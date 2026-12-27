//! Edge-case regression tests for contributed Settings section slots: dual-account isolation,
//! stale navigation guarding, `ReauthRequired`/`VaultLocked` eviction, re-entrant `build`
//! guards, and single-registration `slots.editors()` frame stability.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_client::{
    AccountAccess, DEFAULT_CLOUD_SERVER_ID, PlatformKind, ServerRegistry, remote::AccountProfile,
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{
    App, AppContext as _, Context, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::{super::settings_controls_tests::test_scope, Page, cloud_billing_session};
use crate::{
    SettingsNavigationTarget, SettingsSection, SettingsSectionAnchor, SettingsSectionContext,
};

struct SimpleTrackedView {
    label: &'static str,
    drops: Rc<Cell<usize>>,
}

impl Drop for SimpleTrackedView {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}

impl Render for SimpleTrackedView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w_full().p(px(8.0)).child(self.label)
    }
}

fn seed_active_account(
    shell: &mut crate::DesktopShellView,
    scope: &AccountScope,
    name: &str,
    email: &str,
    epoch: u64,
) {
    shell
        .cloud
        .access
        .insert(scope.clone(), AccountAccess::Active);
    shell.cloud.session_epochs.insert(scope.clone(), epoch);
    shell
        .cloud
        .accounts
        .entry(scope.clone())
        .or_default()
        .profile = Some(AccountProfile {
        id: scope.user_id.clone(),
        name: Some(name.into()),
        email: Some(email.into()),
        avatar_url: None,
    });
}

#[test]
fn dual_account_isolation_uses_active_scope_and_blocks_stale_navigation() {
    let (app, _) = cloud_billing_session(true, false);
    let origin_b: CanonicalOrigin = "https://app.affine.pro".parse().unwrap();
    let origin_a: CanonicalOrigin = "https://ws-a.example.com".parse().unwrap();

    let account_b = test_scope();
    let account_a = AccountScope {
        origin: origin_a.clone(),
        user_id: "ws-user-a".into(),
    };
    let account_c = AccountScope {
        origin: origin_b.clone(),
        user_id: "acct-user-c".into(),
    };

    let mut registry = ServerRegistry::new(PlatformKind::Desktop, origin_b.as_str());
    registry
        .add_self_hosted_server("ws-a", origin_a.as_str(), None)
        .unwrap();
    registry
        .update_server_config(
            DEFAULT_CLOUD_SERVER_ID,
            serde_json::json!({ "features": ["AccountBFeature"] }),
        )
        .unwrap();
    registry
        .update_server_config(
            "ws-a",
            serde_json::json!({ "features": ["WorkspaceAFeature"] }),
        )
        .unwrap();

    let account_seen = Rc::new(RefCell::new(Vec::<(
        Option<AccountScope>,
        Option<bool>,
        Option<bool>,
    )>::new()));
    let billing_seen = Rc::new(RefCell::new(Vec::<(
        Option<AccountScope>,
        Option<bool>,
        Option<bool>,
    )>::new()));
    let drops = Rc::new(Cell::new(0usize));
    let stale_nav = Rc::new(RefCell::new(
        None::<Rc<dyn Fn(SettingsNavigationTarget, &mut Window, &mut App)>>,
    ));

    struct StaleNavTrigger {
        stale_nav: Rc<RefCell<Option<Rc<dyn Fn(SettingsNavigationTarget, &mut Window, &mut App)>>>>,
        drops: Rc<Cell<usize>>,
    }

    impl Drop for StaleNavTrigger {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    impl Render for StaleNavTrigger {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let nav_ref = self.stale_nav.clone();
            div()
                .id("contrib.stale_nav_trigger")
                .snapshot(
                    ui::snap_id!("contrib.stale_nav_trigger"),
                    Some(ui::snap_id!("desktop.settings.modal")),
                )
                .w_full()
                .h(px(28.0))
                .on_click(move |_, window, app| {
                    if let Some(nav) = nav_ref.borrow().clone() {
                        nav(SettingsNavigationTarget::Billing, window, app);
                    }
                })
                .child("Trigger stale nav")
        }
    }

    let account_seen_cb = account_seen.clone();
    let billing_seen_cb = billing_seen.clone();
    let drops_cb = drops.clone();
    let stale_nav_cb = stale_nav.clone();
    let account_a_bind = account_a.clone();
    let account_b_ref = account_b.clone();
    let account_c_ref = account_c.clone();
    let account_a_check = account_a.clone();
    let account_b_check = account_b.clone();
    let account_a_check2 = account_a.clone();
    let account_b_check2 = account_b.clone();

    app.shell(|shell, _, cx| {
        seed_active_account(shell, &account_a_bind, "Alex", "alex@example.com", 1);
        seed_active_account(shell, &account_c_ref, "Casey", "casey@example.com", 1);
        // Bind workspace to Account A while active_scope stays Account B.
        shell.select_cloud_workspace(
            account_a_bind.clone(),
            "ws-a-remote".into(),
            "Workspace A".into(),
            cx,
        );
        shell.cloud.active_scope = Some(account_b_ref.clone());
        shell.configure_for_test(|slots| {
            slots.add_settings_section(
                SettingsSectionAnchor::AccountAfterStorage,
                SettingsSection {
                    id: "contrib.dual_account",
                    visible: None,
                    build: Rc::new(move |ctx: SettingsSectionContext, _, cx| {
                        let feat_b = ctx.server_features.has_feature(
                            &account_b_check,
                            "AccountBFeature",
                            cx,
                        );
                        let feat_a = ctx.server_features.has_feature(
                            &account_a_check,
                            "WorkspaceAFeature",
                            cx,
                        );
                        account_seen_cb
                            .borrow_mut()
                            .push((ctx.account.clone(), feat_b, feat_a));
                        if stale_nav_cb.borrow().is_none() {
                            *stale_nav_cb.borrow_mut() = Some(ctx.navigate.clone());
                        }
                        let stale_nav = stale_nav_cb.clone();
                        let drops = drops_cb.clone();
                        cx.new(|_| StaleNavTrigger { stale_nav, drops }).into()
                    }),
                },
            );
            slots.add_settings_section(
                SettingsSectionAnchor::BillingBeforePlans,
                SettingsSection {
                    id: "contrib.dual_billing",
                    visible: None,
                    build: Rc::new(move |ctx: SettingsSectionContext, _, cx| {
                        let feat_b = ctx.server_features.has_feature(
                            &account_b_check2,
                            "AccountBFeature",
                            cx,
                        );
                        let feat_a = ctx.server_features.has_feature(
                            &account_a_check2,
                            "WorkspaceAFeature",
                            cx,
                        );
                        billing_seen_cb
                            .borrow_mut()
                            .push((ctx.account.clone(), feat_b, feat_a));
                        cx.new(|_| SimpleTrackedView {
                            label: "Billing dual",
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
    // Apply distinct per-origin server features after the initial mock probe settles.
    app.shell(|shell, _, cx| {
        shell.cloud.servers = registry.list().to_vec();
        shell.cloud.active_scope = Some(account_b.clone());
        cx.notify();
    });
    app.run_until_parked();

    // 1. Both anchors receive Account B + Account B's server_features (not workspace Account A).
    app.click(Page::Account.id());
    app.run_until_parked();
    assert_eq!(
        account_seen.borrow().as_slice(),
        &[(Some(account_b.clone()), Some(true), None)],
        "AccountAfterStorage must bind to active_scope B and B's server_features"
    );

    app.shell(|shell, _, cx| {
        shell.cloud.servers = registry.list().to_vec();
        cx.notify();
    });
    app.run_until_parked();
    app.click(Page::Billing.id());
    app.run_until_parked();
    assert_eq!(
        billing_seen.borrow().as_slice(),
        &[(Some(account_b.clone()), Some(true), None)],
        "BillingBeforePlans must bind to active_scope B and B's server_features"
    );

    // Return to Account page, then switch active_scope to Account C.
    app.click(Page::Account.id());
    app.run_until_parked();
    let drops_before_switch = drops.get();
    app.shell(|shell, _, cx| {
        // Detach mock cloud runtime so subsequent snapshots do not reset our multi-account state,
        // then re-seed Account C as Active while keeping origin_b billing capabilities populated.
        shell.cloud_runtime = None;
        seed_active_account(shell, &account_c, "Casey", "casey@example.com", 1);
        shell.cloud.servers = registry.list().to_vec();
        shell.cloud.active_scope = Some(account_c.clone());
        cx.notify();
    });
    app.run_until_parked();
    assert_eq!(
        drops.get(),
        drops_before_switch + 1,
        "switching active_scope must immediately drop cached section view"
    );
    assert_eq!(
        account_seen.borrow().last().map(|(acc, _, _)| acc.clone()),
        Some(Some(account_c.clone())),
        "rebuilt view must see new active_scope C"
    );
    app.shell(|shell, _, _| {
        assert!(
            shell.account_billing_key().is_some(),
            "Billing must remain visible for Account C so stale navigate tests the account guard"
        );
    });

    // Clicking Account B's stale navigate callback while active_scope is C must be a no-op.
    app.click("contrib.stale_nav_trigger");
    app.run_until_parked();
    assert!(
        app.shows(&Page::Account.title_id()),
        "stale navigate from previous account B must not navigate to Billing"
    );

    // Switch back to Account B and bump its session_epoch -> must drop & rebuild, and
    // epoch-1 navigate callback must stay a no-op.
    app.shell(|shell, _, cx| {
        shell.cloud.active_scope = Some(account_b.clone());
        let entry = shell
            .cloud
            .session_epochs
            .entry(account_b.clone())
            .or_insert(1);
        *entry += 1;
        cx.notify();
    });
    app.run_until_parked();
    assert!(
        drops.get() >= drops_before_switch + 2,
        "bumping session_epoch on account B must drop previous cached view"
    );
    app.click("contrib.stale_nav_trigger");
    app.run_until_parked();
    assert!(
        app.shows(&Page::Account.title_id()),
        "stale navigate from previous session_epoch must not navigate to Billing"
    );
}

#[test]
fn reauth_required_and_vault_locked_evict_cached_section_view_while_settings_stays_open() {
    let (app, _) = cloud_billing_session(true, false);
    let builds = Rc::new(Cell::new(0usize));
    let drops = Rc::new(Cell::new(0usize));
    let builds_cb = builds.clone();
    let drops_cb = drops.clone();

    app.shell(|shell, _, cx| {
        shell.configure_for_test(|slots| {
            slots.add_settings_section(
                SettingsSectionAnchor::AccountAfterStorage,
                SettingsSection {
                    id: "contrib.access_guarded",
                    visible: None,
                    build: Rc::new(move |_, _, cx| {
                        builds_cb.set(builds_cb.get() + 1);
                        let drops = drops_cb.clone();
                        cx.new(|_| SimpleTrackedView {
                            label: "Access guarded",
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

    for (label, access) in [
        ("ReauthRequired", AccountAccess::ReauthRequired),
        ("VaultLocked", AccountAccess::VaultLocked),
    ] {
        let drops_before = drops.get();
        app.shell(|shell, _, cx| {
            shell.cloud.access.insert(test_scope(), access);
            cx.notify();
        });
        app.run_until_parked();
        assert_eq!(
            drops.get(),
            drops_before + 1,
            "{label} while Settings stays open must immediately drop cached section view"
        );
        assert!(
            !app.shows("contrib.access_guarded"),
            "{label} must not render account-scoped section"
        );

        // Restore Active access and confirm clean rebuild.
        let builds_before = builds.get();
        app.shell(|shell, _, cx| {
            shell
                .cloud
                .access
                .insert(test_scope(), AccountAccess::Active);
            cx.notify();
        });
        app.run_until_parked();
        assert_eq!(
            builds.get(),
            builds_before + 1,
            "restoring Active access after {label} must rebuild section cleanly"
        );
    }
}

#[test]
fn build_reentrant_cross_anchor_reregister_and_close_modal_do_not_pollute_cache_or_continue() {
    // Case A: re-registering the same ID to BillingBeforePlans inside AccountAfterStorage build
    // must discard the stale Account view and never pollute BillingBeforePlans cache.
    {
        let (app, _) = cloud_billing_session(true, false);
        let billing_builds = Rc::new(Cell::new(0usize));
        let stale_drops = Rc::new(Cell::new(0usize));
        let billing_builds_cb = billing_builds.clone();
        let stale_drops_cb = stale_drops.clone();

        app.shell(|shell, _, cx| {
            let shell_weak = cx.entity().downgrade();
            shell.configure_for_test(|slots| {
                slots.add_settings_section(
                    SettingsSectionAnchor::AccountAfterStorage,
                    SettingsSection {
                        id: "contrib.reentrant",
                        visible: None,
                        build: Rc::new(move |_, _, cx| {
                            let billing_builds = billing_builds_cb.clone();
                            let _ = shell_weak.update(cx, |shell, _| {
                                shell.configure_for_test(|slots| {
                                    slots.add_settings_section(
                                        SettingsSectionAnchor::BillingBeforePlans,
                                        SettingsSection {
                                            id: "contrib.reentrant",
                                            visible: None,
                                            build: Rc::new(move |_, _, cx| {
                                                billing_builds.set(billing_builds.get() + 1);
                                                cx.new(|_| SimpleTrackedView {
                                                    label: "Moved to billing",
                                                    drops: Rc::new(Cell::new(0)),
                                                })
                                                .into()
                                            }),
                                        },
                                    );
                                });
                            });
                            let drops = stale_drops_cb.clone();
                            cx.new(|_| SimpleTrackedView {
                                label: "Stale account view",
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
        assert!(
            !app.shows("contrib.reentrant"),
            "replaced section must not render its stale view on Account"
        );
        assert_eq!(
            stale_drops.get(),
            1,
            "stale view from replaced registration must be dropped, not cached"
        );
        assert_eq!(billing_builds.get(), 0);

        app.click(Page::Billing.id());
        app.run_until_parked();
        assert!(app.shows("contrib.reentrant"));
        assert_eq!(
            billing_builds.get(),
            1,
            "BillingBeforePlans must build its own fresh view without stale cache pollution"
        );
    }

    // Case B: calling close_modal() inside build must abort the batch, output 0 sections,
    // leave nothing cached, and never build the next section.
    {
        let (app, _) = cloud_billing_session(true, false);
        let second_builds = Rc::new(Cell::new(0usize));
        let second_builds_cb = second_builds.clone();

        app.shell(|shell, _, cx| {
            let shell_weak = cx.entity().downgrade();
            shell.configure_for_test(|slots| {
                slots.add_settings_section(
                    SettingsSectionAnchor::AccountAfterStorage,
                    SettingsSection {
                        id: "contrib.closer",
                        visible: None,
                        build: Rc::new(move |_, _, cx| {
                            let _ = shell_weak.update(cx, |shell, _| {
                                shell.state.close_modal();
                            });
                            cx.new(|_| SimpleTrackedView {
                                label: "Closer",
                                drops: Rc::new(Cell::new(0)),
                            })
                            .into()
                        }),
                    },
                );
                slots.add_settings_section(
                    SettingsSectionAnchor::AccountAfterStorage,
                    SettingsSection {
                        id: "contrib.never_built",
                        visible: None,
                        build: Rc::new(move |_, _, cx| {
                            second_builds_cb.set(second_builds_cb.get() + 1);
                            cx.new(|_| SimpleTrackedView {
                                label: "Never built",
                                drops: Rc::new(Cell::new(0)),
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
        assert_eq!(
            second_builds.get(),
            0,
            "close_modal() inside build must break batch before constructing subsequent sections"
        );
        assert!(!app.shows("contrib.closer"));
        assert!(!app.shows("contrib.never_built"));
        app.shell(|shell, _, _| {
            assert!(
                shell
                    .contributions
                    .settings_sections
                    .iter()
                    .all(|(_, _, _, cached)| cached.is_none()),
                "close_modal() inside build must not cache the discarded view"
            );
        });
    }
}

#[test]
fn single_registered_section_reading_editors_active_is_stable_across_ten_frames() {
    let (app, _) = cloud_billing_session(true, false);
    let builds = Rc::new(Cell::new(0usize));
    let drops = Rc::new(Cell::new(0usize));
    let builds_cb = builds.clone();
    let drops_cb = drops.clone();

    app.shell(|shell, _, cx| {
        let doc_id = shell
            .state
            .store
            .docs
            .values()
            .filter(|d| !d.meta.trashed)
            .map(|d| d.meta.id.clone())
            .next()
            .expect("showcase doc");
        shell.state.open_doc_in_active_pane(&doc_id);
        shell.configure_for_test(|slots| {
            let editors = slots.editors();
            slots.add_settings_section(
                SettingsSectionAnchor::AccountAfterStorage,
                SettingsSection {
                    id: "contrib.editor_aware",
                    visible: Some(Rc::new(move |_, cx| editors.active(cx).is_some())),
                    build: Rc::new(move |_, _, cx| {
                        builds_cb.set(builds_cb.get() + 1);
                        let drops = drops_cb.clone();
                        cx.new(|_| SimpleTrackedView {
                            label: "Editor aware",
                            drops,
                        })
                        .into()
                    }),
                },
            );
        });
        cx.notify();
    });
    app.run_until_parked();

    app.click(Page::Account.id());
    app.run_until_parked();
    assert!(
        app.shows("contrib.editor_aware"),
        "section reading slots.editors().active(cx) must show while a doc is mounted"
    );
    assert_eq!(builds.get(), 1);
    assert_eq!(drops.get(), 0);

    for frame in 0..10 {
        app.shell(|_, _, cx| cx.notify());
        app.run_until_parked();
        assert_eq!(
            builds.get(),
            1,
            "frame {frame}: single settings_section reading slots.editors() must not rebuild"
        );
        assert_eq!(drops.get(), 0, "frame {frame}: cached view must not drop");
    }
}

#[test]
fn build_moving_sibling_section_skips_stale_sibling_build_and_keeps_settings_open() {
    let (app, _) = cloud_billing_session(true, false);
    let old_y_builds = Rc::new(Cell::new(0usize));
    let old_y_builds_cb = old_y_builds.clone();

    app.shell(|shell, _, cx| {
        let shell_weak = cx.entity().downgrade();
        let shell_weak_y = shell_weak.clone();
        shell.configure_for_test(|slots| {
            slots.add_settings_section(
                SettingsSectionAnchor::AccountAfterStorage,
                SettingsSection {
                    id: "contrib.batch_x",
                    visible: None,
                    build: Rc::new(move |_, _, cx| {
                        let _ = shell_weak.update(cx, |shell, _| {
                            shell.configure_for_test(|slots| {
                                slots.add_settings_section(
                                    SettingsSectionAnchor::BillingBeforePlans,
                                    SettingsSection {
                                        id: "contrib.batch_y",
                                        visible: None,
                                        build: Rc::new(|_, _, cx| {
                                            cx.new(|_| SimpleTrackedView {
                                                label: "Moved Y",
                                                drops: Rc::new(Cell::new(0)),
                                            })
                                            .into()
                                        }),
                                    },
                                );
                            });
                        });
                        cx.new(|_| SimpleTrackedView {
                            label: "Section X",
                            drops: Rc::new(Cell::new(0)),
                        })
                        .into()
                    }),
                },
            );
            slots.add_settings_section(
                SettingsSectionAnchor::AccountAfterStorage,
                SettingsSection {
                    id: "contrib.batch_y",
                    visible: None,
                    build: Rc::new(move |_, _, cx| {
                        old_y_builds_cb.set(old_y_builds_cb.get() + 1);
                        let _ = shell_weak_y.update(cx, |shell, _| shell.state.close_modal());
                        cx.new(|_| SimpleTrackedView {
                            label: "Stale Y",
                            drops: Rc::new(Cell::new(0)),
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
    assert_eq!(
        old_y_builds.get(),
        0,
        "stale sibling Y replaced by X.build must never run its old build"
    );
    app.shell(|shell, _, _| {
        assert_eq!(shell.state.modal, Some(crate::DesktopModal::Settings));
    });
    assert!(app.shows("contrib.batch_x"));
    assert!(!app.shows("contrib.batch_y"));
}

#[test]
fn build_moving_cached_sibling_omits_stale_sibling_for_both_registration_orders() {
    for x_before_y in [true, false] {
        let (app, _) = cloud_billing_session(true, false);
        let show_x = Rc::new(Cell::new(false));
        let show_x_cb = show_x.clone();

        app.shell(|shell, _, cx| {
            let shell_weak = cx.entity().downgrade();
            let make_x = || SettingsSection {
                id: "contrib.order_x",
                visible: Some(Rc::new(move |_, _| show_x_cb.get())),
                build: Rc::new(move |_, _, cx| {
                    let _ = shell_weak.update(cx, |shell, _| {
                        shell.configure_for_test(|slots| {
                            slots.add_settings_section(
                                SettingsSectionAnchor::BillingBeforePlans,
                                SettingsSection {
                                    id: "contrib.order_y",
                                    visible: None,
                                    build: Rc::new(|_, _, cx| {
                                        cx.new(|_| SimpleTrackedView {
                                            label: "Y on billing",
                                            drops: Rc::new(Cell::new(0)),
                                        })
                                        .into()
                                    }),
                                },
                            );
                        });
                    });
                    cx.new(|_| SimpleTrackedView {
                        label: "Order X",
                        drops: Rc::new(Cell::new(0)),
                    })
                    .into()
                }),
            };
            let make_y = || SettingsSection {
                id: "contrib.order_y",
                visible: None,
                build: Rc::new(|_, _, cx| {
                    cx.new(|_| SimpleTrackedView {
                        label: "Cached Y",
                        drops: Rc::new(Cell::new(0)),
                    })
                    .into()
                }),
            };
            shell.configure_for_test(|slots| {
                if x_before_y {
                    slots
                        .add_settings_section(SettingsSectionAnchor::AccountAfterStorage, make_x());
                    slots
                        .add_settings_section(SettingsSectionAnchor::AccountAfterStorage, make_y());
                } else {
                    slots
                        .add_settings_section(SettingsSectionAnchor::AccountAfterStorage, make_y());
                    slots
                        .add_settings_section(SettingsSectionAnchor::AccountAfterStorage, make_x());
                }
            });
            cx.notify();
        });

        // First render caches Y while X is hidden.
        app.click(Page::Account.id());
        app.run_until_parked();
        assert!(app.shows("contrib.order_y"));
        assert!(!app.shows("contrib.order_x"));

        // Reveal X so X.build moves Y to Billing; Account frame must omit stale Y in both orders.
        show_x.set(true);
        app.shell(|_, _, cx| cx.notify());
        app.run_until_parked();
        assert!(
            app.shows("contrib.order_x"),
            "x_before_y={x_before_y}: X must render"
        );
        assert!(
            !app.shows("contrib.order_y"),
            "x_before_y={x_before_y}: cached Y moved to Billing by X.build must not render on Account"
        );
    }
}
