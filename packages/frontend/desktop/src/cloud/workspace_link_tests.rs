//! Native links share the desktop workbench and the cloud restore lifecycle.
#![cfg(not(target_family = "wasm"))]

use std::{rc::Rc, time::Duration};

use affine_client::{
    auth::{AccountAccess, StoredCredential},
    host::PlatformKind,
};
use affine_store::{
    CanonicalOrigin,
    workspace_db::{NavigationEdit, WorkspaceCollection, WorkspaceTag},
};
use blocksuite_playground_doc::{
    client_id_from_seed,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};

use super::{
    WorkspaceLinkDestination, WorkspaceLinkRoute,
    account_ops::tests::{Fake, Harness, cookie_record, scope},
    last_workspace_tests::{
        add_replica_page, bound, other_route, release_catalog, release_open, tick_cloud, workspace,
    },
};
use crate::{DesktopModal, DesktopRoute, DesktopShellView};

const OTHER_USER: &str = "zoe";

fn native_link_start(
    hold_catalog: bool,
    hold_open: bool,
    second_origin: Option<CanonicalOrigin>,
) -> Harness {
    let fake = Rc::new(Fake::default());
    let mut record = cookie_record("lin", false);
    record.credential = StoredCredential::Tokens {
        access_token: "access".into(),
        refresh_token: "refresh".into(),
        access_expires_at_ms: None,
    };
    let mut second = cookie_record(OTHER_USER, false);
    second.credential = record.credential.clone();
    if let Some(origin) = second_origin {
        second.scope.origin = origin;
    }
    *fake.credentials.borrow_mut() = Some(record);
    *fake.second.borrow_mut() = Some(second);
    *fake.catalog.borrow_mut() = vec![workspace("ws-1")];
    fake.catalog_held.borrow_mut().0 = hold_catalog;
    fake.open_held.borrow_mut().0 = hold_open;
    Harness::with_cloud(PlatformKind::Desktop, fake, |cloud| cloud)
}

fn select_other_account(view: &mut DesktopShellView) {
    let mut other = scope();
    other.user_id = OTHER_USER.into();
    assert_eq!(view.cloud.access(&other), AccountAccess::Active);
    view.cloud.active_scope = Some(other);
}

fn submit_native_link(harness: &Harness, server: &str, workspace: &str, route: DesktopRoute) {
    harness.shell(|view, cx| {
        view.open_desktop_workspace_link(
            workspace,
            Some(affine_store::CanonicalOrigin::parse(server).unwrap()),
            WorkspaceLinkRoute {
                destination: WorkspaceLinkDestination::Workbench(route),
                new_tab: true,
                mode: None,
                block_ids: Vec::new(),
                element_ids: Vec::new(),
            },
            cx,
        );
    });
    harness.platform.run_until_parked();
}

#[test]
fn a_native_link_uses_the_primary_mode_and_prefers_elements_in_edgeless() {
    use std::collections::BTreeSet;

    use crate::{DesktopAppState, DocViewMode, editor_host::tests::open_test_shell};
    use ui_tokens::ThemeMode;

    for (mode, expected) in [
        (None, DocViewMode::Edgeless),
        (Some(DocViewMode::Page), DocViewMode::Page),
    ] {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09");
        let (platform, app, shell, window) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    let workspace = view.state.store.active_workspace().id.clone();
                    assert!(view.open_desktop_workspace_link(
                        &workspace,
                        None,
                        WorkspaceLinkRoute {
                            destination: WorkspaceLinkDestination::Workbench(DesktopRoute::Doc(
                                "doc-board".into()
                            )),
                            new_tab: true,
                            mode,
                            block_ids: vec!["note-board".into()],
                            element_ids: vec!["shape-sidebar".into()],
                        },
                        cx,
                    ));
                })
                .unwrap();
        });
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    let pane = view.state.split.active();
                    assert_eq!(pane.active_mode(), expected);
                    let editor = view.editor_host().pane_entity(pane.id).unwrap();
                    let selected = if expected == DocViewMode::Edgeless {
                        BTreeSet::from(["shape-sidebar".to_owned()])
                    } else {
                        BTreeSet::new()
                    };
                    assert_eq!(editor.read(cx).edgeless_selection(), &selected);
                })
                .unwrap();
        });
    }
}

#[test]
fn a_journal_link_in_a_new_tab_has_one_history_entry() {
    use crate::{DesktopAppState, editor_host::tests::open_test_shell};
    use ui_tokens::ThemeMode;

    const TODAY: &str = "doc-journal-today";
    for has_journal in [false, true] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09");
        if !has_journal {
            assert!(state.store.trash_doc(TODAY, state.logical_clock_ms));
        }
        let (_, app, shell, _) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    let workspace = view.state.store.active_workspace().id.clone();
                    let original = view.state.split.active().active_tab().clone();
                    assert!(view.open_desktop_workspace_link(
                        &workspace,
                        None,
                        WorkspaceLinkRoute {
                            destination: WorkspaceLinkDestination::Workbench(
                                DesktopRoute::Journals
                            ),
                            new_tab: true,
                            mode: None,
                            block_ids: Vec::new(),
                            element_ids: Vec::new(),
                        },
                        cx,
                    ));
                    let pane = view.state.split.active();
                    let expected = if has_journal {
                        DesktopRoute::Doc(TODAY.into())
                    } else {
                        DesktopRoute::Journals
                    };
                    assert!(pane.tabs.contains(&original));
                    assert_eq!(pane.active_route(), &expected);
                    assert_eq!(
                        pane.history.entries().len(),
                        1,
                        "a new Journals tab has one entry (today exists: {has_journal})"
                    );
                    assert!(!pane.history.can_back());
                })
                .unwrap();
        });
    }
}

#[test]
fn a_native_link_target_remains_available_after_dismissing_a_shell_overlay() {
    use crate::{DesktopAppState, editor_host::tests::open_test_shell};
    use ui_tokens::ThemeMode;

    for overlay in ["settings", "search", "admin", "peek"] {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09");
        let (platform, app, shell, window) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| match overlay {
                    "settings" => view.state.open_settings(),
                    "search" => view.state.open_quick_search(),
                    "admin" => {
                        let account = scope();
                        view.cloud
                            .access
                            .insert(account.clone(), AccountAccess::Active);
                        view.cloud.session_epochs.insert(account.clone(), 1);
                        view.cloud.admin_viewers.insert(account.clone(), (1, true));
                        view.cloud.active_scope = Some(account);
                        view.open_admin_panel(cx);
                        view.admin
                            .session
                            .as_mut()
                            .unwrap()
                            .form
                            .insert("name", "Unsaved draft".into());
                    }
                    _ => view.state.open_peek_view("doc-sync"),
                })
                .unwrap();
        });
        window.request_frame();
        platform.run_until_parked();
        let blocked = app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    assert!(view.has_open_shell_overlay(), "{overlay}");
                    let workspace = view.state.store.active_workspace().id.clone();
                    assert!(view.open_desktop_workspace_link(
                        &workspace,
                        None,
                        WorkspaceLinkRoute {
                            destination: WorkspaceLinkDestination::Workbench(DesktopRoute::Trash),
                            new_tab: true,
                            mode: None,
                            block_ids: Vec::new(),
                            element_ids: Vec::new(),
                        },
                        cx,
                    ));
                    assert_eq!(
                        view.state.split.active().active_route(),
                        &DesktopRoute::Trash
                    );
                    if overlay == "admin" {
                        let draft = &view.admin.session.as_ref().unwrap().form["name"];
                        assert_eq!(draft, "Unsaved draft");
                    }
                    view.has_open_shell_overlay()
                })
                .unwrap()
        });
        eprintln!("{overlay}: destination blocked after open = {blocked}");
        window.request_frame();
        platform.run_until_parked();
        if blocked {
            app.update(|cx| {
                ui::AnyWindowHandle::from(shell)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(ui::Keystroke::parse("escape").unwrap(), cx);
                    })
                    .unwrap();
            });
            window.request_frame();
            platform.run_until_parked();
        }
        app.update(|cx| {
            shell
                .update(cx, |view, _, _| {
                    assert!(!view.has_open_shell_overlay(), "{overlay}");
                    assert_eq!(
                        view.state.split.active().active_route(),
                        &DesktopRoute::Trash
                    );
                })
                .unwrap();
        });
    }
}

#[test]
fn a_native_link_waits_for_the_signed_in_servers_catalog_and_opens_a_late_doc_once() {
    for hold_catalog in [false, true] {
        let harness = native_link_start(hold_catalog, false, None);
        let origin = scope().origin;
        let doc = DesktopRoute::Doc("doc-later".into());
        let (prior_visit, prior_route) = harness.shell(|view, _| {
            (
                view.workspace_link_visit(),
                view.state.split.active().active_route().clone(),
            )
        });
        submit_native_link(&harness, origin.as_str(), "ws-1", doc.clone());
        if hold_catalog {
            assert!(harness.fake.opened.borrow().is_empty());
            harness.shell(|view, _| {
                assert!(view.cloud.restore.is_some());
                assert_eq!(view.state.split.active().active_route(), &prior_route);
                assert!(!view.workspace_link_visit_is_current(&prior_visit));
            });
            release_catalog(&harness);
        }
        assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
        let original_tabs = harness.shell(|view, cx| {
            assert!(view.cloud.pending_link_route.is_some());
            view.start_web_cloud_clock(|| 0, cx);
            add_replica_page(view, "doc-later");
            view.state.split.active().tabs.len()
        });
        tick_cloud(&harness);
        tick_cloud(&harness);
        harness.shell(|view, _| {
            let pane = view.state.split.active();
            assert_eq!(*pane.active_route(), doc);
            assert!(view.state.store.get_doc("doc-later").is_some());
            assert_eq!(pane.tabs.len(), original_tabs + 1);
            assert!(view.cloud.pending_link_route.is_none());
        });
        assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
    }
}

#[cfg(test)]
mod missing_doc_links {
    use affine_client::WorkspaceSyncProgress;

    use super::*;

    fn mark_synced(view: &mut DesktopShellView) {
        let binding = view.cloud.binding.as_ref().unwrap();
        let (account, remote) = (binding.scope.clone(), binding.remote_id.clone());
        let epoch = view.cloud.session_epochs.get(&account).copied();
        let progress = view.cloud.sync_progress.entry(account).or_default();
        progress.insert(remote, (epoch, WorkspaceSyncProgress::Synced));
    }

    #[test]
    fn a_native_link_to_a_doc_that_the_catalog_lists_late_selects_its_block_after_the_sync() {
        const DOC: &str = "doc-later";
        let harness = native_link_start(false, false, None);
        harness.shell(|view, cx| {
            let link = WorkspaceLinkRoute {
                destination: WorkspaceLinkDestination::Workbench(DesktopRoute::Doc(DOC.into())),
                new_tab: true,
                mode: None,
                block_ids: vec!["target".into()],
                element_ids: Vec::new(),
            };
            assert!(view.open_desktop_workspace_link("ws-1", Some(scope().origin), link, cx));
        });
        harness.platform.run_until_parked();
        // The synced replica lacks the document, so the link opens `DocNotFound` first.
        harness.shell(|view, cx| {
            view.start_web_cloud_clock(|| 0, cx);
            mark_synced(view);
            assert!(view.retry_cloud_link_route(cx));
            assert_eq!(view.state.split.active().active_route().doc_id(), Some(DOC));
            assert!(!view.state.visible_doc_ids().contains(&DOC.to_owned()));
            cx.notify();
        });
        let window = harness.platform.windows().into_iter().next().unwrap();
        window.request_frame();
        harness.platform.run_until_parked();
        // The catalog and then the body of the document arrive.
        harness.shell(|view, _| add_replica_page(view, DOC));
        tick_cloud(&harness);
        tick_cloud(&harness);
        harness.shell(|view, _| {
            assert!(view.state.visible_doc_ids().contains(&DOC.to_owned()));
            deliver_linked_page_body(view, DOC);
        });
        tick_cloud(&harness);
        tick_cloud(&harness);
        window.request_frame();
        harness.platform.run_until_parked();
        harness.shell(|view, cx| {
            let pane = view.state.split.active();
            assert_eq!(pane.active_route().doc_id(), Some(DOC));
            assert!(view.state.store.get_doc(DOC).unwrap().is_hydrated());
            let editor = view.editor_host().rendered_pane_entity(pane.id).unwrap();
            assert_eq!(editor.read(cx).block_selection(), ["target"]);
        });
    }

    #[test]
    fn a_native_new_tab_link_to_a_missing_doc_waits_for_the_synced_replica_then_keeps_not_found() {
        let harness = native_link_start(false, false, None);
        let doc = DesktopRoute::Doc("doc-never".into());
        submit_native_link(&harness, scope().origin.as_str(), "ws-1", doc.clone());
        assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
        harness.shell(|view, cx| {
            // While the replica syncs, the link waits for the document.
            assert!(!view.retry_cloud_link_route(cx));
            assert!(view.cloud.pending_link_route.is_some());
            let tabs = view.state.split.active().tabs.len();
            let account = view.cloud.binding.as_ref().unwrap().scope.clone();
            mark_synced(view);
            assert!(view.retry_cloud_link_route(cx));
            assert!(view.cloud.pending_link_route.is_none());
            // The link asked for a new tab and selects the account of its workspace.
            assert_eq!(view.state.split.active().tabs.len(), tabs + 1);
            assert_eq!(view.cloud.active_scope, Some(account));
            assert_eq!(view.state.split.active().active_route(), &doc);
            let visible = view.state.visible_doc_ids();
            assert!(!visible.contains(&"doc-never".to_owned()));
            // A metadata change of another document keeps the route.
            view.state.store.touch_meta();
            view.state.reconcile_doc_routes();
            assert_eq!(view.state.split.active().active_route(), &doc);
            assert!(!view.retry_cloud_link_route(cx));
        });
    }
}

fn deliver_linked_page_body(view: &DesktopShellView, id: &str) {
    let mut page = PageDocSession::new(id, client_id_from_seed(83)).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "Replica document".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("root"),
        None,
        2,
    )
    .unwrap();
    page.add_block(
        "target",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "The body arrived after the catalog.".into(),
        },
        Some("note"),
        None,
        3,
    )
    .unwrap();
    view.cloud
        .binding
        .as_ref()
        .unwrap()
        .session
        .lock()
        .unwrap()
        .register_loaded_doc(id, page);
}

#[test]
fn a_native_selection_link_hydrates_the_doc_before_opening_once_unless_cancelled() {
    const DOC: &str = "doc-later";

    for scenario in ["success", "navigation", "timeout", "account"] {
        let harness = native_link_start(false, false, None);
        harness.shell(|view, cx| {
            assert!(view.open_desktop_workspace_link(
                "ws-1",
                Some(scope().origin),
                WorkspaceLinkRoute {
                    destination: WorkspaceLinkDestination::Workbench(DesktopRoute::Doc(DOC.into())),
                    new_tab: true,
                    mode: None,
                    block_ids: vec!["target".into()],
                    element_ids: Vec::new(),
                },
                cx,
            ));
        });
        harness.platform.run_until_parked();
        assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
        let original_tabs = harness.shell(|view, cx| {
            view.start_web_cloud_clock(|| 0, cx);
            add_replica_page(view, DOC);
            view.state.split.active().tabs.len()
        });
        tick_cloud(&harness);
        let shown = harness.shell(|view, _| {
            assert!(
                !view.state.store.get_doc(DOC).unwrap().is_hydrated(),
                "{scenario}"
            );
            assert!(view.cloud.pending_link_route.is_some(), "{scenario}");
            assert_eq!(
                view.state.split.active().active_route(),
                &DesktopRoute::AllDocs
            );
            assert_eq!(view.state.split.active().tabs.len(), original_tabs);
            if scenario == "navigation" {
                view.state.navigate_active_pane(other_route(view));
            } else if scenario == "account" {
                select_other_account(view);
            }
            view.state.split.active().active_route().clone()
        });
        if scenario == "timeout" {
            harness.platform.advance_clock(Duration::from_secs(30));
        }
        harness.shell(|view, _| deliver_linked_page_body(view, DOC));
        tick_cloud(&harness);
        tick_cloud(&harness);
        let window = harness.platform.windows().into_iter().next().unwrap();
        window.request_frame();
        harness.platform.run_until_parked();
        harness.shell(|view, cx| {
            let pane = view.state.split.active();
            assert!(view.cloud.pending_link_route.is_none(), "{scenario}");
            if scenario == "success" {
                assert_eq!(pane.active_route().doc_id(), Some(DOC));
                assert_eq!(pane.tabs.len(), original_tabs + 1);
                assert!(view.state.store.get_doc(DOC).unwrap().is_hydrated());
                let editor = view.editor_host().pane_entity(pane.id).unwrap();
                assert_eq!(editor.read(cx).block_selection(), ["target"]);
            } else {
                assert_eq!(pane.active_route(), &shown, "{scenario}");
                assert_eq!(pane.tabs.len(), original_tabs, "{scenario}");
                assert!(
                    !view.state.store.get_doc(DOC).unwrap().is_hydrated(),
                    "{scenario}"
                );
            }
        });
        assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
    }
}

#[test]
fn a_native_link_drops_an_unlisted_workspace_or_a_late_open_after_navigation_or_account_change() {
    for scenario in [
        "missing",
        "wrong server",
        "navigation",
        "account",
        "new sign-in",
    ] {
        let during_open = matches!(scenario, "account" | "new sign-in");
        let harness = native_link_start(!during_open, during_open, None);
        let origin = scope().origin;
        let server = if scenario == "wrong server" {
            "https://other.example"
        } else {
            origin.as_str()
        };
        let id = if scenario == "missing" {
            "not-listed"
        } else {
            "ws-1"
        };
        submit_native_link(&harness, server, id, DesktopRoute::Trash);
        let shown = harness.shell(|view, cx| {
            if scenario == "navigation" {
                view.state.navigate_active_pane(other_route(view));
            } else if scenario == "account" {
                select_other_account(view);
            } else if scenario == "new sign-in" {
                view.note_sign_in(&scope());
            }
            cx.notify();
            view.state.split.active().active_route().clone()
        });
        if during_open {
            release_open(&harness);
        } else {
            release_catalog(&harness);
            assert!(harness.fake.opened.borrow().is_empty(), "{scenario}");
        }
        assert_eq!(bound(&harness), None, "{scenario}");
        harness.shell(|view, _| {
            assert_eq!(
                *view.state.split.active().active_route(),
                shown,
                "{scenario}"
            );
            assert!(view.cloud.restore.is_none(), "{scenario}");
            assert!(view.cloud.pending_link_route.is_none(), "{scenario}");
        });
    }
}

#[test]
fn a_native_link_keeps_waiting_in_its_bound_account_when_another_origin_was_selected() {
    const DOC: &str = "doc-later";
    let other_origin = CanonicalOrigin::parse("https://other.example").unwrap();
    for (route, metadata) in [
        (DesktopRoute::Doc(DOC.into()), None),
        (
            DesktopRoute::Tag("tag-later".into()),
            Some(NavigationEdit::CreateTag(WorkspaceTag {
                id: "tag-later".into(),
                name: "A replica tag".into(),
                color: "blue".into(),
            })),
        ),
        (
            DesktopRoute::Collection("collection-later".into()),
            Some(NavigationEdit::CreateCollection(WorkspaceCollection {
                id: "collection-later".into(),
                name: "A replica collection".into(),
                allow_list: Vec::new(),
                filters: Vec::new(),
            })),
        ),
    ] {
        let harness = native_link_start(false, false, Some(other_origin.clone()));
        harness.shell(|view, cx| {
            view.select_cloud_workspace(scope(), "ws-1".into(), "Team".into(), cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
        let mut other = scope();
        other.origin = other_origin.clone();
        other.user_id = OTHER_USER.into();
        let original_tabs = harness.shell(|view, cx| {
            assert_eq!(view.cloud.access(&other), AccountAccess::Active);
            view.cloud.active_scope = Some(other.clone());
            view.start_web_cloud_clock(|| 0, cx);
            add_replica_page(view, DOC);
            view.state.split.active().tabs.len()
        });
        tick_cloud(&harness);
        harness.shell(|view, cx| {
            assert!(!view.state.store.get_doc(DOC).unwrap().is_hydrated());
            assert!(view.open_desktop_workspace_link(
                "ws-1",
                Some(scope().origin),
                WorkspaceLinkRoute {
                    destination: WorkspaceLinkDestination::Workbench(route.clone()),
                    new_tab: true,
                    mode: None,
                    block_ids: if metadata.is_none() {
                        vec!["target".into()]
                    } else {
                        Vec::new()
                    },
                    element_ids: Vec::new(),
                },
                cx,
            ));
            assert!(view.cloud.pending_link_route.is_some());
        });
        tick_cloud(&harness);
        harness.shell(|view, _| {
            assert!(
                view.cloud.pending_link_route.is_some(),
                "the bound link lost its wait for {route:?}"
            );
            assert_eq!(view.cloud.active_scope.as_ref(), Some(&other));
            if let Some(edit) = &metadata {
                let session = view.cloud.binding.as_ref().unwrap().session.lock().unwrap();
                session
                    .directory()
                    .lock_directory()
                    .db_mut()
                    .edit_navigation(edit, 3)
                    .unwrap();
            } else {
                deliver_linked_page_body(view, DOC);
            }
        });
        tick_cloud(&harness);
        tick_cloud(&harness);
        harness.shell(|view, _| {
            let pane = view.state.split.active();
            assert_eq!(pane.active_route(), &route);
            assert_eq!(pane.tabs.len(), original_tabs + 1);
            assert!(view.cloud.pending_link_route.is_none());
            assert_eq!(view.cloud.active_scope.as_ref(), Some(&scope()));
            assert_eq!(view.cloud.binding.as_ref().unwrap().scope, scope());
            assert_eq!(
                view.state.current_scope().server_endpoint,
                scope().origin.as_str()
            );
        });
        assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
    }
}

fn open_admin_draft(view: &mut DesktopShellView, cx: &mut ui::Context<DesktopShellView>) {
    let account = view.cloud.active_scope.clone().unwrap();
    let epoch = view.cloud.session_epochs[&account];
    view.cloud.admin_viewers.insert(account, (epoch, true));
    view.open_admin_panel(cx);
    view.admin
        .session
        .as_mut()
        .unwrap()
        .form
        .insert("name", "Unsaved draft".into());
}

fn assert_admin_draft(view: &DesktopShellView) {
    assert_eq!(view.state.modal, Some(DesktopModal::Admin));
    assert_eq!(
        view.admin.session.as_ref().unwrap().form["name"],
        "Unsaved draft"
    );
}

#[test]
fn a_native_cloud_link_keeps_admin_input_before_and_during_a_workspace_open() {
    let mut other = scope();
    other.origin = CanonicalOrigin::parse("https://other.example").unwrap();
    other.user_id = OTHER_USER.into();
    for draft_during_open in [false, true] {
        let harness = native_link_start(false, draft_during_open, Some(other.origin.clone()));
        let original = harness.shell(|view, cx| {
            view.cloud.active_scope = Some(other.clone());
            view.state.navigate_active_pane(DesktopRoute::Trash);
            if !draft_during_open {
                open_admin_draft(view, cx);
            }
            view.workspace_link_visit().start
        });
        submit_native_link(
            &harness,
            scope().origin.as_str(),
            "ws-1",
            DesktopRoute::Tag("never-arrives".into()),
        );
        if draft_during_open {
            harness.shell(|view, cx| {
                assert!(view.cloud.restore.is_some());
                open_admin_draft(view, cx);
            });
            release_open(&harness);
        } else {
            assert!(harness.fake.opened.borrow().is_empty());
        }
        harness.platform.windows()[0].request_frame();
        harness.platform.run_until_parked();
        assert_eq!(bound(&harness), None);
        harness.shell(|view, cx| {
            assert_admin_draft(view);
            assert_eq!(view.cloud.active_scope.as_ref(), Some(&other));
            assert!(view.cloud.restore.is_none());
            assert!(view.cloud.pending_link_route.is_none());
            view.state.close_modal();
            view.admin.close();
            view.start_web_cloud_clock(|| 0, cx);
        });
        tick_cloud(&harness);
        harness.shell(|view, _| {
            assert_eq!(view.workspace_link_visit().start, original);
            assert!(view.cloud.binding.is_none());
        });
    }
}

#[test]
fn a_waiting_native_link_keeps_admin_input_and_only_opens_in_the_same_scope() {
    let mut other = scope();
    other.origin = CanonicalOrigin::parse("https://other.example").unwrap();
    other.user_id = OTHER_USER.into();
    for account in [scope(), other.clone()] {
        let harness = native_link_start(false, false, Some(other.origin.clone()));
        harness.shell(|view, cx| {
            view.select_cloud_workspace(scope(), "ws-1".into(), "Team".into(), cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
        let route = DesktopRoute::Doc("doc-later".into());
        let original = harness.shell(|view, cx| {
            view.cloud.active_scope = Some(account.clone());
            view.start_web_cloud_clock(|| 0, cx);
            view.workspace_link_visit().start
        });
        submit_native_link(&harness, scope().origin.as_str(), "ws-1", route.clone());
        harness.shell(|view, cx| {
            assert!(view.cloud.pending_link_route.is_some());
            open_admin_draft(view, cx);
            add_replica_page(view, "doc-later");
        });
        tick_cloud(&harness);
        harness.platform.windows()[0].request_frame();
        harness.platform.run_until_parked();
        harness.shell(|view, _| {
            assert_admin_draft(view);
            assert_eq!(view.cloud.active_scope.as_ref(), Some(&account));
            assert!(view.cloud.pending_link_route.is_none());
            if account == scope() {
                assert_eq!(view.state.split.active().active_route(), &route);
            } else {
                assert_eq!(view.workspace_link_visit().start, original);
            }
            view.state.close_modal();
            view.admin.close();
        });
        tick_cloud(&harness);
        if account != scope() {
            harness.shell(|view, _| assert_eq!(view.workspace_link_visit().start, original));
        }
        assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
    }
}

#[test]
fn a_native_settings_link_keeps_search_composition_and_opens_after_a_new_request() {
    use ui::PlatformWindow as _;

    let harness = native_link_start(false, false, None);
    let original = harness.shell(|view, _| {
        view.state.open_quick_search();
        view.workspace_link_visit().start
    });
    harness.platform.windows()[0].request_frame();
    harness.platform.run_until_parked();
    let mut window = harness.platform.windows()[0].clone();
    let mut input = window.take_input_handler().expect("search input");
    input.replace_and_mark_text_in_range(None, "中文", Some(1..1));
    let marked = input.marked_text_range().expect("search composition");
    window.set_input_handler(input);
    let submit_settings = |view: &mut DesktopShellView, cx: &mut ui::Context<DesktopShellView>| {
        let workspace = view.state.store.active_workspace().id.clone();
        view.open_desktop_workspace_link(
            &workspace,
            None,
            WorkspaceLinkRoute {
                destination: WorkspaceLinkDestination::Settings,
                new_tab: true,
                mode: None,
                block_ids: Vec::new(),
                element_ids: Vec::new(),
            },
            cx,
        )
    };
    assert!(!harness.shell(submit_settings));
    harness.platform.run_until_parked();
    let mut input = window.take_input_handler().expect("search input");
    assert_eq!(input.marked_text_range(), Some(marked));
    input.unmark_text();
    window.set_input_handler(input);
    harness.shell(|view, cx| {
        assert!(view.state.quick_search.open);
        assert_eq!(view.state.quick_search.query, "中文");
        view.start_web_cloud_clock(|| 0, cx);
    });
    tick_cloud(&harness);
    harness.shell(|view, _| {
        assert_eq!(view.workspace_link_visit().start, original);
        assert!(view.state.modal.is_none());
    });
    assert!(harness.shell(submit_settings));
    harness.shell(|view, _| {
        assert_eq!(view.state.modal, Some(DesktopModal::Settings));
        assert!(!view.state.quick_search.open);
    });
}

#[cfg(test)]
mod refusal {
    use std::cell::Cell;

    use affine_store::workspace_db::WorkspaceRootDoc;

    use super::*;
    use crate::{LocalDocStore, StoredDocs, workbench::StoredBlobs};

    #[test]
    fn only_an_accepted_native_link_replaces_a_wait_in_the_same_scope() {
        for accepted in [false, true] {
            let harness = native_link_start(false, false, None);
            harness.shell(|view, cx| {
                view.select_cloud_workspace(scope(), "ws-1".into(), "Team".into(), cx);
            });
            harness.platform.run_until_parked();
            assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
            let original = harness.shell(|view, cx| {
                view.start_web_cloud_clock(|| 0, cx);
                view.state.split.active().active_route().clone()
            });
            let first = DesktopRoute::Doc("first-doc".into());
            let second = DesktopRoute::Doc("second-doc".into());
            submit_native_link(&harness, scope().origin.as_str(), "ws-1", first.clone());
            harness.shell(|view, cx| {
                assert!(view.cloud.pending_link_route.is_some());
                open_admin_draft(view, cx);
                let visit = view.workspace_link_visit();
                assert_eq!(
                    view.open_desktop_workspace_link(
                        "ws-1",
                        Some(scope().origin),
                        WorkspaceLinkRoute {
                            destination: if accepted {
                                WorkspaceLinkDestination::Workbench(second.clone())
                            } else {
                                WorkspaceLinkDestination::Settings
                            },
                            new_tab: true,
                            mode: None,
                            block_ids: Vec::new(),
                            element_ids: Vec::new(),
                        },
                        cx,
                    ),
                    accepted
                );
                assert!(view.cloud.pending_link_route.is_some());
                assert_eq!(view.cloud.nav_gen, visit.nav_gen + u64::from(accepted));
                add_replica_page(view, "first-doc");
            });
            tick_cloud(&harness);
            harness.shell(|view, _| {
                let expected = if accepted { &original } else { &first };
                assert_eq!(view.state.split.active().active_route(), expected);
                assert_admin_draft(view);
                if accepted {
                    assert!(view.cloud.pending_link_route.is_some());
                    add_replica_page(view, "second-doc");
                }
            });
            tick_cloud(&harness);
            harness.shell(|view, _| {
                let expected = if accepted { &second } else { &first };
                assert_eq!(view.state.split.active().active_route(), expected);
                assert!(view.cloud.pending_link_route.is_none());
                assert_admin_draft(view);
            });
        }
    }

    #[derive(Default)]
    struct UnseenLocalWorkspace {
        checks: Cell<usize>,
        loads: Cell<usize>,
    }

    impl LocalDocStore for UnseenLocalWorkspace {
        fn push_update(&self, _workspace: &str, _doc: &str, _update: Vec<u8>) {}
        fn delete_doc(&self, _workspace: &str, _doc: &str) {}
        fn set_route(&self, _workspace: &str, _doc: Option<&str>) {}

        fn has_stored_workspace(&self, workspace: &str) -> bool {
            self.checks.set(self.checks.get() + 1);
            workspace == "ws-1"
        }

        fn load_stored_workspace(
            &self,
            workspace: &str,
        ) -> Option<(String, StoredDocs, StoredBlobs, i64)> {
            self.loads.set(self.loads.get() + 1);
            if workspace != "ws-1" {
                return None;
            }
            let mut root = WorkspaceRootDoc::new(workspace, 42);
            root.initialize_meta().unwrap();
            let docs = [(workspace.to_owned(), vec![root.encode_update_v1().unwrap()])].into();
            Some(("Stored local".into(), docs, StoredBlobs::new(), 1))
        }
    }

    #[test]
    fn a_native_link_does_not_load_a_same_id_local_workspace_until_it_can_switch() {
        let harness = native_link_start(false, false, None);
        let store = Rc::new(UnseenLocalWorkspace::default());
        harness.shell(|view, cx| {
            view.bind_local_workspaces(Vec::new(), store.clone(), 0, cx);
            view.select_cloud_workspace(scope(), "ws-1".into(), "Team".into(), cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
        let submit = |view: &mut DesktopShellView, cx: &mut ui::Context<DesktopShellView>| {
            view.open_desktop_workspace_link(
                "ws-1",
                Some(scope().origin),
                WorkspaceLinkRoute {
                    destination: WorkspaceLinkDestination::Workbench(DesktopRoute::Trash),
                    new_tab: false,
                    mode: None,
                    block_ids: Vec::new(),
                    element_ids: Vec::new(),
                },
                cx,
            )
        };
        harness.shell(|view, cx| {
            open_admin_draft(view, cx);
            let visit = view.workspace_link_visit();
            let workspaces = view.state.store.workspaces.len();
            assert!(!submit(view, cx));
            assert_eq!(store.loads.get(), 0);
            assert_eq!(store.checks.get(), 1);
            assert_eq!(view.state.store.workspaces.len(), workspaces);
            assert!(view.workspace_link_visit_is_current(&visit));
            assert_admin_draft(view);
            view.state.close_modal();
            view.admin.close();
            assert!(submit(view, cx));
            assert_eq!(store.loads.get(), 1);
            assert_eq!(store.checks.get(), 1);
            assert_eq!(view.state.store.active_workspace().id, "ws-1");
            assert!(view.cloud.binding.is_none());
            assert_eq!(
                view.state.split.active().active_route(),
                &DesktopRoute::Trash
            );
        });
    }
}

#[cfg(test)]
mod catalog_refusal {
    use super::*;

    #[test]
    fn a_refused_catalog_target_leaves_the_bound_document_wait() {
        let mut outcomes = Vec::new();
        for target in ["not-listed", "revoked"] {
            let harness = native_link_start(false, false, None);
            harness.shell(|view, cx| {
                view.select_cloud_workspace(scope(), "ws-1".into(), "Team".into(), cx);
            });
            harness.platform.run_until_parked();
            assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
            harness.shell(|view, cx| {
                assert!(!view.cloud.busy);
                assert!(view.cloud.loaded_catalogs.contains(&scope()));
                assert_eq!(view.cloud.active_scope.as_ref(), Some(&scope()));
                if target == "revoked" {
                    view.cloud
                        .accounts
                        .get_mut(&scope())
                        .unwrap()
                        .workspaces
                        .push(workspace(target));
                    view.cloud
                        .workspace_access
                        .insert((scope(), target.to_owned()), AccountAccess::Sealed);
                }
                view.start_web_cloud_clock(|| 0, cx);
            });
            let first = DesktopRoute::Doc("first-doc".into());
            submit_native_link(&harness, scope().origin.as_str(), "ws-1", first.clone());
            let (accepted, waiting, same_generation) = harness.shell(|view, cx| {
                assert!(view.cloud.pending_link_route.is_some());
                let generation = view.cloud.nav_gen;
                let accepted = view.open_desktop_workspace_link(
                    target,
                    Some(scope().origin),
                    WorkspaceLinkRoute {
                        destination: WorkspaceLinkDestination::Workbench(DesktopRoute::Trash),
                        new_tab: true,
                        mode: None,
                        block_ids: Vec::new(),
                        element_ids: Vec::new(),
                    },
                    cx,
                );
                let waiting = view.cloud.pending_link_route.is_some();
                let same_generation = view.cloud.nav_gen == generation;
                add_replica_page(view, "first-doc");
                (accepted, waiting, same_generation)
            });
            tick_cloud(&harness);
            let opened_old_doc =
                harness.shell(|view, _| view.state.split.active().active_route() == &first);
            eprintln!(
                "{target}: accepted={accepted} waiting={waiting} same_generation={same_generation} opened_old_doc={opened_old_doc}"
            );
            outcomes.push((accepted, waiting, same_generation, opened_old_doc));
            assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
        }
        assert_eq!(outcomes, [(false, true, true, true); 2]);
    }
}
