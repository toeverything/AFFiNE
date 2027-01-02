//! Cloud document publication (`DocPublicationPort`) orchestration with strict permission gates.
//!
//! The share menu reads and changes one document at a time (`SharePublishState`). Its target is
//! the account sign-in (session epoch), the server workspace, and the document. One request runs
//! at a time, and a read that the menu asks for meanwhile runs after it for the last target. A
//! request starts and an answer changes the menu only while the target is the active cloud
//! workspace of an active sign-in. A successful answer also goes to the published documents of
//! the active workspace: a read while its target is still active, a change also after the menu
//! moved to another document.

use affine_client::{
    AccountAccess,
    remote::{DocPublicationPort, DocShareState, PublicDocAddress, PublicDocViewMode, RemoteError},
};
use affine_store::AccountScope;
use ui::Context;

use super::collab::SharePublishState;
use crate::DesktopShellView;

/// The account sign-in, the server workspace, and the document of a share request.
#[derive(Clone, PartialEq, Eq)]
struct ShareTarget {
    scope: AccountScope,
    workspace_id: String,
    epoch: u64,
    doc_id: String,
}

impl DesktopShellView {
    /// The account, the server workspace, and the session epoch of the active cloud workspace
    /// while its account is signed in.
    fn active_share_workspace(&self) -> Option<(&AccountScope, &str, u64)> {
        let workspace = self.state.store.active_workspace();
        let binding = self.cloud.active_cloud_binding(&workspace.id)?;
        if self.cloud.access(&binding.scope) != AccountAccess::Active {
            return None;
        }
        let epoch = self.cloud.session_epochs.get(&binding.scope).copied();
        Some((
            &binding.scope,
            binding.remote_id.as_str(),
            epoch.unwrap_or(0),
        ))
    }

    fn is_active_share_target(&self, target: &ShareTarget) -> bool {
        let target_workspace = (&target.scope, target.workspace_id.as_str(), target.epoch);
        self.active_share_workspace() == Some(target_workspace)
    }

    fn share_slot_target(&self) -> Option<ShareTarget> {
        let share = &self.collab.share;
        let (scope, workspace_id) = share.workspace.clone()?;
        Some(ShareTarget {
            scope,
            workspace_id,
            epoch: share.epoch,
            doc_id: share.doc_id.clone()?,
        })
    }

    /// The share menu state of `doc_id` while the menu shows it in the active cloud workspace
    /// of the current sign-in.
    pub(crate) fn active_share_slot(&self, doc_id: &str) -> Option<&SharePublishState> {
        let (scope, workspace_id, epoch) = self.active_share_workspace()?;
        let share = &self.collab.share;
        let (slot_scope, slot_workspace) = share.workspace.as_ref()?;
        (slot_scope == scope
            && slot_workspace == workspace_id
            && share.epoch == epoch
            && share.doc_id.as_deref() == Some(doc_id))
        .then_some(share)
    }

    /// Whether `doc_id` is published, for the `Share` button of its header (`isShared$` of
    /// `0.27.5`): the published documents of the active workspace, else, before the server
    /// listed them, the share menu state of the document. A local workspace publishes nothing.
    pub(crate) fn doc_is_published(&self, doc_id: &str) -> bool {
        self.state.store.is_doc_shared(doc_id).unwrap_or_else(|| {
            self.active_share_slot(doc_id)
                .and_then(SharePublishState::doc_share_state)
                .is_some_and(|state| state.public)
        })
    }

    /// Read the publication of `doc_id` in the active cloud workspace again. A request that
    /// runs keeps the read for its end, so each open of the share menu reads the server.
    pub fn load_doc_share_state(&mut self, doc_id: &str, cx: &mut Context<Self>) {
        let Some((scope, workspace_id, epoch)) = self.active_share_workspace() else {
            return;
        };
        let target = ShareTarget {
            scope: scope.clone(),
            workspace_id: workspace_id.to_owned(),
            epoch,
            doc_id: doc_id.to_owned(),
        };
        if self.share_slot_target().as_ref() != Some(&target) {
            let share = &mut self.collab.share;
            share.workspace = Some((target.scope, target.workspace_id));
            share.epoch = target.epoch;
            share.doc_id = Some(target.doc_id);
            share.state = None;
        }
        let share = &mut self.collab.share;
        share.error = None;
        share.copied_public = false;
        self.collab.pending_share_load = true;
        self.start_pending_share_load(cx);
        cx.notify();
    }

    /// Start the read that the share menu asked for, once no request runs and the host gave a
    /// port. A target that is no longer active drops the read.
    pub(super) fn start_pending_share_load(&mut self, cx: &mut Context<Self>) {
        if !self.collab.pending_share_load || self.collab.share.is_busy() {
            return;
        }
        let target = self.share_slot_target();
        let Some(target) = target.filter(|target| self.is_active_share_target(target)) else {
            self.collab.pending_share_load = false;
            return;
        };
        let Some(mut port) = self.collab_runtime.publication.take() else {
            return;
        };
        let auth_origin = self.cloud.auth_origin(&target.scope);
        self.collab.pending_share_load = false;
        self.collab.share.busy = true;
        cx.spawn(async move |shell, cx| {
            let result = port
                .get_doc_share_state(&target.scope, &target.workspace_id, &target.doc_id)
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.finish_share_request(port, &target, auth_origin, false, result, cx);
            });
        })
        .detach();
    }

    /// End a share request: give the port back unless the host replaced it, keep a successful
    /// answer, show the answer while the menu still shows its active target, and start the read
    /// that waited for the request.
    fn finish_share_request(
        &mut self,
        port: Box<dyn DocPublicationPort>,
        target: &ShareTarget,
        auth_origin: super::AuthErrorOrigin,
        write: bool,
        result: Result<DocShareState, RemoteError>,
        cx: &mut Context<Self>,
    ) {
        if self.collab_runtime.publication.is_none() && self.collab.has_publication_port {
            self.collab_runtime.publication = Some(port);
        }
        self.collab.share.busy = false;
        let shown = self.is_active_share_target(target)
            && self.share_slot_target().as_ref() == Some(target);
        if let Ok(state) = &result
            && (shown || write)
        {
            self.keep_confirmed_publication(target, state.public);
        }
        if let Err(error) = &result {
            self.forward_cloud_remote_error(
                &target.scope,
                auth_origin,
                super::RemoteErrorScope::SessionOnly,
                error,
                cx,
            );
        }
        if shown {
            let share = &mut self.collab.share;
            match result {
                Ok(state) => {
                    share.state = Some(state);
                    share.error = None;
                }
                Err(error) => share.error = Some(error.to_string()),
            }
        }
        self.start_pending_share_load(cx);
        cx.notify();
    }

    /// Give a publication that the server confirmed to the published documents of the active
    /// workspace, while `target` is in it.
    fn keep_confirmed_publication(&mut self, target: &ShareTarget, public: bool) {
        if !self.is_active_share_target(target) {
            return;
        }
        let shell_id = self.state.store.active_workspace().id.clone();
        if let Some(overrides) = &mut self.cloud.doc_facts.in_flight_share_overrides {
            overrides.insert(target.doc_id.clone(), public);
        }
        self.state
            .store
            .set_doc_shared(&shell_id, &target.doc_id, public);
    }

    /// The target of a publication change: the share menu target while it is the active cloud
    /// workspace of the current sign-in, with its last state and the port.
    fn begin_share_write(
        &mut self,
    ) -> Option<(ShareTarget, DocShareState, Box<dyn DocPublicationPort>)> {
        let target = self.share_slot_target()?;
        if !self.is_active_share_target(&target) {
            return None;
        }
        let current = self.collab.share.state.clone()?;
        let port = self.collab_runtime.publication.take()?;
        let share = &mut self.collab.share;
        share.busy = true;
        share.error = None;
        Some((target, current, port))
    }

    /// Toggle `Publish to web` for the currently inspected cloud document.
    /// Enforces `can_toggle` (`!busy && if public { can_unpublish } else { can_publish }`).
    /// Unauthorized calls perform zero RPC requests.
    pub fn toggle_doc_publication(&mut self, cx: &mut Context<Self>) -> bool {
        self.toggle_doc_publication_in_mode(None, cx)
    }

    pub(crate) fn toggle_doc_publication_in_mode(
        &mut self,
        mode: Option<PublicDocViewMode>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.collab.share.can_toggle() {
            return false;
        }
        let Some((target, current, mut port)) = self.begin_share_write() else {
            return false;
        };
        let auth_origin = self.cloud.auth_origin(&target.scope);
        self.collab.share.copied_public = false;
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let (scope, workspace_id, doc_id) =
                (&target.scope, &target.workspace_id, &target.doc_id);
            let result = if current.public {
                port.revoke_public_doc(scope, workspace_id, doc_id).await
            } else {
                let mode = mode.unwrap_or(current.mode);
                port.publish_doc(scope, workspace_id, doc_id, mode).await
            };
            let _ = shell.update(cx, |this, cx| {
                this.finish_share_request(port, &target, auth_origin, true, result, cx);
            });
        })
        .detach();
        true
    }

    /// Change the published view mode (`Page` or `Edgeless`).
    /// Strictly gated by `can_publish` (never `can_unpublish`) and `!busy`.
    /// Unauthorized calls perform zero RPC requests.
    pub fn set_doc_publication_mode(
        &mut self,
        mode: PublicDocViewMode,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.collab.share.can_change_mode() {
            return false;
        }
        if self
            .collab
            .share
            .state
            .as_ref()
            .is_some_and(|s| s.mode == mode)
        {
            return false;
        }
        let Some((target, _, mut port)) = self.begin_share_write() else {
            return false;
        };
        let auth_origin = self.cloud.auth_origin(&target.scope);
        cx.notify();

        cx.spawn(async move |shell, cx| {
            let result = port
                .publish_doc(&target.scope, &target.workspace_id, &target.doc_id, mode)
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.finish_share_request(port, &target, auth_origin, true, result, cx);
            });
        })
        .detach();
        true
    }

    /// The public link of the document that the share menu shows, while it is published in
    /// the active cloud workspace of the current sign-in.
    pub fn current_public_doc_address(&self) -> Option<PublicDocAddress> {
        let doc_id = self.collab.share.doc_id.as_deref()?;
        let share = self.active_share_slot(doc_id)?;
        let state = share.state.as_ref()?;
        let (scope, workspace_id) = share.workspace.as_ref()?;
        (state.public && state.doc_id == doc_id).then(|| PublicDocAddress {
            origin: scope.origin.clone(),
            workspace_id: workspace_id.clone(),
            doc_id: doc_id.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeSet,
        future::poll_fn,
        rc::Rc,
        sync::{Arc, Mutex},
        task::{Poll, Waker},
    };

    use affine_client::{
        AccountAccess, HostKind, WorkspaceSession,
        remote::{
            DocPublicationPort, DocShareState, PublicDocSummary, PublicDocViewMode, RemoteError,
            RemoteFuture,
        },
    };
    use affine_store::AccountScope;
    use ui::Context;
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState, DesktopShellView, WorkspaceKind,
        cloud::{CloudBinding, DesktopCollabPorts, DocFactsPorts},
        editor_host::tests::open_test_shell,
    };

    /// Answers wait while the gate is held.
    #[derive(Default)]
    struct Gate {
        held: Cell<bool>,
        wakers: RefCell<Vec<Waker>>,
    }

    impl Gate {
        fn pass(self: &Rc<Self>) -> impl Future<Output = ()> + use<> {
            let gate = Rc::clone(self);
            poll_fn(move |cx| {
                if gate.held.get() {
                    gate.wakers.borrow_mut().push(cx.waker().clone());
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
        }

        fn release(&self) {
            self.held.set(false);
            self.wakers.borrow_mut().drain(..).for_each(Waker::wake);
        }
    }

    /// The publication server of the test. A change applies when its answer goes out, and a
    /// list holds the documents that were published when the request came.
    #[derive(Default)]
    struct Server {
        requests: Rc<Gate>,
        lists: Rc<Gate>,
        /// The published `(workspace, document)` pairs.
        published: RefCell<BTreeSet<(String, String)>>,
        /// The number of share reads that fail before one succeeds.
        failing_reads: Cell<u32>,
        /// The share requests in the order they reached the server.
        log: RefCell<Vec<String>>,
    }

    impl Server {
        fn state(&self, workspace_id: &str, doc_id: &str) -> DocShareState {
            let key = (workspace_id.to_owned(), doc_id.to_owned());
            DocShareState {
                doc_id: doc_id.into(),
                public: self.published.borrow().contains(&key),
                mode: PublicDocViewMode::Page,
                can_publish: true,
                can_unpublish: true,
            }
        }

        /// Note a share request and answer it with the share state after `change`.
        fn request<'a>(
            self: &Rc<Self>,
            kind: &str,
            workspace_id: &str,
            doc_id: &str,
            change: Option<bool>,
        ) -> RemoteFuture<'a, DocShareState> {
            (self.log.borrow_mut()).push(format!("{kind}:{workspace_id}:{doc_id}"));
            let failing = change.is_none() && self.failing_reads.get() > 0;
            if failing {
                self.failing_reads.set(self.failing_reads.get() - 1);
            }
            let server = Rc::clone(self);
            let answer = self.requests.pass();
            let key = (workspace_id.to_owned(), doc_id.to_owned());
            Box::pin(async move {
                answer.await;
                if failing {
                    return Err(RemoteError::TransientNetwork);
                }
                match change {
                    Some(true) => server.published.borrow_mut().insert(key.clone()),
                    Some(false) => server.published.borrow_mut().remove(&key),
                    None => false,
                };
                Ok(server.state(&key.0, &key.1))
            })
        }

        fn publish(&self, workspace_id: &str, doc_ids: &[&str]) {
            let mut published = self.published.borrow_mut();
            published.retain(|(workspace, _)| workspace != workspace_id);
            for doc_id in doc_ids {
                published.insert((workspace_id.to_owned(), (*doc_id).to_owned()));
            }
        }
    }

    struct Publication(Rc<Server>);

    impl DocPublicationPort for Publication {
        fn get_doc_share_state<'a>(
            &'a mut self,
            _: &'a AccountScope,
            workspace_id: &'a str,
            doc_id: &'a str,
        ) -> RemoteFuture<'a, DocShareState> {
            self.0.request("get", workspace_id, doc_id, None)
        }
        fn publish_doc<'a>(
            &'a mut self,
            _: &'a AccountScope,
            workspace_id: &'a str,
            doc_id: &'a str,
            _: PublicDocViewMode,
        ) -> RemoteFuture<'a, DocShareState> {
            self.0.request("publish", workspace_id, doc_id, Some(true))
        }
        fn revoke_public_doc<'a>(
            &'a mut self,
            _: &'a AccountScope,
            workspace_id: &'a str,
            doc_id: &'a str,
        ) -> RemoteFuture<'a, DocShareState> {
            self.0
                .request("unpublish", workspace_id, doc_id, Some(false))
        }
        fn list_public_docs<'a>(
            &'a mut self,
            _: &'a AccountScope,
            workspace_id: &'a str,
        ) -> RemoteFuture<'a, Vec<PublicDocSummary>> {
            let docs: Vec<_> = (self.0.published.borrow().iter())
                .filter(|(workspace, _)| workspace == workspace_id)
                .map(|(_, doc_id)| PublicDocSummary {
                    doc_id: doc_id.clone(),
                    mode: PublicDocViewMode::Page,
                    updated_at_ms: None,
                })
                .collect();
            let answer = self.0.lists.pass();
            Box::pin(async move {
                answer.await;
                Ok(docs)
            })
        }
    }

    fn scope() -> AccountScope {
        AccountScope {
            origin: "https://example.com".parse().unwrap(),
            user_id: "lin".into(),
        }
    }

    const EPOCH: u64 = 7;

    /// A shell with the cloud workspaces `remote-a` (0) and `remote-b` (1) of one account in
    /// its sign-in `EPOCH`. The server publishes `doc-pub` in `remote-a`.
    struct Shell {
        server: Rc<Server>,
        platform: Rc<ui::HeadlessPlatform>,
        app: ui::ApplicationHandle,
        handle: ui::WindowHandle<DesktopShellView>,
        _window: ui::HeadlessWindow,
        shell_ids: [String; 2],
    }

    impl Shell {
        fn open() -> Self {
            Self::open_with(true, true)
        }

        /// `list`: the shell reads the published documents. `port`: the host gives the share
        /// menu its port at once.
        fn open_with(list: bool, port: bool) -> Self {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-10");
            for workspace in &mut state.store.workspaces[..2] {
                workspace.kind = WorkspaceKind::Cloud;
            }
            let shell_ids = [0, 1].map(|index| state.store.workspaces[index].id.clone());
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            let server = Rc::new(Server::default());
            server.publish("remote-a", &["doc-pub"]);
            let shell = Self {
                server,
                platform,
                app,
                handle,
                _window: window,
                shell_ids,
            };
            shell.update(|view, cx| {
                view.cloud.access.insert(scope(), AccountAccess::Active);
                view.cloud.session_epochs.insert(scope(), EPOCH);
                shell.bind(view, 0);
                if port {
                    shell.attach(view, Rc::clone(&shell.server), cx);
                }
                if list {
                    view.attach_doc_facts_ports(
                        DocFactsPorts {
                            members: None,
                            publication: Some(Box::new(Publication(Rc::clone(&shell.server)))),
                        },
                        cx,
                    );
                }
            });
            shell
        }

        fn attach(
            &self,
            view: &mut DesktopShellView,
            server: Rc<Server>,
            cx: &mut Context<DesktopShellView>,
        ) {
            view.attach_collab_ports(
                DesktopCollabPorts {
                    publication: Some(Box::new(Publication(server))),
                    ..Default::default()
                },
                cx,
            );
        }

        /// Show the cloud workspace `remote-a` (0) or `remote-b` (1).
        fn bind(&self, view: &mut DesktopShellView, index: usize) {
            let shell_id = self.shell_ids[index].clone();
            let session = WorkspaceSession::new(&shell_id, "lin", 1, HostKind::Native, "", "", 1);
            view.state.store.switch_workspace(index);
            view.cloud.binding = Some(CloudBinding {
                scope: scope(),
                remote_id: ["remote-a", "remote-b"][index].into(),
                shell_id,
                session: Arc::new(Mutex::new(session.unwrap())),
                editor_updates: Default::default(),
                doc_id: None,
                collaborators: Vec::new(),
            });
        }

        /// Leave the cloud workspace for a local one.
        fn leave_for_local(&self, view: &mut DesktopShellView) {
            view.cloud.binding = None;
            let index = view.state.store.active_workspace_idx;
            view.state.store.workspaces[index].kind = WorkspaceKind::Local;
        }

        fn update<T>(
            &self,
            f: impl FnOnce(&mut DesktopShellView, &mut Context<DesktopShellView>) -> T,
        ) -> T {
            let output = (self.app).update(|cx| self.handle.update(cx, |view, _, cx| f(view, cx)));
            self.platform.run_until_parked();
            output.unwrap()
        }

        fn release(&self, gate: &Gate) {
            gate.release();
            self.platform.run_until_parked();
        }

        fn log(&self) -> Vec<String> {
            self.server.log.borrow_mut().drain(..).collect()
        }

        fn published(&self, doc_id: &str) -> bool {
            self.update(|view, _| view.doc_is_published(doc_id))
        }

        /// The share state that the menu shows for `doc_id`, and its error.
        fn menu(&self, doc_id: &str) -> Option<(Option<bool>, Option<String>)> {
            self.update(|view, _| {
                let share = view.active_share_slot(doc_id)?;
                let public = share.doc_share_state().map(|state| state.public);
                Some((public, share.error.clone()))
            })
        }
    }

    #[test]
    fn the_header_shows_the_published_list_else_the_menu_state() {
        let shell = Shell::open();
        assert!(shell.published("doc-pub") && !shell.published("doc-x"));

        // Another client publishes `doc-x` and unpublishes `doc-pub` after the list read. Each
        // menu read goes to the list.
        shell.server.publish("remote-a", &["doc-x"]);
        for (doc_id, public) in [("doc-x", true), ("doc-pub", false)] {
            shell.update(|view, cx| view.load_doc_share_state(doc_id, cx));
            assert_eq!(shell.menu(doc_id), Some((Some(public), None)), "{doc_id}");
        }
        assert!(shell.published("doc-x") && !shell.published("doc-pub"));

        // A new list that names `doc-pub` again wins over the old menu state of `doc-pub`.
        shell.server.publish("remote-a", &["doc-pub"]);
        shell.update(|view, cx| assert!(view.reset_active_workspace_sync(cx)));
        assert_eq!(shell.menu("doc-pub"), Some((Some(false), None)));
        assert!(shell.published("doc-pub") && !shell.published("doc-x"));

        // A local workspace publishes nothing.
        shell.update(|view, _| shell.leave_for_local(view));
        assert!(!shell.published("doc-pub"));
        assert_eq!(shell.menu("doc-pub"), None);

        // Before the server lists the published documents, the header shows the menu state.
        drop(shell);
        let shell = Shell::open_with(false, true);
        assert!(!shell.published("doc-pub"));
        shell.update(|view, cx| view.load_doc_share_state("doc-pub", cx));
        assert!(shell.published("doc-pub"));
    }

    #[test]
    fn a_confirmed_publication_reaches_the_list_after_the_menu_moves_on() {
        for (doc_id, publish) in [("doc-x", true), ("doc-pub", false)] {
            let shell = Shell::open();
            shell.update(|view, cx| view.load_doc_share_state(doc_id, cx));
            shell.log();
            shell.server.requests.held.set(true);
            shell.update(|view, cx| assert!(view.toggle_doc_publication(cx)));
            shell.update(|view, cx| view.load_doc_share_state("doc-other", cx));
            shell.release(&shell.server.requests);
            let change = if publish { "publish" } else { "unpublish" };
            assert_eq!(
                shell.log(),
                [
                    format!("{change}:remote-a:{doc_id}"),
                    "get:remote-a:doc-other".into()
                ],
            );
            assert_eq!(shell.published(doc_id), publish, "{doc_id}");
            assert_eq!(shell.menu("doc-other"), Some((Some(false), None)));
            assert_eq!(shell.menu(doc_id), None);
        }
    }

    #[test]
    fn the_last_list_keeps_a_publication_that_the_server_confirmed_during_its_read() {
        let shell = Shell::open();
        shell.update(|view, cx| view.load_doc_share_state("doc-x", cx));
        shell.server.lists.held.set(true);
        shell.update(|view, cx| assert!(view.reset_active_workspace_sync(cx)));
        shell.update(|view, cx| assert!(view.toggle_doc_publication(cx)));
        assert!(shell.published("doc-x"));
        shell.release(&shell.server.lists);
        assert!(shell.published("doc-x") && shell.published("doc-pub"));
    }

    #[test]
    fn a_read_during_a_request_runs_after_it_for_the_last_document_of_the_menu() {
        // The menu goes to `doc-b` and back to `doc-a` while the read of `doc-a` runs.
        let shell = Shell::open();
        shell.server.requests.held.set(true);
        shell.update(|view, cx| {
            view.load_doc_share_state("doc-a", cx);
            view.load_doc_share_state("doc-b", cx);
            view.load_doc_share_state("doc-a", cx);
        });
        assert_eq!(shell.menu("doc-a"), Some((None, None)));
        shell.release(&shell.server.requests);
        assert_eq!(shell.log(), ["get:remote-a:doc-a", "get:remote-a:doc-a"]);
        assert_eq!(shell.menu("doc-a"), Some((Some(false), None)));

        // The menu opens `doc-pub` again while its change runs.
        shell.update(|view, cx| view.load_doc_share_state("doc-pub", cx));
        shell.log();
        shell.server.requests.held.set(true);
        shell.update(|view, cx| {
            assert!(view.toggle_doc_publication(cx));
            view.load_doc_share_state("doc-pub", cx);
            assert!(!view.toggle_doc_publication(cx));
        });
        shell.release(&shell.server.requests);
        assert_eq!(
            shell.log(),
            ["unpublish:remote-a:doc-pub", "get:remote-a:doc-pub"]
        );
        assert_eq!(shell.menu("doc-pub"), Some((Some(false), None)));
        assert!(!shell.published("doc-pub"));
    }

    #[test]
    fn a_failed_read_keeps_the_list_and_the_menu_reads_again_when_it_opens() {
        let shell = Shell::open();
        shell.update(|view, cx| view.load_doc_share_state("doc-pub", cx));
        shell.update(|view, cx| assert!(view.toggle_doc_publication(cx)));
        assert!(!shell.published("doc-pub"));
        // Another client publishes it again, and the next read fails.
        shell.server.publish("remote-a", &["doc-pub"]);
        shell.server.failing_reads.set(1);
        shell.update(|view, cx| view.load_doc_share_state("doc-pub", cx));
        let error = RemoteError::TransientNetwork.to_string();
        assert_eq!(shell.menu("doc-pub"), Some((Some(false), Some(error))));
        assert!(!shell.published("doc-pub"));
        shell.update(|view, cx| view.load_doc_share_state("doc-pub", cx));
        assert_eq!(shell.menu("doc-pub"), Some((Some(true), None)));
        assert!(shell.published("doc-pub"));
        assert_eq!(
            shell.log(),
            [
                "get:remote-a:doc-pub",
                "unpublish:remote-a:doc-pub",
                "get:remote-a:doc-pub",
                "get:remote-a:doc-pub"
            ]
        );
    }

    #[test]
    fn another_workspace_or_sign_in_drops_the_requests_and_answers_of_the_menu() {
        type Leave = fn(&Shell, &mut DesktopShellView);
        let cases: [(&str, Leave); 4] = [
            ("workspace", |shell, view| shell.bind(view, 1)),
            ("sign-in", |_, view| {
                view.cloud.session_epochs.insert(scope(), EPOCH + 1);
            }),
            ("sign-out", |_, view| {
                view.cloud.session_epochs.remove(&scope());
                view.cloud.access.insert(scope(), AccountAccess::SignedOut);
            }),
            ("local", |shell, view| shell.leave_for_local(view)),
        ];
        for (name, leave) in cases {
            let shell = Shell::open();
            shell.update(|view, cx| view.load_doc_share_state("doc-x", cx));
            shell.server.requests.held.set(true);
            shell.update(|view, cx| {
                assert!(view.toggle_doc_publication(cx));
                view.load_doc_share_state("doc-b", cx);
            });
            shell.update(|view, cx| {
                leave(&shell, view);
                cx.notify();
            });
            shell.release(&shell.server.requests);
            // The change went out before the shell left. The read of `doc-b` never does.
            assert_eq!(
                shell.log(),
                ["get:remote-a:doc-x", "publish:remote-a:doc-x"],
                "{name}"
            );
            shell.update(|view, cx| {
                let share = &view.collab.share;
                assert_eq!(share.doc_id.as_deref(), Some("doc-b"), "{name}");
                assert!(share.state.is_none() && share.error.is_none(), "{name}");
                assert!(view.current_public_doc_address().is_none(), "{name}");
                for doc_id in ["doc-x", "doc-b"] {
                    assert!(view.active_share_slot(doc_id).is_none(), "{name}");
                    assert!(!view.doc_is_published(doc_id), "{name}");
                }
                let shared = view.state.store.shared_doc_ids().unwrap_or_default();
                assert!(!shared.contains("doc-x"), "{name}");
                // A keyboard toggle of the old target sends nothing.
                assert!(!view.toggle_doc_publication(cx), "{name}");
            });
            assert!(shell.log().is_empty(), "{name}");
        }
    }

    #[test]
    fn a_menu_reads_once_the_host_gives_a_port_and_a_replaced_port_stays_replaced() {
        let shell = Shell::open_with(true, false);
        shell.update(|view, cx| view.load_doc_share_state("doc-pub", cx));
        assert!(shell.log().is_empty());
        shell.update(|view, cx| shell.attach(view, Rc::clone(&shell.server), cx));
        assert_eq!(shell.log(), ["get:remote-a:doc-pub"]);
        assert_eq!(shell.menu("doc-pub"), Some((Some(true), None)));

        let next = Rc::new(Server::default());
        shell.server.requests.held.set(true);
        shell.update(|view, cx| {
            view.load_doc_share_state("doc-pub", cx);
            shell.attach(view, Rc::clone(&next), cx);
        });
        shell.release(&shell.server.requests);
        shell.update(|view, cx| view.load_doc_share_state("doc-pub", cx));
        assert_eq!(shell.log(), ["get:remote-a:doc-pub"]);
        assert_eq!(*next.log.borrow(), ["get:remote-a:doc-pub"]);
    }
}
