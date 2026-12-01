//! Drive the host replicas of cloud workspaces on the UI scheduler clock and project the bound
//! replica into the shell.

use std::{sync::TryLockError, time::Duration};

use affine_client::{auth::AccountAccess, doc_sync::SyncWake};
use affine_store::{
    AccountScope,
    workspace_db::{USERDATA_TABLE_NAMES, WORKSPACE_DB_TABLE_NAMES},
};
use ui::Context;

use super::{DesktopCloudHost, web_replica::web_cloud_metadata, web_session::WebSessionSource};
use crate::{
    DesktopShellView,
    doc_store::{DocMap, LoadedWorkspaceMetadata, unhydrated_doc_entry},
};

/// The tick that drives reconnects, heartbeats, and protocol deadlines without a wake.
const MAINTENANCE_TICK: Duration = Duration::from_millis(250);

/// Group wakes for one frame after a wake changes the shell.
const WAKE_SPACING: Duration = Duration::from_millis(16);

/// The replica revisions that the native shell projected for the bound workspace.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(crate) struct ProjectedRevisions {
    shell_id: String,
    root: Option<(u64, Vec<Option<u64>>)>,
    docs: std::collections::BTreeMap<String, (u64, u64)>,
}

/// The outcome of one projection of the bound replica into the shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Projection {
    /// A sync tick holds the session. The shell keeps its content and asks again.
    Busy,
    Unchanged,
    Changed,
}

/// What one tick of the replica clock did.
struct ClockTick {
    changed: bool,
    busy: bool,
}

impl DesktopShellView {
    pub fn accepts_web_oauth(&self, state: &str) -> bool {
        matches!(&self.cloud.dialog, Some(super::CloudDialog::SignIn {
            step: affine_client::auth::SignInStep::WaitingOAuth { state: expected, .. }, ..
        }) if expected == state)
    }

    /// Whether the sign-in of this shell waits for a code or a magic link sent to `email`. The
    /// email matches as the sign-in checks it: trimmed, and in any letter case.
    pub fn accepts_magic_link(&self, email: &str) -> bool {
        use affine_client::auth::SignInStep;
        matches!(&self.cloud.dialog, Some(super::CloudDialog::SignIn {
            step: SignInStep::EnteringCode { email: expected, .. }
                | SignInStep::WaitingMagicLink { email: expected, .. },
            ..
        }) if expected.eq_ignore_ascii_case(email.trim()))
    }

    /// Tick the host replicas through the [`DesktopCloud`] every 250 ms. `now` reads the host
    /// wall clock in Unix milliseconds.
    pub fn start_web_cloud_clock(
        &mut self,
        now: impl Fn() -> i64 + 'static,
        cx: &mut Context<Self>,
    ) {
        self.run_replica_clock(None, SyncWake::default(), now, cx);
    }

    /// Tick the host replicas at once when `wake` fires, and every 250 ms for reconnects,
    /// heartbeats, and protocol deadlines. `pump` is a second handle of the host over the same
    /// replicas: the clock ticks them through it, so an account operation that holds the
    /// [`DesktopCloud`] stops no sync.
    pub fn start_cloud_replica_clock(
        &mut self,
        pump: Box<dyn DesktopCloudHost>,
        wake: SyncWake,
        now: impl Fn() -> i64 + 'static,
        cx: &mut Context<Self>,
    ) {
        self.run_replica_clock(Some(pump), wake, now, cx);
    }

    fn run_replica_clock(
        &mut self,
        mut pump: Option<Box<dyn DesktopCloudHost>>,
        wake: SyncWake,
        now: impl Fn() -> i64 + 'static,
        cx: &mut Context<Self>,
    ) {
        let clock = self.cloud_clock.0.clone();
        // Each writer of a synced session wakes the clock with its edits and writes.
        self.state.store.set_replica_wake(wake.clone());
        let mut waiter = wake.waiter();
        // A page that a view starts to show opens from the local database at once, without a wait
        // for the maintenance tick.
        let mut last_visible = self.state.visible_doc_ids();
        cx.observe(&cx.entity(), move |shell, _, _| {
            let visible = shell.state.visible_doc_ids();
            if visible != last_visible {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let opened = visible.iter().filter(|id| !last_visible.contains(id));
                    let closed = last_visible.iter().filter(|id| !visible.contains(id));
                    shell.state.store.change_shown_docs(opened, closed);
                }
                wake.wake();
                last_visible = visible;
            }
        })
        .detach();
        cx.spawn(async move |shell, cx| {
            loop {
                let woken = waiter.wait_or(clock.timer(MAINTENANCE_TICK)).await;
                let Ok(mut tick) = shell.update(cx, |shell, cx| {
                    shell.tick_web_cloud(pump.as_deref_mut(), now(), cx)
                }) else {
                    break;
                };
                let changed = tick.changed;
                // The sync tick on the runtime holds the session: project after it ends, and
                // start no further tick for that.
                while tick.busy {
                    clock.timer(WAKE_SPACING).await;
                    let Ok(next) = shell.update(cx, |shell, cx| shell.project_bound_replica(cx))
                    else {
                        return;
                    };
                    tick = next;
                }
                if woken && (changed || tick.changed) {
                    clock.timer(WAKE_SPACING).await;
                }
            }
        })
        .detach();
    }

    /// Read the catalogs again after the network came back.
    pub fn web_cloud_online(&mut self, cx: &mut Context<Self>) {
        self.reload_web_cloud(WebSessionSource::Online, cx);
    }

    /// Check the cookie session and read the catalogs again. `source` names what asked.
    pub(super) fn reload_web_cloud(&mut self, source: WebSessionSource, cx: &mut Context<Self>) {
        if self.cloud.busy {
            self.cloud.retry_web_catalog = true;
            return;
        }
        self.cloud.retry_web_catalog = false;
        self.cloud.workspace_names.reset_fetches();
        let now = self.cloud_now_ms();
        self.run_cloud(
            async move |cloud| {
                cloud.reload_catalogs(now, source).await;
                Ok(())
            },
            |this, (), cx| {
                this.cloud.workspace_names.reset_fetches();
                this.sync_cloud_workspace_names(cx);
            },
            cx,
        );
    }

    fn tick_web_cloud(
        &mut self,
        pump: Option<&mut (dyn DesktopCloudHost + 'static)>,
        now: i64,
        cx: &mut Context<Self>,
    ) -> ClockTick {
        let retry_catalog = self.cloud.retry_web_catalog && !self.cloud.busy;
        if retry_catalog {
            self.web_cloud_online(cx);
        }
        let linked_doc = self.pending_native_link_doc_to_hydrate();
        let host = match pump {
            Some(pump) => pump,
            None => match self.cloud_runtime.as_mut() {
                Some(cloud) => cloud.host.as_mut(),
                None => {
                    self.save_bound_cloud_route();
                    return ClockTick {
                        changed: retry_catalog,
                        busy: false,
                    };
                }
            },
        };
        for (scope, id) in std::mem::take(&mut self.cloud.web_closed_workspaces) {
            host.close_web_workspace(&scope, &id);
        }
        let binding = self.cloud.binding.as_ref();
        let mut visible = self.state.visible_doc_ids();
        if let Some(doc) = linked_doc.filter(|doc| !visible.contains(doc)) {
            visible.push(doc);
        }
        #[cfg(target_arch = "wasm32")]
        if binding.is_some() {
            for id in self.editor_host.shown_doc_ids(&self.state.store) {
                if !visible.contains(&id) {
                    visible.push(id);
                }
            }
        }
        // Only an active account sends, and never for a sealed workspace: also while an
        // account operation that ends the account still runs, and not for an account that this
        // shell does not know yet.
        let (access, workspace_access) = (&self.cloud.access, &self.cloud.workspace_access);
        let sends = |scope: &AccountScope, id: &str| {
            access.get(scope) == Some(&AccountAccess::Active)
                && workspace_access.get(&(scope.clone(), id.to_owned()))
                    != Some(&AccountAccess::Sealed)
        };
        let errors = host.tick_web_workspace(
            binding.map(|binding| {
                (
                    &binding.scope,
                    binding.remote_id.as_str(),
                    visible.as_slice(),
                )
            }),
            &sends,
            now,
        );
        let mut progress = super::sync_progress::WorkspaceProgress::new();
        host.visit_workspace_sync_progress(&mut |scope, id, state| {
            if sends(scope, id) {
                let epoch = self.cloud.session_epochs.get(scope).copied();
                progress
                    .entry(scope.clone())
                    .or_default()
                    .insert(id.to_owned(), (epoch, state));
            }
        });
        let mut changed = self.cloud.sync_progress != progress;
        if changed {
            self.cloud.sync_progress = progress;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let storage_failed = host.web_workspace_storage_failed();
            changed |= std::mem::replace(&mut self.cloud.web_storage_failed, storage_failed)
                != storage_failed;
        }
        let projected = self.project_replica(&visible, cx);
        changed |= projected.changed;
        self.cloud.workspace_avatars.release_retired(cx);
        if changed {
            cx.notify();
        }
        self.save_bound_cloud_route();
        let reported_error = !errors.is_empty();
        for (scope, workspace, error) in errors {
            self.cloud_remote_error(scope, workspace, error, cx);
        }
        ClockTick {
            changed: changed || retry_catalog || reported_error,
            busy: projected.busy,
        }
    }

    /// Project the bound replica again after a sync tick held its session.
    fn project_bound_replica(&mut self, cx: &mut Context<Self>) -> ClockTick {
        let visible = self.state.visible_doc_ids();
        let tick = self.project_replica(&visible, cx);
        if tick.changed {
            cx.notify();
        }
        tick
    }

    fn project_replica(&mut self, visible: &[String], cx: &mut Context<Self>) -> ClockTick {
        let projection = self.project_web_cloud(visible);
        let busy = projection == Projection::Busy;
        // A page read from the local database needs no session.
        #[cfg(not(target_arch = "wasm32"))]
        let projection = if self.state.store.take_stored_docs() {
            Projection::Changed
        } else {
            projection
        };
        // A route of the start link opens once the replica holds its target.
        let changed = if self.retry_cloud_link_route(cx) || projection == Projection::Changed {
            self.sync_editors(cx);
            true
        } else {
            !busy
                && self.cloud.binding.is_some()
                && self.editor_host.sync_fetched_blobs(&self.state.store, cx)
        };
        ClockTick { changed, busy }
    }

    /// Keep the route of the page on the bound cloud workspace, so that a reload of the page
    /// opens it again. Only a host that restores the last cloud workspace reads that route back,
    /// so only such a host gets it: another host would keep a workspace ID that it never opens.
    fn save_bound_cloud_route(&mut self) {
        self.cancel_cloud_link_route_if_left();
        // The route of the start link waits for the replica: the page keeps that link.
        if self.cloud.last_workspace.is_none() || self.cloud.pending_link_route.is_some() {
            return;
        }
        let active = &self.state.store.active_workspace().id;
        let Some(shell_id) = (self.cloud.binding.as_ref())
            .map(|binding| &binding.shell_id)
            .filter(|shell_id| *shell_id == active)
        else {
            self.cloud.saved_route = None;
            return;
        };
        let view = (
            shell_id.clone(),
            self.state.split.active().active_route().clone(),
        );
        if self.cloud.saved_route.as_ref() != Some(&view) {
            self.save_cloud_route(&view.0, &view.1);
            self.cloud.saved_route = Some(view);
        }
    }

    fn project_web_cloud(&mut self, visible: &[String]) -> Projection {
        let Some(binding) = self.cloud.binding.as_mut() else {
            return Projection::Unchanged;
        };
        let session = binding.session.clone();
        let session = match session.try_lock() {
            Ok(session) => session,
            Err(TryLockError::WouldBlock) => return Projection::Busy,
            Err(TryLockError::Poisoned(_)) => return Projection::Unchanged,
        };
        // Web Desktop keeps the marks on the binding; the native host keeps them per shell.
        #[cfg(target_arch = "wasm32")]
        let (root_mark, doc_marks) = (
            &mut binding.web_root_revision,
            &mut binding.web_doc_revisions,
        );
        #[cfg(not(target_arch = "wasm32"))]
        let (root_mark, doc_marks) = {
            let projected = &mut self.cloud.projected;
            if projected.shell_id != binding.shell_id {
                *projected = ProjectedRevisions {
                    shell_id: binding.shell_id.clone(),
                    ..Default::default()
                };
            }
            (&mut projected.root, &mut projected.docs)
        };
        let revision = {
            let directory = session.directory().lock_directory();
            let db = directory.db();
            let tables = WORKSPACE_DB_TABLE_NAMES
                .iter()
                .map(|&table| db.db_table(table).map(|t| t.revision()))
                .chain(
                    USERDATA_TABLE_NAMES
                        .iter()
                        .map(|&table| db.userdata_table(table).map(|t| t.revision())),
                )
                .collect();
            (db.root().revision(), tables)
        };
        let store = &mut self.state.store;
        let mut changed = false;
        let mut root_updated = false;
        if root_mark.as_ref() != Some(&revision)
            && let Some(LoadedWorkspaceMetadata {
                directory,
                docs: metas,
                folder_rows,
            }) = web_cloud_metadata(&session)
        {
            let client_id = session.client_id();
            let mut existing_metas = Vec::with_capacity(metas.len());
            let mut next_docs = DocMap::new();
            let mut built = true;
            for (id, meta) in metas {
                if store.docs.contains_key(&id) {
                    existing_metas.push((id, meta));
                } else if let Ok(entry) = unhydrated_doc_entry(meta, client_id) {
                    next_docs.insert(id, entry);
                } else {
                    built = false;
                    break;
                }
            }
            if built {
                let mut moved_to_or_from_trash = Vec::new();
                for (id, mut meta) in existing_metas {
                    if let Some(mut old) = store.docs.remove(&id) {
                        let was_trashed = old.meta.trashed;
                        meta.summary = std::mem::take(&mut old.meta.summary);
                        meta.outgoing_refs = std::mem::take(&mut old.meta.outgoing_refs);
                        old.meta = meta;
                        if was_trashed != old.meta.trashed {
                            moved_to_or_from_trash.push(id.clone());
                        }
                        next_docs.insert(id, old);
                    }
                }
                for id in store.docs.keys() {
                    store.link_graph.remove_doc(id);
                    doc_marks.remove(id);
                }
                store.directory = directory;
                store.docs = next_docs;
                store.folder_rows = folder_rows;
                for id in moved_to_or_from_trash {
                    store.index_doc_links(&id);
                }
                store.load_navigation();
                store.sync_active_workspace_name_from_root();
                store.folders_changed();
                *root_mark = Some(revision);
                changed = true;
                root_updated = true;
            }
        }
        for id in visible {
            let Some(revision) = session.doc_instance_version(id) else {
                continue;
            };
            if doc_marks.get(id) != Some(&revision)
                && store.hydrate_doc(id, session.doc_update_v1(id)) == Ok(true)
            {
                doc_marks.insert(id.clone(), revision);
                changed = true;
            }
        }
        {
            let mut shown = self.editor_host.shown_doc_ids(store);
            shown.extend(visible.iter().cloned());
            changed |= store.unload_cold_docs(&session, &shown);
        }
        drop(session);
        if root_updated {
            changed |= self.sync_active_cloud_workspace_name();
        }
        if changed {
            Projection::Changed
        } else {
            Projection::Unchanged
        }
    }
}

#[cfg(test)]
mod frame_budget_tests {
    //! Window frames that an idle shell draws on the scheduler clock (`FrameProbe` records).

    use std::{
        cell::Cell,
        collections::BTreeMap,
        rc::Rc,
        sync::{Arc, Mutex, OnceLock, PoisonError},
        time::Duration,
    };

    use affine_client::{
        AccountAccess, HostKind, WorkspaceSession, doc_sync::SyncWake, remote::RemoteWorkspace,
    };
    use affine_store::{
        AccountScope, CanonicalOrigin,
        workspace_db::{USERDATA_TABLE_NAMES, WORKSPACE_DB_TABLE_NAMES},
    };
    use blocksuite_playground_doc::{client_id_from_seed, session::PageDocSession};
    use playground::{
        PlaygroundView,
        editor_session::{DocPoint, DocumentSelection},
    };
    use ui::{
        ApplicationHandle, Entity, HeadlessPlatform, HeadlessWindow, RgbaImage, WindowHandle,
        telemetry::{
            self, Batch, DrainMode, FrameRecord, ManualClock, Pipeline, PruneTier, ScopeGuard,
            ScopeId, ScopeKey, ScopeValue, Sink,
        },
    };
    use ui_tokens::ThemeMode;
    use y_octo::{TextDeltaOp, TextInsert};

    use super::{ProjectedRevisions, WAKE_SPACING};
    use crate::{
        DesktopAppState, DesktopShellView, WorkspaceKind,
        cloud::{
            CloudBinding, DesktopCloudAccount,
            account_ops::tests::{Fake, Ports},
        },
        doc_store::PendingUpdates,
        editor_host::tests::open_test_shell,
        split_view::DocViewMode,
    };

    const VSYNC: Duration = Duration::from_millis(16);

    #[derive(Clone, Default)]
    struct Frames(Arc<Mutex<Vec<FrameRecord>>>);

    impl Sink for Frames {
        fn accept(&mut self, batch: &Batch<'_>) {
            let mut frames = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            frames.extend_from_slice(&batch.frames);
        }
    }

    impl Frames {
        /// Takes the presented frames of `scope`. Other tests of this binary draw windows on their
        /// own threads while the pipeline is installed; their frames carry another scope.
        fn take(&self, scope: ScopeId) -> usize {
            telemetry::flush();
            let mut frames = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let (ours, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *frames)
                .into_iter()
                .partition(|frame| frame.window_scope == scope.0);
            *frames = rest;
            ours.len()
        }
    }

    struct Shell {
        platform: Rc<HeadlessPlatform>,
        app: ApplicationHandle,
        handle: WindowHandle<DesktopShellView>,
        window: HeadlessWindow,
    }

    impl Shell {
        fn open(state: DesktopAppState) -> Self {
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            let shell = Self {
                platform,
                app,
                handle,
                window,
            };
            shell.vsyncs(VSYNC * 60);
            shell
        }

        fn update<T>(
            &self,
            f: impl FnOnce(
                &mut DesktopShellView,
                &mut ui::Window,
                &mut ui::Context<DesktopShellView>,
            ) -> T,
        ) -> T {
            self.app.update(|cx| self.handle.update(cx, f).unwrap())
        }

        /// One display refresh per 16 ms: the window draws only while it is dirty.
        fn vsyncs(&self, span: Duration) {
            for _ in 0..span.as_millis() / VSYNC.as_millis() {
                self.platform.advance_clock(VSYNC);
                self.platform.run_until_parked();
                self.window.request_frame();
            }
        }

        fn editor(&self, pane: usize) -> Entity<PlaygroundView> {
            self.update(|shell, _, _| {
                let id = shell.state.split.panes[pane].id;
                shell.editor_host().pane_entity(id).unwrap()
            })
        }

        /// Focus the editor of `pane` with a collapsed caret in `block`.
        fn place_caret(&self, pane: usize, block: &str) {
            let editor = self.editor(pane);
            self.update(|_, window, cx| {
                editor.update(cx, |view, cx| {
                    let caret = DocumentSelection::caret(DocPoint::new(block, 3));
                    view.select_document_range(caret, window, cx);
                })
            });
            self.window.request_frame();
        }

        fn blink_running(&self, pane: usize) -> bool {
            let editor = self.editor(pane);
            self.app.update(|cx| editor.read(cx).caret_blink_running())
        }

        fn caret_bounds(&self) -> Option<[f32; 4]> {
            self.update(|_, window, _| {
                let snapshot = window.frame_snapshot();
                let b = snapshot.elements.get("page.local_caret")?.bounds;
                Some([b.x, b.y, b.width, b.height])
            })
        }

        fn image(&self) -> RgbaImage {
            self.update(|_, window, _| window.render_to_image().unwrap())
        }
    }

    /// The pixels of `image` inside `[x, y, width, height]` (logical pixels at scale 1), widened
    /// by 2 px on each side.
    fn crop(image: &RgbaImage, [x, y, width, height]: [f32; 4]) -> Vec<[u8; 4]> {
        let x0 = (x - 2.0).max(0.0) as u32;
        let y0 = y.max(0.0) as u32;
        let x1 = ((x + width + 2.0) as u32).min(image.width());
        let y1 = ((y + height) as u32).min(image.height());
        (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| image.get_pixel(x, y).0))
            .collect()
    }

    /// A shell whose active workspace is bound to a cloud session holding the shown page, with
    /// every revision marked as projected and the replica clock running.
    fn bind_cloud(
        shell: &Shell,
        pump: Ports,
        wake: SyncWake,
    ) -> (Arc<Mutex<WorkspaceSession>>, String) {
        let doc = shell.update(|shell, _, _| {
            let pane = shell.state.split.active();
            pane.active_route().doc_id().unwrap().to_owned()
        });
        let session = shell.update(|view, _, cx| {
            let scope = AccountScope {
                origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                user_id: "lin".into(),
            };
            let shell_id = view.state.store.active_workspace().id.clone();
            let idx = view.state.store.active_workspace_idx;
            view.state.store.workspaces[idx].kind = WorkspaceKind::Cloud;
            let mut session = WorkspaceSession::new(
                "ws-frames",
                "lin",
                1,
                HostKind::Native,
                "frames",
                "https://app.affine.pro",
                1,
            )
            .unwrap();
            let bytes = view.state.store.docs[&doc]
                .try_session()
                .unwrap()
                .encode_update_v1()
                .unwrap();
            let mut page = PageDocSession::new(&doc, client_id_from_seed(7)).unwrap();
            page.apply_remote_update_v1(&bytes).unwrap();
            session.register_loaded_doc(doc.clone(), page);
            session.open_document(&doc).unwrap();
            let root = {
                let directory = session.directory().lock_directory();
                let db = directory.db();
                let tables = (WORKSPACE_DB_TABLE_NAMES.iter())
                    .map(|&table| db.db_table(table).map(|t| t.revision()))
                    .chain(
                        (USERDATA_TABLE_NAMES.iter())
                            .map(|&table| db.userdata_table(table).map(|t| t.revision())),
                    )
                    .collect();
                (db.root().revision(), tables)
            };
            view.cloud.projected = ProjectedRevisions {
                shell_id: shell_id.clone(),
                root: Some(root),
                docs: BTreeMap::from([(doc.clone(), session.doc_instance_version(&doc).unwrap())]),
            };
            view.cloud
                .access
                .insert(scope.clone(), AccountAccess::Active);
            view.cloud.session_epochs.insert(scope.clone(), 1);
            view.cloud.accounts.insert(
                scope.clone(),
                DesktopCloudAccount {
                    profile: None,
                    workspaces: vec![RemoteWorkspace {
                        id: "ws-frames".into(),
                        name: "Cloud".into(),
                        read_only: false,
                    }],
                },
            );
            let session = Arc::new(Mutex::new(session));
            view.cloud.binding = Some(CloudBinding {
                scope,
                remote_id: "ws-frames".into(),
                shell_id,
                session: session.clone(),
                editor_updates: PendingUpdates::default(),
                doc_id: None,
                collaborators: Vec::new(),
            });
            view.start_cloud_replica_clock(Box::new(pump), wake, || 0, cx);
            session
        });
        (session, doc)
    }

    /// Another client inserts `text` at the start of `block` of the shown page.
    fn remote_insert(
        session: &Mutex<WorkspaceSession>,
        doc: &str,
        block: &str,
        text: &str,
        client_seed: u64,
    ) {
        let mut session = session.lock().unwrap();
        let mut peer = PageDocSession::new(doc, client_id_from_seed(client_seed)).unwrap();
        peer.apply_remote_update_v1(&session.doc_update_v1(doc).unwrap())
            .unwrap();
        let before = peer.encode_state_vector_v1().unwrap();
        let insert = TextDeltaOp::Insert {
            insert: TextInsert::Text(text.into()),
            format: None,
        };
        peer.apply_text_delta(block, "prop:text", &[insert], 1)
            .unwrap();
        let delta = peer.encode_diff_v1(&before).unwrap();
        let page = session.active_doc_mut().unwrap();
        page.apply_remote_update_v1(&delta).unwrap();
    }

    /// The frame records of this thread's windows, under a scope named `name`. The pipeline
    /// stays installed for the whole test binary, so tests on other threads keep their frames.
    fn probe(name: &str) -> (&'static Frames, ScopeId, ScopeGuard) {
        static FRAMES: OnceLock<Frames> = OnceLock::new();
        let frames = FRAMES.get_or_init(|| {
            let frames = Frames::default();
            let mut pipeline = Pipeline::new(Arc::new(ManualClock::new(7, 9)), frames.clone());
            pipeline.drain = DrainMode::Manual;
            telemetry::install(pipeline);
            telemetry::set_prune_tier(PruneTier::TierC);
            frames
        });
        let scope =
            telemetry::scopes().intern(ScopeId::ROOT, [(ScopeKey::Pane, ScopeValue::from(name))]);
        (frames, scope, telemetry::enter_scope(scope))
    }

    const TWO_SECONDS: Duration = Duration::from_millis(2000);

    #[test]
    fn caret_blinks_only_in_the_focused_editor_and_a_blurred_editor_draws_no_frame() {
        let (frames, scope, _scope) = probe("caret focus");
        let shell = Shell::open(DesktopAppState::seed_showcase(
            ThemeMode::Light,
            "2026-12-12",
        ));
        shell.place_caret(0, "p-1");
        // The caret was placed at a vsync boundary: it is on for 500 ms, then off.
        shell.vsyncs(VSYNC * 2);
        let caret = shell
            .caret_bounds()
            .expect("focused editor paints its caret");
        let caret_on = crop(&shell.image(), caret);
        shell.vsyncs(VSYNC * 32);
        let caret_off = crop(&shell.image(), caret);
        assert_ne!(caret_on, caret_off, "the blink turns the caret off");
        let editor = shell.editor(0);
        // The focus moves to a handle outside the editor, then back without a selection change.
        let outside = shell.update(|_, _, cx| cx.focus_handle());
        // (case, focus change, frames in 2 s, the first frame's caret pixels)
        let cases: [(&str, &dyn Fn(), usize, Option<&Vec<[u8; 4]>>); 3] = [
            ("focused", &|| {}, 4, None),
            (
                "blurred",
                &|| shell.update(|_, w, cx| w.focus(&outside, cx)),
                0,
                Some(&caret_off),
            ),
            (
                "focused again",
                &|| shell.update(|_, w, cx| editor.update(cx, |v, cx| v.focus_editor(w, cx))),
                4,
                Some(&caret_on),
            ),
        ];
        for (case, act, expected, first_frame) in cases {
            act();
            shell.window.request_frame();
            let shown = expected > 0;
            assert_eq!(shell.caret_bounds().is_some(), shown, "{case}");
            assert_eq!(shell.blink_running(0), shown, "{case}");
            if let Some(pixels) = first_frame {
                assert_eq!(&crop(&shell.image(), caret), pixels, "{case}: first frame");
            }
            frames.take(scope);
            shell.vsyncs(TWO_SECONDS);
            assert_eq!(frames.take(scope), expected, "{case}: frames in 2 s");
        }

        // Split view: both panes keep a collapsed caret, and only the focused pane blinks.
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-12");
        state.open_split_edgeless_for_active_doc();
        state.split.focus_pane(1);
        state.open_doc_in_active_pane_with_mode("doc-sync", Some(DocViewMode::Page));
        let shell = Shell::open(state);
        shell.place_caret(1, "p-sync");
        shell.place_caret(0, "p-1");
        shell.vsyncs(VSYNC * 4);
        let running = (shell.blink_running(0), shell.blink_running(1));
        assert_eq!(running, (true, false), "split view");
        frames.take(scope);
        shell.vsyncs(TWO_SECONDS);
        assert_eq!(frames.take(scope), 4, "split view: frames in 2 s");
    }

    #[test]
    fn one_remote_edit_to_the_shown_page_draws_exactly_one_frame() {
        let (frames, scope, _scope) = probe("remote edit");
        let shell = Shell::open(DesktopAppState::seed_showcase(
            ThemeMode::Light,
            "2026-12-12",
        ));
        let (session, doc) =
            bind_cloud(&shell, Ports(Rc::new(Fake::default())), SyncWake::default());
        shell.vsyncs(VSYNC * 60);
        frames.take(scope);
        shell.vsyncs(VSYNC * 60);
        assert_eq!(frames.take(scope), 0, "a bound idle shell draws nothing");
        remote_insert(&session, &doc, "p-1", "R", 9_001);
        shell.vsyncs(VSYNC * 60);
        assert_eq!(frames.take(scope), 1, "one remote edit draws one frame");
        let editor = shell.editor(0);
        let text = shell.app.update(|cx| {
            let page = editor.read(cx).document().workspace.page(&doc).unwrap();
            page.read_editable_text("p-1").unwrap().0.plain
        });
        assert!(text.starts_with('R'), "{text}");
    }

    #[test]
    fn idle_wakes_leave_the_first_remote_edit_immediate_and_later_edits_coalesce() {
        let shell = Shell::open(DesktopAppState::seed_showcase(
            ThemeMode::Light,
            "2026-12-12",
        ));
        let fake = Rc::new(Fake::default());
        let wake = SyncWake::default();
        let (session, doc) = bind_cloud(&shell, Ports(fake.clone()), wake.clone());
        shell.platform.run_until_parked();
        let editor = shell.editor(0);
        let notifications = Rc::new(Cell::new(0));
        let _observer = shell.update(|_, _, cx| {
            let count = notifications.clone();
            cx.observe(&cx.entity(), move |_, _, _| count.set(count.get() + 1))
        });
        let first_edit = Duration::from_micros(600);
        let half_frame = WAKE_SPACING / 2;
        // Time after the preceding step, edit, wakes, total ticks, notifications, text prefix.
        let steps = [
            (Duration::ZERO, "", 1, 1, 0, ""),
            (first_edit, "A", 1, 2, 1, "A"),
            (half_frame, "B", 2, 2, 1, "A"),
            (Duration::ZERO, "C", 1, 2, 1, "A"),
            (half_frame, "", 0, 3, 2, "CBA"),
            (WAKE_SPACING * 2, "", 0, 3, 2, "CBA"),
        ];
        for (step, (advance, edit, wakes, ticks, redraws, prefix)) in steps.into_iter().enumerate()
        {
            shell.platform.advance_clock(advance);
            if !edit.is_empty() {
                remote_insert(&session, &doc, "p-1", edit, 9_001 + step as u64);
            }
            for _ in 0..wakes {
                wake.wake();
            }
            shell.platform.run_until_parked();
            assert_eq!(fake.ticks.borrow().len(), ticks, "edit {edit:?}");
            assert_eq!(notifications.get(), redraws, "edit {edit:?}");
            let text = shell.app.update(|cx| {
                let page = editor.read(cx).document().workspace.page(&doc).unwrap();
                page.read_editable_text("p-1").unwrap().0.plain
            });
            assert!(
                text.starts_with(prefix),
                "expected {prefix:?}, got {text:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        rc::Rc,
        sync::{Arc, Mutex},
    };

    use affine_client::{HostKind, WorkspaceSession};
    use affine_store::{
        CanonicalOrigin,
        directory::DocMode,
        workspace_db::{
            DocIntegrationRefRow, DocPropertiesRow, FavoriteKind, FavoritePosition, FavoriteRef,
            LOCAL_USER_ID, PageIdSource, SettingsRow, UserdataTableName, WorkspaceDb,
            WorkspaceDbTableName,
        },
    };
    use blocksuite_playground_doc::{
        client_id_from_seed,
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{AppContext as _, Application, HeadlessPlatform};
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use super::*;
    use crate::{
        DesktopAppState, DesktopDocStore, DesktopWorkspace, ThemeMode, WorkspaceKind,
        cloud::{
            AccountScope, CloudBinding,
            web_replica::{web_cloud_bucket, web_sign_out_copy},
        },
        doc_store::{DocHydrationState, PageWidth, TemplateDocSettings},
    };

    const ORIGIN: &str = "https://example.test";
    const USER_ID: &str = "cloud-user-99";
    const SPACE: &str = "ws-cloud-proj";
    const NOW_MS: i64 = 1_764_700_000_000;

    fn build_page_session(
        doc_id: &str,
        title: &str,
        body: &str,
        ref_target: Option<&str>,
        seed: u64,
    ) -> PageDocSession {
        let mut page = PageDocSession::new(doc_id, client_id_from_seed(seed)).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: title.to_owned(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note {
                xywh: Some("[0,0,800,400]".into()),
            },
            Some("root"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: body.to_owned(),
            },
            Some("note"),
            None,
            4,
        )
        .unwrap();
        if let Some(target) = ref_target {
            let ref_op = TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(TextAttributes::from([(
                    "reference".into(),
                    Any::Object(Box::new(
                        [
                            ("type".to_owned(), Any::String("LinkedPage".into())),
                            ("pageId".to_owned(), Any::String(target.into())),
                        ]
                        .into_iter()
                        .collect(),
                    )),
                )])),
            };
            page.apply_text_delta(
                "p1",
                "prop:text",
                &[
                    TextDeltaOp::Retain {
                        retain: body.chars().count() as u64,
                        format: None,
                    },
                    ref_op,
                ],
                5,
            )
            .unwrap();
        }
        page
    }

    fn paragraph_texts(entry: &crate::doc_store::LiveDocEntry) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(root) = &entry.snapshot().root {
            for node in root.walk() {
                if let BlockContent::Paragraph { text, .. } = &node.content {
                    out.push(text.plain.clone());
                }
            }
        }
        out
    }

    fn with_cloud_shell(
        session: WorkspaceSession,
        run: impl FnOnce(&mut DesktopShellView, &Arc<Mutex<WorkspaceSession>>),
    ) {
        let bucket = web_cloud_bucket(&session).unwrap();
        let mut store = DesktopDocStore::showcase_shell(bucket.directory);
        store.workspaces = vec![DesktopWorkspace {
            id: SPACE.into(),
            name: "Cloud Space".into(),
            kind: WorkspaceKind::Cloud,
        }];
        store.docs = bucket.docs;
        store.folder_rows = bucket.folder_rows;
        store.reindex_all();
        let state =
            DesktopAppState::from_doc_store_in_memory(store, ThemeMode::Light, "2026-12-09");
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(ORIGIN).unwrap(),
            user_id: USER_ID.into(),
        };
        let session = Arc::new(Mutex::new(session));
        let app = Application::with_platform(HeadlessPlatform::new(1, 1, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            let view = cx.new(|cx| DesktopShellView::new(state, cx));
            view.update(cx, |shell, _| {
                shell.cloud.active_scope = Some(scope.clone());
                shell
                    .cloud
                    .access
                    .insert(scope.clone(), AccountAccess::Active);
                shell
                    .cloud
                    .mounted_keys
                    .insert((scope.clone(), SPACE.into()), SPACE.into());
                shell.cloud.binding = Some(CloudBinding {
                    scope,
                    remote_id: SPACE.into(),
                    shell_id: SPACE.into(),
                    session: session.clone(),
                    editor_updates: Default::default(),
                    doc_id: None,
                    collaborators: Vec::new(),
                    #[cfg(target_arch = "wasm32")]
                    web_root_revision: None,
                    #[cfg(target_arch = "wasm32")]
                    web_doc_revisions: Default::default(),
                });
                run(shell, &session);
            });
        });
    }

    #[test]
    fn web_projection_releases_an_evicted_page_and_reloads_its_new_instance() {
        let mut db = WorkspaceDb::new(SPACE, USER_ID, client_id_from_seed(101));
        db.initialize_meta().unwrap();
        let ids: Vec<_> = (0..17).map(|i| format!("page-{i:02}")).collect();
        for id in &ids {
            db.create_page(PageIdSource::Explicit(id), id, NOW_MS)
                .unwrap();
        }
        let mut session = WorkspaceSession::from_workspace_db(
            db,
            client_id_from_seed(101),
            HostKind::Web,
            ORIGIN,
            ORIGIN,
            NOW_MS,
        )
        .unwrap();
        for (i, id) in ids.iter().enumerate() {
            session.register_loaded_doc(
                id,
                build_page_session(id, id, "Stored body", None, 102 + i as u64),
            );
        }
        session.seed_disk_baseline_docs(ids.iter().cloned());
        session.enable_durable_doc_eviction(true);

        with_cloud_shell(session, |shell, session| {
            shell
                .state
                .store
                .bind_writer(crate::doc_store::SessionWriter::new(
                    SPACE,
                    session.clone(),
                    Default::default(),
                    NOW_MS,
                ));
            assert_eq!(shell.project_web_cloud(&ids), Projection::Changed);
            let cold = &ids[0];
            assert!(shell.state.store.docs[cold].is_hydrated());
            let last = &ids[16];
            {
                let mut bound = session.lock().unwrap();
                bound.set_pinned_open_docs([last.clone()]);
                assert_eq!(
                    bound.evict_idle_open_docs().doc_ids,
                    std::slice::from_ref(cold)
                );
                assert_eq!(bound.loaded_doc_count(), 16);
            }
            assert_eq!(
                shell.project_web_cloud(std::slice::from_ref(last)),
                Projection::Changed
            );
            assert!(!shell.state.store.docs[cold].is_hydrated());
            session.lock().unwrap().register_loaded_doc(
                cold,
                build_page_session(cold, cold, "Reloaded body", None, 240),
            );
            assert_eq!(
                shell.project_web_cloud(std::slice::from_ref(cold)),
                Projection::Changed
            );
            assert!(shell.state.store.docs[cold].is_hydrated());
        });
    }

    #[test]
    fn userdata_only_remote_updates_reproject_and_survive_sign_out_copy() {
        let mut db = WorkspaceDb::new(SPACE, USER_ID, client_id_from_seed(101));
        db.initialize_meta().unwrap();
        db.create_page(PageIdSource::Explicit("doc-1"), "Alpha", NOW_MS)
            .unwrap();
        let mut session = WorkspaceSession::from_workspace_db(
            db,
            client_id_from_seed(101),
            HostKind::Web,
            ORIGIN,
            ORIGIN,
            NOW_MS,
        )
        .unwrap();
        session.register_loaded_doc(
            "doc-1",
            build_page_session("doc-1", "Alpha", "Alpha body", None, 103),
        );

        with_cloud_shell(session, |shell, session| {
            assert_eq!(shell.project_web_cloud(&[]), Projection::Changed);
            assert_eq!(shell.project_web_cloud(&[]), Projection::Unchanged);
            assert!(!shell.state.store.docs["doc-1"].meta.is_favorite);
            assert!(!shell.state.store.template_settings().enable_page_template);

            // Simulate remote peer writing only the 3 userdata$ tables without touching root or db$*.
            let mut remote = WorkspaceDb::new(SPACE, USER_ID, client_id_from_seed(102));
            let fav_bytes = remote
                .place_favorite(
                    &FavoriteRef::new(FavoriteKind::Doc, "doc-1"),
                    FavoritePosition::First,
                )
                .unwrap()
                .unwrap();
            let template_settings = TemplateDocSettings {
                enable_page_template: true,
                page_template_id: Some("doc-1".into()),
                journal_template_id: None,
            };
            remote
                .upsert_userdata_row(
                    UserdataTableName::Settings,
                    &SettingsRow {
                        key: "templateDoc".into(),
                        value: serde_json::to_value(&template_settings).unwrap(),
                    },
                )
                .unwrap();
            remote
                .upsert_userdata_row(
                    UserdataTableName::Settings,
                    &SettingsRow {
                        key: "editor:template-docs".into(),
                        value: serde_json::json!({ "enablePageTemplate": true }),
                    },
                )
                .unwrap();
            let settings_bytes = remote
                .userdata_table(UserdataTableName::Settings)
                .unwrap()
                .encode_update_v1()
                .unwrap();
            let integration_bytes = remote
                .upsert_userdata_row(
                    UserdataTableName::DocIntegrationRef,
                    &DocIntegrationRefRow {
                        id: "int-ref-1".into(),
                        integration_type: "readwise".into(),
                        integration_id: "rw-88".into(),
                        ref_meta: serde_json::json!({ "bookId": 7 }),
                    },
                )
                .unwrap();

            {
                let guard = session.lock().unwrap();
                let mut dir = guard.directory().lock_directory();
                let db = dir.db_mut();
                db.load_userdata_table(UserdataTableName::Favorite, &fav_bytes)
                    .unwrap();
                db.load_userdata_table(UserdataTableName::Settings, &settings_bytes)
                    .unwrap();
                db.load_userdata_table(UserdataTableName::DocIntegrationRef, &integration_bytes)
                    .unwrap();
            }

            assert_eq!(shell.project_web_cloud(&[]), Projection::Changed);
            assert_eq!(shell.project_web_cloud(&[]), Projection::Unchanged);

            let store = &shell.state.store;
            assert_eq!(store.directory.db().user_id(), USER_ID);
            assert!(store.docs["doc-1"].meta.is_favorite);
            assert_eq!(
                store
                    .favorite_docs()
                    .iter()
                    .map(|doc| doc.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["doc-1"]
            );
            assert_eq!(store.template_settings(), template_settings);
            assert_eq!(
                store
                    .directory
                    .db()
                    .userdata_table(UserdataTableName::Settings)
                    .unwrap()
                    .get_row::<SettingsRow>("editor:template-docs")
                    .unwrap()
                    .unwrap()
                    .value,
                serde_json::json!({ "enablePageTemplate": true })
            );
            assert_eq!(
                store
                    .directory
                    .db()
                    .userdata_table(UserdataTableName::DocIntegrationRef)
                    .unwrap()
                    .get_row::<DocIntegrationRefRow>("int-ref-1")
                    .unwrap()
                    .unwrap()
                    .integration_id,
                "rw-88"
            );

            // Sign-out local copy preserves all 3 userdata$ tables.
            let copy = web_sign_out_copy(&session.lock().unwrap(), Vec::new()).unwrap();
            for &table in USERDATA_TABLE_NAMES {
                let local_doc_id = table.local_doc_id(LOCAL_USER_ID);
                assert!(
                    copy.docs.iter().any(|(id, _)| id == &local_doc_id),
                    "sign-out copy missing {local_doc_id}"
                );
            }
        });
    }

    #[test]
    fn hydrated_doc_preserves_body_and_updates_all_properties_and_favorite() {
        let mut db = WorkspaceDb::new(SPACE, USER_ID, client_id_from_seed(201));
        db.initialize_meta().unwrap();
        db.create_page(PageIdSource::Explicit("doc-1"), "Spec", NOW_MS)
            .unwrap();
        let mut session = WorkspaceSession::from_workspace_db(
            db,
            client_id_from_seed(201),
            HostKind::Web,
            ORIGIN,
            ORIGIN,
            NOW_MS,
        )
        .unwrap();
        session.register_loaded_doc(
            "doc-1",
            build_page_session("doc-1", "Spec", "Hydrated paragraph body", None, 202),
        );

        with_cloud_shell(session, |shell, session| {
            assert_eq!(
                shell.project_web_cloud(&["doc-1".into()]),
                Projection::Changed
            );
            let original_client_id = shell.state.store.docs["doc-1"]
                .try_session()
                .unwrap()
                .client_id();
            assert_eq!(
                shell.state.store.docs["doc-1"].hydration,
                DocHydrationState::Hydrated
            );
            assert_eq!(
                paragraph_texts(&shell.state.store.docs["doc-1"]),
                vec!["Hydrated paragraph body"]
            );
            assert_eq!(
                shell.state.store.docs["doc-1"].meta.summary,
                "Hydrated paragraph body"
            );

            let mut remote = WorkspaceDb::new(SPACE, USER_ID, client_id_from_seed(203));
            let props_bytes = remote
                .upsert_db_row(
                    WorkspaceDbTableName::DocProperties,
                    &DocPropertiesRow {
                        id: "doc-1".into(),
                        primary_mode: Some("edgeless".into()),
                        edgeless_color_theme: None,
                        journal: Some("2026-12-09".into()),
                        page_width: Some("fullWidth".into()),
                        is_template: None,
                        integration_type: None,
                        created_by: None,
                        updated_by: None,
                        custom_fields: BTreeMap::new(),
                    },
                )
                .unwrap();
            let fav_bytes = remote
                .place_favorite(
                    &FavoriteRef::new(FavoriteKind::Doc, "doc-1"),
                    FavoritePosition::First,
                )
                .unwrap()
                .unwrap();
            {
                let guard = session.lock().unwrap();
                let mut dir = guard.directory().lock_directory();
                let db = dir.db_mut();
                db.load_db_table(WorkspaceDbTableName::DocProperties, &props_bytes)
                    .unwrap();
                db.load_userdata_table(UserdataTableName::Favorite, &fav_bytes)
                    .unwrap();
            }

            assert_eq!(
                shell.project_web_cloud(&["doc-1".into()]),
                Projection::Changed
            );
            let entry = &shell.state.store.docs["doc-1"];
            assert_eq!(entry.client_id(), original_client_id);
            assert_eq!(entry.hydration, DocHydrationState::Hydrated);
            assert_eq!(paragraph_texts(entry), vec!["Hydrated paragraph body"]);
            assert_eq!(entry.meta.summary, "Hydrated paragraph body");
            assert_eq!(entry.meta.default_mode, DocMode::Edgeless);
            assert_eq!(entry.meta.page_width, Some(PageWidth::Full));
            assert_eq!(entry.meta.journal_date.as_deref(), Some("2026-12-09"));
            assert!(entry.meta.is_favorite);
        });
    }

    #[test]
    fn remote_delete_and_trash_toggle_update_link_graph_and_doc_marks() {
        let mut db = WorkspaceDb::new(SPACE, USER_ID, client_id_from_seed(301));
        db.initialize_meta().unwrap();
        for (id, title) in [
            ("doc-target", "Target"),
            ("doc-deleted", "Deleted Source"),
            ("doc-trashed", "Trashed Source"),
        ] {
            db.create_page(PageIdSource::Explicit(id), title, NOW_MS)
                .unwrap();
        }
        let mut session = WorkspaceSession::from_workspace_db(
            db,
            client_id_from_seed(301),
            HostKind::Web,
            ORIGIN,
            ORIGIN,
            NOW_MS,
        )
        .unwrap();
        session.register_loaded_doc(
            "doc-target",
            build_page_session("doc-target", "Target", "Target body", None, 302),
        );
        session.register_loaded_doc(
            "doc-deleted",
            build_page_session(
                "doc-deleted",
                "Deleted Source",
                "Links to target",
                Some("doc-target"),
                303,
            ),
        );
        session.register_loaded_doc(
            "doc-trashed",
            build_page_session(
                "doc-trashed",
                "Trashed Source",
                "Also links",
                Some("doc-target"),
                304,
            ),
        );

        with_cloud_shell(session, |shell, session| {
            let visible = vec![
                "doc-target".into(),
                "doc-deleted".into(),
                "doc-trashed".into(),
            ];
            assert_eq!(shell.project_web_cloud(&visible), Projection::Changed);
            assert_eq!(shell.state.store.backlinks_for("doc-target").len(), 2);
            assert!(shell.cloud.projected.docs.contains_key("doc-deleted"));
            assert!(shell.cloud.projected.docs.contains_key("doc-trashed"));

            // Remote permanently deletes doc-deleted and trashes doc-trashed.
            {
                let guard = session.lock().unwrap();
                let mut dir = guard.directory().lock_directory();
                let db = dir.db_mut();
                db.delete_page("doc-deleted").unwrap();
                db.trash_page("doc-trashed", NOW_MS + 10).unwrap();
            }
            assert_eq!(shell.project_web_cloud(&visible), Projection::Changed);
            assert!(!shell.state.store.docs.contains_key("doc-deleted"));
            assert!(shell.state.store.docs["doc-trashed"].meta.trashed);
            assert!(!shell.cloud.projected.docs.contains_key("doc-deleted"));
            assert!(shell.state.store.backlinks_for("doc-target").is_empty());

            // Remote restores doc-trashed from trash.
            {
                let guard = session.lock().unwrap();
                let mut dir = guard.directory().lock_directory();
                dir.db_mut().restore_page("doc-trashed").unwrap();
            }
            assert_eq!(shell.project_web_cloud(&[]), Projection::Changed);
            assert!(!shell.state.store.docs["doc-trashed"].meta.trashed);
            let backlinks = shell.state.store.backlinks_for("doc-target");
            assert_eq!(backlinks.len(), 1);
            assert_eq!(backlinks[0].id, "doc-trashed");
        });
    }

    #[test]
    fn steady_state_500_doc_reprojection_reuses_all_existing_page_sessions() {
        const DOC_COUNT: usize = 500;
        let mut db = WorkspaceDb::new(SPACE, USER_ID, client_id_from_seed(401));
        db.initialize_meta().unwrap();
        for i in 0..DOC_COUNT {
            let id = format!("doc-{i:03}");
            let title = format!("Page {i:03}");
            db.create_page(PageIdSource::Explicit(&id), &title, NOW_MS + i as i64)
                .unwrap();
        }
        let mut session = WorkspaceSession::from_workspace_db(
            db,
            client_id_from_seed(401),
            HostKind::Web,
            ORIGIN,
            ORIGIN,
            NOW_MS,
        )
        .unwrap();
        session.register_loaded_doc(
            "doc-000",
            build_page_session("doc-000", "Page 000", "Kept steady body", None, 402),
        );

        with_cloud_shell(session, |shell, session| {
            assert_eq!(
                shell.project_web_cloud(&["doc-000".into()]),
                Projection::Changed
            );
            assert_eq!(shell.state.store.docs.len(), DOC_COUNT);
            let session_client_id = session.lock().unwrap().client_id();
            for (idx, (id, entry)) in shell.state.store.docs.iter_mut().enumerate() {
                if id != "doc-000" {
                    let unique_cid = client_id_from_seed(10_000 + idx as u64);
                    assert_ne!(unique_cid, session_client_id);
                    entry.replace_session(PageDocSession::new(id, unique_cid).unwrap());
                }
            }
            let original_client_ids: BTreeMap<String, u64> = shell
                .state
                .store
                .docs
                .iter()
                .map(|(id, entry)| (id.clone(), entry.client_id()))
                .collect();

            // Mutate metadata on one document and verify zero existing sessions are rebuilt.
            {
                let guard = session.lock().unwrap();
                let mut dir = guard.directory().lock_directory();
                let db = dir.db_mut();
                db.rename_page("doc-000", "Renamed Page 000").unwrap();
                db.place_favorite(
                    &FavoriteRef::new(FavoriteKind::Doc, "doc-250"),
                    FavoritePosition::First,
                )
                .unwrap();
            }
            assert_eq!(shell.project_web_cloud(&[]), Projection::Changed);
            assert_eq!(shell.project_web_cloud(&[]), Projection::Unchanged);
            assert_eq!(shell.state.store.docs.len(), DOC_COUNT);
            assert_eq!(
                shell.state.store.docs["doc-000"].meta.title,
                "Renamed Page 000"
            );
            assert_eq!(
                shell.state.store.docs["doc-000"].hydration,
                DocHydrationState::Hydrated
            );
            assert_eq!(
                paragraph_texts(&shell.state.store.docs["doc-000"]),
                vec!["Kept steady body"]
            );
            assert!(shell.state.store.docs["doc-250"].meta.is_favorite);
            for (id, expected_client_id) in &original_client_ids {
                assert_eq!(
                    shell.state.store.docs[id].client_id(),
                    *expected_client_id,
                    "existing PageDocSession for {id} was rebuilt"
                );
            }

            // Adding one remote document allocates only that new entry while reusing all 500 others.
            {
                let guard = session.lock().unwrap();
                let mut dir = guard.directory().lock_directory();
                dir.db_mut()
                    .create_page(
                        PageIdSource::Explicit("doc-500"),
                        "Added Page 500",
                        NOW_MS + 999,
                    )
                    .unwrap();
            }
            assert_eq!(shell.project_web_cloud(&[]), Projection::Changed);
            assert_eq!(shell.state.store.docs.len(), DOC_COUNT + 1);
            assert_eq!(
                shell.state.store.docs["doc-500"].meta.title,
                "Added Page 500"
            );
            for (id, expected_client_id) in &original_client_ids {
                assert_eq!(shell.state.store.docs[id].client_id(), *expected_client_id);
            }
        });
    }

    /// A shell signed in to `lin` with workspace `ws-1` bound, ticked by a pump of its own.
    fn pumped_shell() -> (crate::cloud::account_ops::tests::Harness, SyncWake) {
        use crate::cloud::account_ops::tests::{Fake, Harness, Ports, cookie_record, scope};
        let fake = Fake::default();
        *fake.credentials.borrow_mut() = Some(cookie_record("lin", false));
        *fake.cookie.borrow_mut() = Some(scope());
        *fake.catalog.borrow_mut() = vec![affine_client::remote::RemoteWorkspace {
            id: "ws-1".into(),
            name: "Team".into(),
            read_only: false,
        }];
        let fake = Rc::new(fake);
        let harness = Harness::web_with_cloud(fake.clone(), |cloud| cloud);
        harness.platform.run_until_parked();
        harness.shell(|view, cx| {
            view.select_cloud_workspace(scope(), "ws-1".into(), "Team".into(), cx);
        });
        harness.platform.run_until_parked();
        let wake = SyncWake::default();
        let pump = Box::new(Ports(fake));
        harness.shell(|view, cx| view.start_cloud_replica_clock(pump, wake.clone(), || 0, cx));
        harness.platform.run_until_parked();
        (harness, wake)
    }

    #[test]
    fn a_wake_ticks_the_replicas_at_once_while_a_control_request_hangs_and_only_an_active_account_sends()
     {
        use crate::cloud::account_ops::tests::scope;
        let (harness, wake) = pumped_shell();
        let ticks = || harness.fake.ticks.borrow().clone();
        // A catalog read that never answers holds the cloud runtime.
        harness.fake.catalog_held.borrow_mut().0 = true;
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.platform.run_until_parked();
        assert!(harness.shell(|view, _| view.cloud_runtime.is_none()));

        // The maintenance clock stays still: only the wakes tick.
        let mut seen = ticks().len();
        for (case, access, workspace_access, sends) in [
            ("active", AccountAccess::Active, None, true),
            ("signed out", AccountAccess::SignedOut, None, false),
            ("expired", AccountAccess::ReauthRequired, None, false),
            ("vault locked", AccountAccess::VaultLocked, None, false),
            (
                "sealed workspace",
                AccountAccess::Active,
                Some(AccountAccess::Sealed),
                false,
            ),
            ("active again", AccountAccess::Active, None, true),
        ] {
            harness.shell(|view, _| {
                view.cloud.access.insert(scope(), access);
                match workspace_access {
                    Some(sealed) => {
                        view.cloud
                            .workspace_access
                            .insert((scope(), "ws-1".into()), sealed);
                    }
                    None => {
                        view.cloud.workspace_access.clear();
                    }
                }
            });
            wake.wake();
            harness.platform.run_until_parked();
            let after = ticks();
            assert_eq!(after.len(), seen + 1, "{case}: one tick for the wake");
            assert_eq!(after.last(), Some(&sends), "{case}");
            seen = after.len();
            // The next wake waits one frame, not the maintenance tick.
            harness.platform.advance_clock(WAKE_SPACING);
            harness.platform.run_until_parked();
            assert_eq!(ticks().len(), seen, "{case}: a frame starts no tick");
        }
        // An account that this shell does not know sends nothing.
        harness.shell(|view, _| view.cloud.access.remove(&scope()));
        wake.wake();
        harness.platform.run_until_parked();
        assert_eq!(ticks().last(), Some(&false), "unknown account");
        assert!(
            harness.shell(|view, _| view.cloud_runtime.is_none()),
            "the read still hangs"
        );
    }

    #[test]
    fn a_synced_writer_wakes_the_replica_clock_with_each_edit_and_write_and_never_with_a_read() {
        mod memory_peer {
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../client/tests/support/document_peer.rs"
            ));
        }
        // (case, whether the session syncs with a peer, whether it wakes)
        for (case, synced, wakes) in [
            ("local session", false, false),
            ("synced session", true, true),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09");
            let space = state.store.active_workspace().id.clone();
            let doc = (state.store.docs.keys().next().cloned()).expect("a showcase document");
            let mut db = WorkspaceDb::new(&space, USER_ID, client_id_from_seed(501));
            db.initialize_meta().unwrap();
            let mut session = WorkspaceSession::from_workspace_db(
                db,
                client_id_from_seed(501),
                HostKind::Web,
                ORIGIN,
                ORIGIN,
                NOW_MS,
            )
            .unwrap();
            if synced {
                session
                    .bind_document_peer(Box::new(memory_peer::MemoryDocumentPeer::default()))
                    .unwrap();
            }
            let wake = SyncWake::default();
            let mut waiter = wake.waiter();
            // The clock starts before the writer binds: the writer takes the wake at once.
            state.store.set_replica_wake(wake);
            state
                .store
                .bind_writer(crate::doc_store::SessionWriter::new(
                    space.clone(),
                    Arc::new(Mutex::new(session)),
                    Default::default(),
                    NOW_MS,
                ));
            state.store.enqueue_doc_update(&doc, vec![0, 0]);
            assert_eq!(waiter.take(), wakes, "{case}: a queued edit");
            // The next session call merges the queued edit, which is a write.
            let merged = state
                .store
                .with_session(NOW_MS, |session| Ok(session.client_id()));
            assert!(matches!(merged, Some(Ok(_))), "{case}");
            assert_eq!(waiter.take(), wakes, "{case}: the merge of the queue");
            let read = state
                .store
                .with_session(NOW_MS, |session| Ok(session.client_id()));
            assert!(matches!(read, Some(Ok(_))), "{case}");
            assert!(!waiter.take(), "{case}: a read woke the clock");
            let wrote = state.store.with_session(NOW_MS, |session| {
                let (_, updates) = session.create_document(
                    "Woken",
                    affine_client::EditorDocMode::Page,
                    None,
                    NOW_MS,
                )?;
                session.enqueue_pending_persist_updates(updates);
                Ok(())
            });
            assert!(matches!(wrote, Some(Ok(()))), "{case}");
            assert_eq!(waiter.take(), wakes, "{case}: a write");
        }
    }
}
