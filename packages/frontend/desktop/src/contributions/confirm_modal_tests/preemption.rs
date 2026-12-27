use super::*;

#[test]
fn confirm_modal_preemption_workspace_switch_and_release_settle_false_once() {
    let h = ConfirmTestHarness::open();

    // 1. Preemption by built-in modal settles false once and transfers restore_focus.
    let custom_focus = h.app.update(|cx| cx.focus_handle());
    h.app.update(|cx| {
        h.handle
            .update(cx, |_, window, cx| {
                window.focus(&custom_focus, cx);
            })
            .unwrap();
    });
    let preempt_results = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.preempt",
                false,
                None,
                preempt_results.clone(),
            ),
            cx,
        )
    }));
    h.frame();
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                shell.state.modal = Some(DesktopModal::Settings);
                cx.notify();
            })
            .unwrap();
    });
    h.frame();
    assert_eq!(*preempt_results.borrow(), vec![false]);
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                assert!(
                    shell.modal_return_focus.is_some(),
                    "built-in modal preemption must inherit confirm.restore_focus"
                );
                shell.state.modal = None;
                cx.notify();
            })
            .unwrap();
    });
    h.frame();
    h.app.update(|cx| {
        h.handle
            .update(cx, |_, window, _| {
                assert!(
                    custom_focus.is_focused(window),
                    "dismissing preempting built-in modal must restore pre-confirm focus"
                );
            })
            .unwrap();
    });

    // 2. Workspace switch settles false once.
    let switch_results = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.switch",
                false,
                None,
                switch_results.clone(),
            ),
            cx,
        )
    }));
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                shell.create_local_workspace("Second Workspace".into(), cx);
            })
            .unwrap();
    });
    h.frame();
    assert_eq!(*switch_results.borrow(), vec![false]);

    // 2b. Pressing confirm then switching workspace before mouse-up settles false once.
    let press_switch_results = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.press_switch",
                true,
                None,
                press_switch_results.clone(),
            ),
            cx,
        )
    }));
    h.frame();
    let press_switch_pt = h.snapshot_center("contrib.confirm.press_switch.confirm");
    h.mouse_down(press_switch_pt);
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                shell.create_local_workspace("Third Workspace".into(), cx);
            })
            .unwrap();
    });
    h.mouse_up(press_switch_pt);
    assert_eq!(*press_switch_results.borrow(), vec![false]);

    // 2c. Pressing confirm then opening a built-in modal before mouse-up settles false once.
    let press_modal_results = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.press_modal",
                true,
                None,
                press_modal_results.clone(),
            ),
            cx,
        )
    }));
    h.frame();
    let press_modal_pt = h.snapshot_center("contrib.confirm.press_modal.confirm");
    h.mouse_down(press_modal_pt);
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                shell.state.modal = Some(DesktopModal::Settings);
                cx.notify();
            })
            .unwrap();
    });
    h.mouse_up(press_modal_pt);
    assert_eq!(*press_modal_results.borrow(), vec![false]);
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                shell.state.modal = None;
                cx.notify();
            })
            .unwrap();
    });

    // 2d. Account session epoch change and Sealed/SignedOut access settle false once.
    let account = affine_store::AccountScope {
        origin: affine_store::CanonicalOrigin::parse("https://app.example.com").unwrap(),
        user_id: "acct-1".into(),
    };
    let epoch_results = Rc::new(RefCell::new(Vec::new()));
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                let ws_idx = shell.state.store.active_workspace_idx;
                shell.state.store.workspaces[ws_idx].kind = crate::WorkspaceKind::Cloud;
                let ws_id = shell.state.store.active_workspace().id.clone();
                let session = std::sync::Arc::new(std::sync::Mutex::new(
                    affine_client::WorkspaceSession::new(
                        &ws_id,
                        "acct-1",
                        1,
                        affine_client::HostKind::Native,
                        "",
                        "",
                        1_000,
                    )
                    .unwrap(),
                ));
                shell
                    .cloud
                    .access
                    .insert(account.clone(), affine_client::auth::AccountAccess::Active);
                shell.cloud.accounts.insert(
                    account.clone(),
                    crate::cloud::DesktopCloudAccount {
                        profile: None,
                        workspaces: vec![affine_client::remote::RemoteWorkspace {
                            id: "remote-epoch".into(),
                            name: "R".into(),
                            read_only: false,
                        }],
                    },
                );
                shell.cloud.session_epochs.insert(account.clone(), 1);
                shell.cloud.binding = Some(crate::cloud::CloudBinding {
                    scope: account.clone(),
                    remote_id: "remote-epoch".into(),
                    shell_id: ws_id,
                    session,
                    editor_updates: crate::doc_store::PendingUpdates::default(),
                    doc_id: None,
                    collaborators: Vec::new(),
                    #[cfg(target_arch = "wasm32")]
                    web_root_revision: None,
                    #[cfg(target_arch = "wasm32")]
                    web_doc_revisions: Default::default(),
                });
                cx.notify();
            })
            .unwrap();
    });
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec("contrib.confirm.epoch", false, None, epoch_results.clone()),
            cx,
        )
    }));
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                shell.cloud.session_epochs.insert(account.clone(), 2);
                cx.notify();
            })
            .unwrap();
    });
    h.frame();
    assert_eq!(*epoch_results.borrow(), vec![false]);

    // Sealed cloud account blocks Enter confirmation (must settle false, never true) and blocks open.
    let sealed_results = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec("contrib.confirm.sealed", true, None, sealed_results.clone()),
            cx,
        )
    }));
    h.frame();
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, _| {
                shell
                    .cloud
                    .access
                    .insert(account.clone(), affine_client::auth::AccountAccess::Sealed);
            })
            .unwrap();
    });
    // Press Enter before the next frame: must settle false, never true.
    h.press_shortcut_now("enter");
    h.platform.run_until_parked();
    assert_eq!(*sealed_results.borrow(), vec![false]);
    let sealed_open = Rc::new(RefCell::new(Vec::new()));
    assert!(!h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.sealed_open",
                false,
                None,
                sealed_open.clone(),
            ),
            cx,
        )
    }));
    assert!(sealed_open.borrow().is_empty());

    // SignedOut cloud account also blocks open.
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, _| {
                shell.cloud.access.insert(
                    account.clone(),
                    affine_client::auth::AccountAccess::SignedOut,
                );
            })
            .unwrap();
    });
    let signed_out_open = Rc::new(RefCell::new(Vec::new()));
    assert!(!h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.signed_out_open",
                false,
                None,
                signed_out_open.clone(),
            ),
            cx,
        )
    }));
    assert!(signed_out_open.borrow().is_empty());

    // Restore Active access and verify same-turn reopen reconciles stale confirm first.
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, _| {
                shell
                    .cloud
                    .access
                    .insert(account.clone(), affine_client::auth::AccountAccess::Active);
            })
            .unwrap();
    });
    let stale_before_reopen = Rc::new(RefCell::new(Vec::new()));
    let fresh_reopen = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.stale_same_turn",
                false,
                None,
                stale_before_reopen.clone(),
            ),
            cx,
        )
    }));
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, _| {
                shell.cloud.session_epochs.insert(account.clone(), 3);
            })
            .unwrap();
    });
    // Without rendering a frame, opening a new confirm reconciles the stale one first.
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.fresh_same_turn",
                false,
                None,
                fresh_reopen.clone(),
            ),
            cx,
        )
    }));
    h.frame();
    assert_eq!(*stale_before_reopen.borrow(), vec![false]);
    assert!(fresh_reopen.borrow().is_empty());
    h.press_key("enter");
    assert_eq!(*fresh_reopen.borrow(), vec![true]);

    // 2e. Explorer modal preemption blocks open and settles active confirm false once.
    let shell_entity = h.app.update(|cx| h.handle.entity(cx).unwrap());
    let explorer_modal_id = shell_entity.entity_id();
    h.app.update(|cx| {
        crate::views_extra::set_test_explorer_modal(&shell_entity, explorer_modal_id, true, cx);
    });
    let blocked_by_explorer = Rc::new(RefCell::new(Vec::new()));
    assert!(!h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.explorer_blocked",
                false,
                None,
                blocked_by_explorer.clone(),
            ),
            cx,
        )
    }));
    assert!(blocked_by_explorer.borrow().is_empty());
    h.app.update(|cx| {
        crate::views_extra::set_test_explorer_modal(&shell_entity, explorer_modal_id, false, cx);
    });
    let preempted_by_explorer = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.explorer_preempt",
                false,
                None,
                preempted_by_explorer.clone(),
            ),
            cx,
        )
    }));
    h.app.update(|cx| {
        crate::views_extra::set_test_explorer_modal(&shell_entity, explorer_modal_id, true, cx);
    });
    h.frame();
    assert_eq!(*preempted_by_explorer.borrow(), vec![false]);
    h.app.update(|cx| {
        crate::views_extra::set_test_explorer_modal(&shell_entity, explorer_modal_id, false, cx);
    });
    drop(shell_entity);

    // 2f. Trash confirm preemption blocks open.
    let trashed_doc_id = h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, cx| {
                let doc_id = shell
                    .state
                    .create_new_doc(affine_store::directory::DocMode::Page);
                assert!(shell.state.trash_doc(&doc_id));
                shell.state.navigate_active_pane(crate::DesktopRoute::Trash);
                cx.notify();
                doc_id
            })
            .unwrap()
    });
    h.frame();
    let delete_btn_id = format!("desktop.trash.delete.{trashed_doc_id}");
    let delete_trash_pt = h.snapshot_center(&delete_btn_id);
    h.click_point(delete_trash_pt);
    h.frame();
    let blocked_by_trash = Rc::new(RefCell::new(Vec::new()));
    assert!(!h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.trash_blocked",
                false,
                None,
                blocked_by_trash.clone(),
            ),
            cx,
        )
    }));
    assert!(blocked_by_trash.borrow().is_empty());
    h.press_key("escape");
    h.frame();

    // 2g. Stale seq replay does not affect a newly opened confirm modal.
    let old_results = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec("contrib.confirm.old_seq", false, None, old_results.clone()),
            cx,
        )
    }));
    let old_seq = h.app.update(|cx| {
        h.handle
            .update(cx, |shell, _, _| {
                shell.contributions.confirm.active.as_ref().unwrap().seq
            })
            .unwrap()
    });
    h.frame();
    h.press_key("escape");
    assert_eq!(*old_results.borrow(), vec![false]);

    let new_results = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec("contrib.confirm.new_seq", false, None, new_results.clone()),
            cx,
        )
    }));
    h.frame();
    h.app.update(|cx| {
        h.handle
            .update(cx, |shell, window, cx| {
                shell.settle_contributed_confirm(Some(old_seq), true, Some(window), cx);
                assert!(
                    shell.has_contributed_confirm(),
                    "stale seq replay must not settle the newer confirm modal"
                );
            })
            .unwrap();
    });
    h.platform.run_until_parked();
    assert!(new_results.borrow().is_empty());
    h.press_key("enter");
    assert_eq!(*new_results.borrow(), vec![true]);

    // 3. Entity/window release settles false once.
    let release_results = Rc::new(RefCell::new(Vec::new()));
    assert!(h.app.update(|cx| {
        h.confirm.open(
            test_spec(
                "contrib.confirm.release",
                true,
                None,
                release_results.clone(),
            ),
            cx,
        )
    }));
    h.app.update(|cx| {
        h.handle
            .update(cx, |_, win, _| win.remove_window())
            .unwrap();
    });
    h.platform.run_until_parked();
    assert_eq!(*release_results.borrow(), vec![false]);
}

#[test]
fn confirm_modal_window_close_with_strong_shell_ref_settles_and_blocks_reopen() {
    let h = ConfirmTestHarness::open();
    let held_shell = h.app.update(|cx| h.handle.entity(cx).unwrap());
    let cycle_shell = held_shell.clone();
    let results = Rc::new(RefCell::new(Vec::new()));
    let results_cb = results.clone();
    let reopen_in_cb = h.confirm.clone();

    assert!(h.app.update(|cx| {
        h.confirm.open(
            ConfirmDialogSpec {
                id: "contrib.confirm.window_close_cycle",
                title: "Cycle Confirm".into(),
                body: "Holds strong shell entity".into(),
                confirm_label: "OK".into(),
                cancel_label: None,
                destructive: false,
                on_result: Box::new(move |confirmed, cx| {
                    // Keep strong shell reference captured inside on_result.
                    let _ = &cycle_shell;
                    results_cb.borrow_mut().push(confirmed);
                    assert!(
                        !reopen_in_cb.open(
                            ConfirmDialogSpec {
                                id: "contrib.confirm.reopen_during_close",
                                title: "Blocked".into(),
                                body: "Must not reopen after window close".into(),
                                confirm_label: "OK".into(),
                                cancel_label: None,
                                destructive: false,
                                on_result: Box::new(|_, _| {
                                    panic!("blocked reopen must not invoke on_result");
                                }),
                            },
                            cx,
                        ),
                        "old handle must not reopen during window-close settlement"
                    );
                }),
            },
            cx,
        )
    }));

    // Close the window while both `held_shell` and `on_result` retain strong refs to the shell.
    h.app.update(|cx| {
        h.handle
            .update(cx, |_, win, _| win.remove_window())
            .unwrap();
    });
    h.platform.run_until_parked();

    assert_eq!(
        *results.borrow(),
        vec![false],
        "window close must settle false even when strong shell references remain"
    );

    // Even while `held_shell` keeps the entity alive, old handles cannot reopen a confirm modal.
    assert!(!h.app.update(|cx| {
        h.confirm.open(
            ConfirmDialogSpec {
                id: "contrib.confirm.reopen_after_close",
                title: "Blocked".into(),
                body: "Must not reopen after window close".into(),
                confirm_label: "OK".into(),
                cancel_label: None,
                destructive: false,
                on_result: Box::new(|_, _| {
                    panic!("reopen after window close must not invoke on_result");
                }),
            },
            cx,
        )
    }));
    drop(held_shell);
}
