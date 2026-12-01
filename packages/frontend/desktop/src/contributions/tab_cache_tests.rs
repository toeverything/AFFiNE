#![cfg(not(target_family = "wasm"))]
//! The kept views of contributed tabs: least recently shown first out, dropped for a closed
//! document and for a new sign-in of the account.

use std::cell::Cell;

use affine_client::{AccountAccess, remote::RemoteWorkspace};
use affine_store::CanonicalOrigin;
use ui::{Context, IntoElement, Render, Window};
use ui_tokens::icons;

use super::*;
use crate::{DesktopAppState, cloud::DesktopCloudAccount, editor_host::tests::open_test_shell};

struct Panel;

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::div()
    }
}

const TAB: DocInspectorTab = DocInspectorTab::Contributed("contrib.cache");

#[test]
fn tab_views_keep_eight_documents_and_drop_closed_documents_and_new_sign_ins() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let (_platform, app, handle, _window) = open_test_shell(state, 1280, 800);
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let builds = Rc::new(Cell::new(0));
                let counted = builds.clone();
                shell.contributions.tabs.push((
                    SidebarTab {
                        id: "contrib.cache",
                        label: "Cache",
                        label_in: None,
                        icon: icons::INFORMATION,
                        placement: SidebarTabPlacement::AfterBuiltIn,
                        visible: None,
                        build: Rc::new(move |_, cx| {
                            counted.set(counted.get() + 1);
                            cx.new(|_| Panel).into()
                        }),
                    },
                    Vec::new(),
                ));
                let local = shell.doc_scope("");
                let scope = |doc: &str| DocScope {
                    doc_id: doc.into(),
                    ..local.clone()
                };
                let show = |shell: &mut DesktopShellView,
                            scope: DocScope,
                            epoch: Option<u64>,
                            cx: &mut Context<DesktopShellView>| {
                    shell
                        .contributions
                        .sidebar_view(TAB, Some(scope), epoch, cx)
                        .unwrap()
                        .entity_id()
                };

                // docA -> docB -> docA shows the first view of docA again.
                let a = show(shell, scope("a"), None, cx);
                show(shell, scope("b"), None, cx);
                assert_eq!(show(shell, scope("a"), None, cx), a);
                assert_eq!(builds.get(), 2);

                // Seven more documents keep docA (shown last) and drop docB first.
                for doc in 0..7 {
                    show(shell, scope(&format!("d{doc}")), None, cx);
                }
                assert_eq!(builds.get(), 9);
                assert_eq!(show(shell, scope("a"), None, cx), a);
                show(shell, scope("b"), None, cx);
                assert_eq!(builds.get(), 10);
                let kept = shell.contributions.tabs[0].1.len();
                assert_eq!(kept, TAB_VIEWS_PER_TAB);

                // A document in the trash or no longer in the store loses its view.
                let doc = (shell.state.store.docs.iter())
                    .find(|(_, entry)| !entry.meta.trashed)
                    .map(|(id, _)| id.clone())
                    .unwrap();
                let shown = show(shell, scope(&doc), None, cx);
                shell.sync_contributions(cx);
                assert_eq!(show(shell, scope(&doc), None, cx), shown);
                assert!(shell.state.store.trash_doc(&doc, 1));
                shell.sync_contributions(cx);
                assert_ne!(show(shell, scope(&doc), None, cx), shown);
                let views = &shell.contributions.tabs[0].1;
                assert!(
                    views.iter().all(|view| view.scope.doc_id == doc),
                    "{}",
                    views.len()
                );

                // A view of another local workspace goes with that workspace.
                let gone = DocScope {
                    workspace_id: "deleted-local".into(),
                    ..scope("d")
                };
                let shown = show(shell, gone.clone(), None, cx);
                shell.sync_contributions(cx);
                assert_ne!(show(shell, gone, None, cx), shown);

                // A view of an account stays across a refresh of its credential and goes
                // when the account is sealed, leaves the workspace, signs in again, or signs
                // out.
                let account = AccountScope {
                    origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                    user_id: "alice".into(),
                };
                let remote = DocScope {
                    account: Some(account.clone()),
                    workspace_id: "remote".into(),
                    doc_id: "r".into(),
                };
                let catalog = |listed: bool| DesktopCloudAccount {
                    profile: None,
                    workspaces: (listed.then(|| RemoteWorkspace {
                        id: "remote".into(),
                        name: "Remote".into(),
                        read_only: false,
                    }))
                    .into_iter()
                    .collect(),
                };
                let cloud = &mut shell.cloud;
                cloud.access.insert(account.clone(), AccountAccess::Active);
                cloud.accounts.insert(account.clone(), catalog(true));
                cloud.session_epochs.insert(account.clone(), 7);
                cloud.auth_generations.insert(account.clone(), 1);
                // The step, then (credential generation, sign-in, access, listed, kept).
                let steps = [
                    ("refresh", (3, Some(7), AccountAccess::Active, true, true)),
                    ("sealed", (3, Some(7), AccountAccess::Sealed, true, false)),
                    ("left", (3, Some(7), AccountAccess::Active, false, false)),
                    (
                        "signed in again",
                        (4, Some(8), AccountAccess::Active, true, false),
                    ),
                    (
                        "signed out",
                        (4, None, AccountAccess::SignedOut, true, false),
                    ),
                ];
                let mut view = show(shell, remote.clone(), Some(7), cx);
                for (step, (generation, session, access, listed, kept)) in steps {
                    let cloud = &mut shell.cloud;
                    cloud.auth_generations.insert(account.clone(), generation);
                    match session {
                        Some(epoch) => cloud.session_epochs.insert(account.clone(), epoch),
                        None => cloud.session_epochs.remove(&account),
                    };
                    cloud.access.insert(account.clone(), access);
                    cloud.accounts.insert(account.clone(), catalog(listed));
                    shell.sync_contributions(cx);
                    let epoch = shell.scope_epoch(&remote);
                    assert_eq!(epoch, session, "{step}");
                    let shown = show(shell, remote.clone(), epoch, cx);
                    assert_eq!(shown == view, kept, "{step}");
                    // Show the scope again in a valid state for the next step.
                    let cloud = &mut shell.cloud;
                    cloud.access.insert(account.clone(), AccountAccess::Active);
                    cloud.accounts.insert(account.clone(), catalog(true));
                    view = shown;
                }
            })
            .unwrap()
    });
}
