//! The start opens the cloud workspace of the last visit, a link wins over it, a navigation of
//! the user cancels it, and only explicit choices write or remove the record.
#![cfg(not(target_family = "wasm"))]

use std::{cell::RefCell, rc::Rc, time::Duration};

use affine_client::{
    auth::AccountAccess,
    remote::{RemoteError, RemoteWorkspace},
};
use affine_store::workspace_db::PageIdSource;

use super::{
    LastCloudWorkspace, LastWorkspaceStore,
    account_ops::tests::{Fake, Harness, cookie_record, scope},
    cloud_shell_workspace_id,
};
use crate::{DesktopRoute, workbench::LocalDocStore};

struct MemoryStore(Rc<RefCell<Option<String>>>);

impl LastWorkspaceStore for MemoryStore {
    fn load(&self) -> Option<String> {
        self.0.borrow().clone()
    }

    fn save(&self, value: Option<&str>) {
        *self.0.borrow_mut() = value.map(str::to_owned);
    }
}

fn last(id: &str) -> LastCloudWorkspace {
    LastCloudWorkspace {
        scope: scope(),
        workspace_id: id.into(),
    }
}

pub(super) fn workspace(id: &str) -> RemoteWorkspace {
    RemoteWorkspace {
        id: id.into(),
        name: format!("Team {id}"),
        read_only: false,
    }
}

/// A Web Desktop start for `lin` with the stored record `stored`, the link `link`, and a
/// catalog of `catalog`. The catalog answer waits while `held` is `true`.
fn start(
    stored: Option<String>,
    link: Option<String>,
    catalog: &[&str],
    held: bool,
    fake: Fake,
) -> (Harness, Rc<RefCell<Option<String>>>) {
    *fake.credentials.borrow_mut() = Some(cookie_record("lin", false));
    *fake.cookie.borrow_mut() = Some(scope());
    *fake.catalog.borrow_mut() = catalog.iter().map(|id| workspace(id)).collect();
    fake.catalog_held.borrow_mut().0 = held;
    let record = Rc::new(RefCell::new(stored));
    let store = MemoryStore(record.clone());
    let harness = Harness::web_with_cloud(Rc::new(fake), |cloud| {
        cloud.with_last_workspace(Rc::new(store), link)
    });
    (harness, record)
}

pub(super) fn release_catalog(harness: &Harness) {
    let waker = {
        let mut held = harness.fake.catalog_held.borrow_mut();
        held.0 = false;
        held.1.take()
    };
    waker.expect("held catalog answer").wake();
    harness.platform.run_until_parked();
}

/// The remote ID of the bound cloud workspace, when the active workspace is one.
pub(super) fn bound(harness: &Harness) -> Option<String> {
    harness.shell(|view, _| {
        let active = view.state.store.active_workspace().id.clone();
        (view.cloud.binding.as_ref())
            .filter(|binding| binding.shell_id == active)
            .map(|binding| binding.remote_id.clone())
    })
}

#[test]
fn the_start_opens_the_last_cloud_workspace_once_the_catalog_lists_it() {
    let stored = Some(last("ws-1").encode());
    let (harness, record) = start(
        stored.clone(),
        None,
        &["ws-2", "ws-1"],
        true,
        Fake::default(),
    );
    // The local workspace of the start shows until the catalog answers, and keeps the record.
    assert_eq!(bound(&harness), None);
    assert_eq!(*record.borrow(), stored);
    release_catalog(&harness);
    assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
    assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
    assert_eq!(*record.borrow(), stored);
}

#[test]
fn a_link_wins_over_the_record() {
    let stored = Some(last("ws-1").encode());
    let cloud_link = cloud_shell_workspace_id(&scope(), "ws-2");
    // (case, link, workspace that opens)
    for (case, link, opens) in [
        ("cloud link", Some(cloud_link), Some("ws-2")),
        (
            "link of an unknown cloud workspace",
            Some("cloud-gone".to_owned()),
            None,
        ),
        (
            "link of a local workspace",
            Some("missing-local".to_owned()),
            None,
        ),
    ] {
        let (harness, record) = start(
            stored.clone(),
            link,
            &["ws-1", "ws-2"],
            false,
            Fake::default(),
        );
        assert_eq!(bound(&harness).as_deref(), opens, "{case}");
        let opened = harness.fake.opened.borrow().clone();
        assert_eq!(opened, opens.into_iter().collect::<Vec<_>>(), "{case}");
        // A link that opens a workspace is an explicit open: it becomes the record.
        let expected = opens.map_or(stored.clone(), |id| Some(last(id).encode()));
        assert_eq!(*record.borrow(), expected, "{case}");
    }
}

#[test]
fn a_navigation_before_the_catalog_answers_keeps_the_user_where_they_went() {
    let stored = Some(last("ws-1").encode());
    // (case, navigation, record after it)
    let cases: [(&str, fn(&Harness), Option<String>); 2] = [
        (
            "another local workspace",
            |harness| harness.shell(|view, cx| view.select_local_workspace(0, false, cx)),
            None,
        ),
        (
            "another page",
            |harness| {
                harness.shell(|view, _| {
                    let route = if *view.state.split.active().active_route() == DesktopRoute::Trash
                    {
                        DesktopRoute::AllDocs
                    } else {
                        DesktopRoute::Trash
                    };
                    view.state.navigate_active_pane(route);
                })
            },
            Some(last("ws-1").encode()),
        ),
    ];
    for (case, navigate, after) in cases {
        let (harness, record) = start(stored.clone(), None, &["ws-1"], true, Fake::default());
        navigate(&harness);
        release_catalog(&harness);
        assert_eq!(bound(&harness), None, "{case}");
        assert!(harness.fake.opened.borrow().is_empty(), "{case}");
        assert_eq!(*record.borrow(), after, "{case}");
    }
}

#[test]
fn a_catalog_without_the_workspace_removes_the_record_and_a_damaged_record_opens_nothing() {
    for (case, stored, catalog) in [
        ("left workspace", last("ws-1").encode(), &["ws-2"][..]),
        ("damaged record", "{\"version\":1".to_owned(), &["ws-1"][..]),
    ] {
        let (harness, record) = start(Some(stored.clone()), None, catalog, false, Fake::default());
        assert_eq!(bound(&harness), None, "{case}");
        assert!(harness.fake.opened.borrow().is_empty(), "{case}");
        let kept = (case == "damaged record").then_some(stored);
        assert_eq!(*record.borrow(), kept, "{case}");
    }
}

#[test]
fn a_start_that_waits_for_an_expired_session_opens_after_the_heal_unless_the_user_signs_out() {
    let stored = Some(last("ws-1").encode());
    // (case, the user signs out while the start waits, workspace and record at the end)
    for (case, sign_out, opens, after) in [
        ("heal", false, Some("ws-1"), stored.clone()),
        ("sign-out", true, None, None),
    ] {
        let fake = Fake::default();
        fake.session_answers
            .borrow_mut()
            .push_back(Err(RemoteError::SessionExpired));
        let (harness, record) = start(stored.clone(), None, &["ws-1"], false, fake);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::ReauthRequired);
        });
        assert_eq!(bound(&harness), None, "{case}");
        assert_eq!(*record.borrow(), stored, "{case}");
        if sign_out {
            harness.shell(|view, cx| view.sign_out_cloud(scope(), None, cx));
            harness.platform.run_until_parked();
        } else {
            let routes = bind_routes(&harness);
            harness.platform.advance_clock(Duration::from_secs(31));
            harness.shell(|view, _| view.save_local_workspaces());
            assert!(routes.0.borrow().is_empty(), "{case}");
            assert_eq!(bound(&harness), None, "{case}");
        }
        // The network comes back. The session endpoint answers for the same user unless the
        // account signed out.
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.platform.run_until_parked();
        assert_eq!(bound(&harness).as_deref(), opens, "{case}");
        assert_eq!(*record.borrow(), after, "{case}");
    }
}

#[test]
fn only_an_explicit_choice_writes_or_removes_the_record() {
    let (harness, record) = start(None, None, &["ws-1"], false, Fake::default());
    harness.shell(|view, cx| view.start_web_cloud_clock(|| 0, cx));
    harness.platform.advance_clock(Duration::from_secs(1));
    harness.platform.run_until_parked();
    // The local workspace of the start writes nothing.
    assert_eq!(*record.borrow(), None);
    harness.shell(|view, cx| {
        view.select_cloud_workspace(scope(), "ws-1".into(), "Team ws-1".into(), cx);
    });
    harness.platform.run_until_parked();
    assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
    assert_eq!(*record.borrow(), Some(last("ws-1").encode()));
    harness.shell(|view, cx| {
        let local = (view.state.store.workspaces.iter())
            .position(|entry| entry.kind == crate::WorkspaceKind::Local)
            .expect("local workspace");
        view.select_local_workspace(local, false, cx);
    });
    harness.platform.run_until_parked();
    assert_eq!(bound(&harness), None);
    assert_eq!(*record.borrow(), None);
}

/// The routes that the shell writes to the link of the page.
#[derive(Default)]
struct Routes(RefCell<Vec<(String, Option<String>)>>);

impl LocalDocStore for Routes {
    fn push_update(&self, _: &str, _: &str, _: Vec<u8>) {}
    fn delete_doc(&self, _: &str, _: &str) {}
    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
        (self.0.borrow_mut()).push((workspace_id.to_owned(), doc_id.map(str::to_owned)));
    }
}

fn bind_routes(harness: &Harness) -> Rc<Routes> {
    let routes = Rc::new(Routes::default());
    let store: Rc<dyn LocalDocStore> = routes.clone();
    harness.shell(|view, cx| {
        view.bind_local_workspaces(Vec::new(), store, 0, cx);
    });
    harness.platform.run_until_parked();
    routes
}

pub(super) fn other_route(view: &crate::DesktopShellView) -> DesktopRoute {
    if *view.state.split.active().active_route() == DesktopRoute::Trash {
        DesktopRoute::AllDocs
    } else {
        DesktopRoute::Trash
    }
}

#[test]
fn a_start_that_waits_keeps_the_link_of_the_page_until_the_user_navigates() {
    let stored = Some(last("ws-1").encode());
    // (case, the user comes back to the route of the start before the catalog answers)
    for (case, back) in [("another page", false), ("another page and back", true)] {
        let (harness, _) = start(stored.clone(), None, &["ws-1"], true, Fake::default());
        let routes = bind_routes(&harness);
        harness.shell(|view, _| view.save_local_workspaces());
        assert!(routes.0.borrow().is_empty(), "{case}");
        harness.shell(|view, _| {
            let first = view.state.split.active().active_route().clone();
            view.state.navigate_active_pane(other_route(view));
            view.save_local_workspaces();
            if back {
                view.state.navigate_active_pane(first);
                view.save_local_workspaces();
            }
        });
        assert!(!routes.0.borrow().is_empty(), "{case}");
        release_catalog(&harness);
        assert_eq!(bound(&harness), None, "{case}");
        assert!(harness.fake.opened.borrow().is_empty(), "{case}");
    }
}

#[test]
fn only_a_host_that_restores_writes_the_route_of_a_bound_cloud_workspace() {
    for (case, restores) in [("restoring host", true), ("other host", false)] {
        let harness = if restores {
            start(None, None, &["ws-1"], false, Fake::default()).0
        } else {
            let fake = Fake::default();
            *fake.credentials.borrow_mut() = Some(cookie_record("lin", false));
            *fake.cookie.borrow_mut() = Some(scope());
            *fake.catalog.borrow_mut() = vec![workspace("ws-1")];
            Harness::web_with(Rc::new(fake))
        };
        let routes = bind_routes(&harness);
        harness.shell(|view, cx| {
            view.start_web_cloud_clock(|| 0, cx);
            view.select_cloud_workspace(scope(), "ws-1".into(), "Team ws-1".into(), cx);
        });
        harness.platform.run_until_parked();
        harness.platform.advance_clock(Duration::from_millis(500));
        harness.platform.run_until_parked();
        assert_eq!(bound(&harness).as_deref(), Some("ws-1"), "{case}");
        let shell_id = cloud_shell_workspace_id(&scope(), "ws-1");
        let written = routes.0.borrow().iter().any(|(id, _)| *id == shell_id);
        assert_eq!(written, restores, "{case}");
    }
}

#[test]
fn a_link_of_a_workspace_that_the_catalog_left_out_removes_only_its_own_record() {
    let link = cloud_shell_workspace_id(&scope(), "ws-gone");
    // (case, stored record, record at the end)
    for (case, stored, after) in [
        ("record of the link", last("ws-gone").encode(), None),
        (
            "record of another tab",
            last("ws-2").encode(),
            Some(last("ws-2").encode()),
        ),
    ] {
        let (harness, record) = start(
            Some(stored),
            Some(link.clone()),
            &["ws-1"],
            false,
            Fake::default(),
        );
        assert_eq!(bound(&harness), None, "{case}");
        assert_eq!(*record.borrow(), after, "{case}");
    }
}

#[test]
fn a_deleted_account_or_a_revoked_workspace_removes_its_record() {
    // (case, workspace of the error, error, record kept)
    for (case, workspace, error, kept) in [
        (
            "another workspace revoked",
            Some("ws-2"),
            RemoteError::PermissionRevoked,
            true,
        ),
        (
            "the workspace revoked",
            Some("ws-1"),
            RemoteError::PermissionRevoked,
            false,
        ),
        (
            "account revoked",
            None,
            RemoteError::PermissionRevoked,
            false,
        ),
        (
            "account deleted",
            Some("ws-2"),
            RemoteError::AccountDeleted,
            false,
        ),
    ] {
        let stored = Some(last("ws-1").encode());
        let (harness, record) = start(
            stored.clone(),
            None,
            &["ws-1", "ws-2"],
            false,
            Fake::default(),
        );
        assert_eq!(bound(&harness).as_deref(), Some("ws-1"), "{case}");
        harness.shell(|view, cx| {
            view.cloud_remote_error(scope(), workspace.map(str::to_owned), error, cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(record.borrow().is_some(), kept, "{case}");
    }
}

#[test]
fn a_cancelled_start_keeps_the_replica_that_the_user_opens_next() {
    let fake = Fake::default();
    fake.open_held.borrow_mut().0 = true;
    let (harness, _) = start(Some(last("ws-1").encode()), None, &["ws-1"], false, fake);
    harness.shell(|view, cx| view.start_web_cloud_clock(|| 0, cx));
    assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
    // The user goes to another page while the open of the start is out.
    harness.shell(|view, _| view.state.navigate_active_pane(other_route(view)));
    let waker = {
        let mut held = harness.fake.open_held.borrow_mut();
        held.0 = false;
        held.1.take()
    };
    waker.expect("held open").wake();
    harness.platform.run_until_parked();
    assert_eq!(bound(&harness), None);
    // Before the next tick the user opens the same workspace.
    harness.shell(|view, cx| {
        view.select_cloud_workspace(scope(), "ws-1".into(), "Team ws-1".into(), cx);
    });
    harness.platform.run_until_parked();
    harness.platform.advance_clock(Duration::from_millis(1_000));
    harness.platform.run_until_parked();
    assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
    assert!(harness.fake.closed.borrow().is_empty());
}

fn start_with_missing_document() -> (Harness, Rc<Routes>, String) {
    let link = cloud_shell_workspace_id(&scope(), "ws-1");
    let (harness, record) = start(None, Some(link.clone()), &["ws-1"], true, Fake::default());
    // The link names a document that the replica does not hold yet.
    harness.shell(|view, cx| {
        let route = super::CloudLinkRoute {
            doc: Some("doc-later".into()),
            ..Default::default()
        };
        view.keep_cloud_link_route(link.clone(), route);
        let store: Rc<dyn LastWorkspaceStore> = Rc::new(MemoryStore(record.clone()));
        let request = super::last_workspace::RestoreRequest {
            store,
            link: Some(link.clone()),
        };
        view.begin_workspace_restore(request, cx);
    });
    let routes = bind_routes(&harness);
    harness.shell(|view, cx| view.start_web_cloud_clock(|| 0, cx));
    release_catalog(&harness);
    assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
    tick_cloud(&harness);
    // Neither the mount nor the clock replaces the link of the page.
    assert!(routes.0.borrow().is_empty());
    (harness, routes, link)
}

pub(super) fn tick_cloud(harness: &Harness) {
    harness.platform.run_until_parked();
    harness.platform.advance_clock(Duration::from_millis(250));
    harness.platform.run_until_parked();
}

pub(super) fn add_replica_page(view: &crate::DesktopShellView, id: &str) {
    let session = view.cloud.binding.as_ref().unwrap().session.lock().unwrap();
    let mut directory = session.directory().lock_directory();
    let db = directory.db_mut();
    db.initialize_meta().unwrap();
    db.create_page(PageIdSource::Explicit(id), "Replica document", 1)
        .unwrap();
}

#[test]
fn the_route_of_a_start_link_that_waits_for_the_replica_keeps_the_link_until_the_user_leaves() {
    let (harness, routes, link) = start_with_missing_document();
    let written = |routes: &Routes| routes.0.borrow().iter().any(|(id, _)| *id == link);
    // The user leaves the route of the mount: the wait ends and the page gets the new route.
    harness.shell(|view, _| view.state.navigate_active_pane(other_route(view)));
    harness.platform.advance_clock(Duration::from_millis(500));
    harness.platform.run_until_parked();
    assert!(written(&routes));
    harness.shell(|view, _| assert!(view.cloud.pending_link_route.is_none()));
}

#[test]
fn a_late_document_opens_on_its_projection_tick_unless_the_user_left_and_returned() {
    for leave_and_return in [false, true] {
        let (harness, routes, link) = start_with_missing_document();
        let overview = harness.shell(|view, _| {
            let overview = view.state.split.active().active_route().clone();
            assert_eq!(overview, DesktopRoute::AllDocs);
            if leave_and_return {
                view.state.navigate_active_pane(other_route(view));
                view.state.navigate_active_pane(overview.clone());
            }
            add_replica_page(view, "doc-later");
            assert!(!view.state.store.docs.contains_key("doc-later"));
            overview
        });
        tick_cloud(&harness);
        let doc = (!leave_and_return).then(|| "doc-later".to_owned());
        harness.shell(|view, _| {
            assert!(view.state.store.docs.contains_key("doc-later"));
            assert_eq!(
                *view.state.split.active().active_route(),
                doc.clone().map_or(overview, DesktopRoute::Doc)
            );
        });
        assert_eq!(routes.0.borrow().last(), Some(&(link, doc)));
    }
}

#[test]
fn a_document_route_is_written_while_the_catalog_request_holds_the_runtime() {
    let (harness, _) = start(
        Some(last("ws-1").encode()),
        None,
        &["ws-1"],
        false,
        Fake::default(),
    );
    let routes = bind_routes(&harness);
    harness.shell(|view, cx| view.start_web_cloud_clock(|| 0, cx));
    tick_cloud(&harness);
    harness.shell(|view, _| add_replica_page(view, "doc-1"));
    tick_cloud(&harness);
    harness.fake.catalog_held.borrow_mut().0 = true;
    harness.shell(|view, cx| {
        view.web_cloud_online(cx);
        assert!(view.cloud_runtime.is_none());
        assert!(view.state.store.docs.contains_key("doc-1"));
        view.state
            .navigate_active_pane(DesktopRoute::Doc("doc-1".into()));
    });
    tick_cloud(&harness);
    let workspace = cloud_shell_workspace_id(&scope(), "ws-1");
    assert_eq!(
        routes.0.borrow().last(),
        Some(&(workspace, Some("doc-1".into())))
    );
    harness.shell(|view, _| assert!(view.cloud_runtime.is_none()));
    release_catalog(&harness);
}

#[test]
fn a_catalog_that_waits_past_the_start_deadline_releases_the_route() {
    let stored = Some(last("ws-1").encode());
    let (harness, record) = start(stored.clone(), None, &["ws-1"], true, Fake::default());
    let routes = bind_routes(&harness);
    assert!(routes.0.borrow().is_empty());
    harness.platform.advance_clock(Duration::from_secs(30));
    harness.shell(|view, _| view.save_local_workspaces());
    assert_eq!(routes.0.borrow().len(), 1);
    release_catalog(&harness);
    assert_eq!(bound(&harness), None);
    assert!(harness.fake.opened.borrow().is_empty());
    assert_eq!(*record.borrow(), stored);
}

#[test]
fn choosing_the_workspace_of_an_in_flight_restore_uses_the_same_open() {
    let fake = Fake::default();
    fake.open_held.borrow_mut().0 = true;
    let link = cloud_shell_workspace_id(&scope(), "ws-1");
    let (harness, record) = start(None, Some(link), &["ws-1"], false, fake);
    assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
    harness.platform.advance_clock(Duration::from_secs(30));
    harness.shell(|view, cx| {
        assert!(!view.poll_workspace_restore_waiting());
        view.select_cloud_workspace(scope(), "ws-1".into(), "Team ws-1".into(), cx);
    });
    release_open(&harness);
    assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
    assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
    assert_eq!(*record.borrow(), Some(last("ws-1").encode()));
}

pub(super) fn release_open(harness: &Harness) {
    let waker = {
        let mut held = harness.fake.open_held.borrow_mut();
        held.0 = false;
        held.1.take()
    };
    waker.expect("held open").wake();
    harness.platform.run_until_parked();
}

#[test]
fn choosing_the_workspace_after_leaving_the_start_route_reuses_its_open() {
    let fake = Fake::default();
    fake.open_held.borrow_mut().0 = true;
    let (harness, _) = start(Some(last("ws-1").encode()), None, &["ws-1"], false, fake);
    let routes = bind_routes(&harness);
    harness.shell(|view, cx| {
        view.state.navigate_active_pane(other_route(view));
        view.save_local_workspaces();
        assert!(!routes.0.borrow().is_empty());
        view.select_cloud_workspace(scope(), "ws-1".into(), "Team ws-1".into(), cx);
    });
    release_open(&harness);
    assert_eq!(bound(&harness).as_deref(), Some("ws-1"));
    assert_eq!(*harness.fake.opened.borrow(), ["ws-1"]);
}

#[test]
fn navigating_after_choosing_an_in_flight_workspace_keeps_its_success_or_error() {
    for fails in [false, true] {
        let fake = Fake::default();
        fake.open_held.borrow_mut().0 = true;
        let (harness, _) = start(None, None, &["ws-1"], false, fake);
        if fails {
            // The shell already has the catalog, but the replica cannot open.
            harness.fake.catalog.borrow_mut().clear();
        }
        harness.shell(|view, cx| {
            let request = super::last_workspace::RestoreRequest {
                store: Rc::new(MemoryStore(Rc::new(RefCell::new(Some(
                    last("ws-1").encode(),
                ))))),
                link: None,
            };
            view.begin_workspace_restore(request, cx);
            view.resume_workspace_restore(cx);
        });
        harness.platform.run_until_parked();
        harness.shell(|view, cx| {
            assert!(view.cloud_runtime.is_none());
            view.select_cloud_workspace(scope(), "ws-1".into(), "Team ws-1".into(), cx);
            view.state.navigate_active_pane(other_route(view));
            view.save_local_workspaces();
        });
        release_open(&harness);
        assert_eq!(bound(&harness).as_deref(), (!fails).then_some("ws-1"));
        harness.shell(|view, _| {
            assert_eq!(view.cloud.workspace_error.is_some(), fails);
        });
    }
}
