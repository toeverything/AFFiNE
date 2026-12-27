//! Loads of stored pages of the connected workspace.
//!
//! A page switch asks for its page and returns at once. The read-only connection of the database
//! answers first, so the page shows while a sync tick holds the session. The session loads the
//! same page on the store runtime after that, and the shell projects it when the lock is free.

use std::{
    collections::{BTreeSet, HashMap},
    future::pending,
    sync::{Arc, Mutex, PoisonError, Weak},
    time::Duration,
};

use affine_client::{
    ClientError, ClientResult, LiveDocLease, LiveDocReader, StoredDocRead, WorkspaceSession,
    doc_sync::SyncWake,
};
use blocksuite_playground_doc::session::PageDocSession;
use ui::Context;

use crate::{
    MobileShellView, MobileWorkspaceBridge,
    connected_workspace::current_connection,
    shell_actions::try_workspace_bridge,
    state::{PageLoad, StoredPage},
    workspace_bridge::blocks_from_snapshot,
};

/// Wait before the shell tries a held session lock again to project a loaded page.
const PROJECT_RETRY: Duration = Duration::from_millis(16);

/// Answers of the store runtime: the page, its request, and its content when it can show.
type Answers = Arc<Mutex<Vec<(String, u64, Option<StoredPage>)>>>;

type FollowUp = Box<dyn FnOnce(&mut MobileShellView, f64)>;

/// A page that loads now.
struct WaitingPage {
    request: u64,
    /// Something else than the visit of the page asked for it too.
    is_background: bool,
}

/// A user command that needs a page in the session. It belongs to the visit of the route that
/// it came from.
struct PageCommand {
    visit: (u64, u64),
    doc_id: String,
    run: FollowUp,
}

/// The page loads of one connection. They end with it.
pub(crate) struct PageLoads {
    lease: Option<LiveDocLease>,
    answers: Answers,
    wake: SyncWake,
    waiting: HashMap<String, WaitingPage>,
    next_request: u64,
    /// The page of the route that the last call of `show_connected_page` saw.
    shown: Option<String>,
    /// The commands that wait for their pages, in the order of the user.
    commands: Vec<PageCommand>,
    /// The page of the command that runs now.
    running: Option<String>,
    _task: ui::Task<()>,
}

impl PageLoads {
    pub(crate) fn new(
        session: &WorkspaceSession,
        identity: Weak<()>,
        cx: &mut Context<MobileShellView>,
    ) -> Self {
        let wake = SyncWake::default();
        let mut waiter = wake.waiter();
        Self {
            lease: session.live_doc_reader().map(LiveDocReader::lease),
            answers: Answers::default(),
            wake,
            waiting: HashMap::new(),
            next_request: 0,
            shown: None,
            commands: Vec::new(),
            running: None,
            _task: cx.spawn(async move |view, cx| {
                loop {
                    waiter.wait_or(pending()).await;
                    let taken = view.update(cx, |shell, cx| shell.take_page_answers(&identity, cx));
                    if taken.is_err() {
                        break;
                    }
                }
            }),
        }
    }

    /// Ask for `doc_id`. The answer of an earlier request of the page counts no more.
    fn request(&mut self, doc_id: &str, read: bool, is_background: bool) {
        self.next_request += 1;
        let request = self.next_request;
        self.waiting.insert(
            doc_id.to_owned(),
            WaitingPage {
                request,
                is_background,
            },
        );
        let (answers, wake, id) = (self.answers.clone(), self.wake.clone(), doc_id.to_owned());
        let answer = move |page| {
            answers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((id, request, page));
            wake.wake();
        };
        match &self.lease {
            Some(lease) if read => {
                let id = doc_id.to_owned();
                lease.read(doc_id.to_owned(), move |read| {
                    answer(stored_page(&id, read));
                });
            }
            _ => answer(None),
        }
    }

    fn is_waiting_for(&self, doc_id: &str, request: u64) -> bool {
        (self.waiting.get(doc_id)).is_some_and(|waiting| waiting.request == request)
    }
}

/// Decode a stored page that has a page root. The session load tells what is wrong with others.
fn stored_page(doc_id: &str, read: StoredDocRead) -> Option<StoredPage> {
    let StoredDocRead::Found(update) = read else {
        return None;
    };
    let mut page = PageDocSession::new(doc_id, 1).ok()?;
    page.apply_remote_update_v1(&update).ok()?;
    let snapshot = page.read_page_snapshot().ok()?;
    snapshot.root.as_ref()?;
    Some(StoredPage {
        state_vector: page.encode_state_vector_v1().ok()?,
        blocks: blocks_from_snapshot(&snapshot, &|_| None),
        update,
    })
}

impl MobileShellView {
    /// Ask for the content of the page that the shell shows. Hosts and frames can call it again
    /// at no cost: a page loads once for each visit. Returns `true` when the session held the
    /// page and its content shows now.
    pub(crate) fn show_connected_page(&mut self) -> bool {
        self.settle_page_commands();
        let shown = self.state.page_doc_id().map(str::to_owned);
        let Some(connection) = self
            .connection
            .as_mut()
            .filter(|c| c.is_workspace(self.state.active_workspace()))
        else {
            return false;
        };
        let pages = &mut connection.pages;
        let changed = pages.shown != shown;
        let ws = self.state.active_workspace_mut();
        if changed {
            let left = std::mem::replace(&mut pages.shown, shown.clone());
            if let Some(left) = left {
                ws.set_page_load(&left, None);
                if ws.is_stored_page_unedited(&left) {
                    ws.release_page(&left);
                }
                // A read of this visit can miss a later write. An edited page still needs its
                // load, because the session takes the edit after it.
                if ws.doc_crdt_revision(&left).is_none()
                    && let Some(waiting) = pages.waiting.remove(&left)
                    && waiting.is_background
                {
                    pages.request(&left, true, true);
                }
            }
            if let Some(shown) = &shown {
                ws.set_page_load(shown, None);
            }
            if connection.account.is_some() {
                connection.wake.wake();
            }
        }
        let Some(doc_id) = shown else {
            return false;
        };
        let cached = ws.doc_crdt_revision(&doc_id).is_some();
        if ws.doc(&doc_id).is_none()
            || (pages.waiting.contains_key(&doc_id) && (cached || !changed))
            || (!changed && (cached || ws.page_load(&doc_id).is_some()))
        {
            return false;
        }
        if let Some(shared) = &self.workspace_bridge
            && let Ok(mut bridge) = try_workspace_bridge(shared)
            && bridge.session().is_doc_loaded(&doc_id)
        {
            bridge.cache_doc_bytes(&mut self.state, &doc_id);
            let ws = self.state.active_workspace();
            return !cached && ws.doc_crdt_revision(&doc_id).is_some();
        }
        let is_background = (pages.waiting.get(&doc_id)).is_some_and(|page| page.is_background);
        pages.request(&doc_id, !cached, is_background);
        false
    }

    /// Load `doc_id` in the background, unless it loads already or its last load failed.
    pub(crate) fn request_connected_page(&mut self, doc_id: &str) {
        let ws = self.state.active_workspace();
        let Some(connection) = self.connection.as_mut().filter(|c| c.is_workspace(ws)) else {
            return;
        };
        if ws.doc(doc_id).is_none() || ws.page_load(doc_id).is_some() {
            return;
        }
        let pages = &mut connection.pages;
        if let Some(waiting) = pages.waiting.get_mut(doc_id) {
            waiting.is_background = true;
        } else {
            pages.request(doc_id, ws.doc_crdt_revision(doc_id).is_none(), true);
        }
    }

    /// Whether the session holds `doc_id` and is free for a user command on it.
    pub(crate) fn is_connected_page_ready(&self, doc_id: &str) -> bool {
        self.workspace_bridge.as_ref().is_some_and(|shared| {
            try_workspace_bridge(shared).is_ok_and(|bridge| bridge.session().is_doc_loaded(doc_id))
        })
    }

    /// Whether a load, an unsettled stored content, or an earlier command of `doc_id` waits. A new
    /// write must then wait for its turn too, or an older one could replace it.
    pub(crate) fn has_pending_page(&self, doc_id: &str) -> bool {
        let ws = self.state.active_workspace();
        (self.connection.as_ref().filter(|c| c.is_workspace(ws))).is_some_and(|connection| {
            let pages = &connection.pages;
            ws.stored_page_base(doc_id).is_some()
                || pages.waiting.contains_key(doc_id)
                || pages
                    .commands
                    .iter()
                    .any(|command| command.doc_id == doc_id)
        })
    }

    /// Load `doc_id` and then run a user command that needs it. The command runs once, after the
    /// page loaded. It waits while the server sends the page. A failed load or another route
    /// cancels it, also when the shell shows the same route again later. Returns whether the
    /// command waits.
    pub(crate) fn after_connected_page(
        &mut self,
        doc_id: &str,
        run: impl FnOnce(&mut MobileShellView, f64) + 'static,
    ) -> bool {
        self.state
            .active_workspace_mut()
            .set_page_load(doc_id, None);
        self.request_connected_page(doc_id);
        let visit = self.state.visit();
        let Some(pages) = (self.connection.as_mut())
            .map(|connection| &mut connection.pages)
            .filter(|pages| pages.waiting.contains_key(doc_id))
        else {
            return false;
        };
        pages.commands.push(PageCommand {
            visit,
            doc_id: doc_id.to_owned(),
            run: Box::new(run),
        });
        self.settle_page_commands();
        true
    }

    /// Cancel the commands whose route the shell left or whose page cannot load, and keep the
    /// pages of the others and the shown page in memory.
    fn settle_page_commands(&mut self) {
        let Some(connection) = &mut self.connection else {
            return;
        };
        let is_current = connection.is_workspace(self.state.active_workspace());
        let pages = &mut connection.pages;
        let visit = self.state.visit();
        let shown = self.state.page_doc_id().map(str::to_owned);
        let ws = self.state.active_workspace();
        pages.commands.retain(|command| {
            is_current
                && command.visit == visit
                && !matches!(
                    ws.page_load(&command.doc_id),
                    Some(PageLoad::Missing | PageLoad::Failed)
                )
        });
        if is_current {
            let targets = pages.commands.iter().map(|command| &command.doc_id);
            let needed = targets
                .chain(&pages.running)
                .cloned()
                .chain(shown)
                .collect();
            self.state.active_workspace_mut().set_needed_pages(needed);
        }
    }

    /// Run the commands whose pages the session projected, each once. Returns whether one ran.
    pub(crate) fn run_page_commands(&mut self, cx: &mut Context<Self>) -> bool {
        let mut ran = false;
        loop {
            self.settle_page_commands();
            let ws = self.state.active_workspace();
            let Some(pages) = self.connection.as_mut().map(|c| &mut c.pages) else {
                return ran;
            };
            let Some(ready) = pages.commands.iter().position(|command| {
                let id = command.doc_id.as_str();
                !pages.waiting.contains_key(id)
                    && ws.doc_crdt_revision(id).is_some()
                    && ws.stored_page_base(id).is_none()
            }) else {
                return ran;
            };
            let command = pages.commands.remove(ready);
            pages.running = Some(command.doc_id);
            let now = self.now_ms(cx);
            (command.run)(self, now);
            if let Some(connection) = &mut self.connection {
                connection.pages.running = None;
            }
            ran = true;
        }
    }

    /// Show the pages that the store answered and load each of them into the session.
    fn take_page_answers(&mut self, identity: &Weak<()>, cx: &mut Context<Self>) {
        let shown_page = self.visible_blob_page().map(str::to_owned);
        let current = current_connection(self, identity).is_some();
        let Some(connection) = &mut self.connection else {
            return;
        };
        let pages = &mut connection.pages;
        let answers =
            std::mem::take(&mut *pages.answers.lock().unwrap_or_else(PoisonError::into_inner));
        if !current {
            // The shell shows another workspace. A page that shows again asks again.
            pages.waiting.clear();
            pages.commands.clear();
            return;
        }
        for (doc_id, request, page) in answers {
            let Some(connection) = &self.connection else {
                return;
            };
            if !connection.pages.is_waiting_for(&doc_id, request) {
                continue;
            }
            if let Some(page) = page
                && self
                    .state
                    .active_workspace_mut()
                    .show_stored_page(&doc_id, page)
            {
                if shown_page.as_deref() == Some(doc_id.as_str())
                    && let Some(wake) = &connection.blob_wake
                {
                    wake.wake();
                }
                cx.notify();
            }
            self.load_page_into_session(doc_id, request, identity.clone(), cx);
        }
    }

    fn load_page_into_session(
        &self,
        doc_id: String,
        request: u64,
        identity: Weak<()>,
        cx: &mut Context<Self>,
    ) {
        let (Some(connection), Some(shared)) = (&self.connection, &self.workspace_bridge) else {
            return;
        };
        let (host, bridge) = (connection.host.clone(), Arc::clone(shared));
        let (work, now_ms) = (connection.work.clone(), (connection.now_ms)());
        let clock = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            let id = doc_id.clone();
            let loaded = host
                .run_local(bridge, move |bridge, runtime, store| {
                    let _work = work;
                    runtime
                        .block_on(store.open_or_hydrate_document(bridge.session_mut(), &id, now_ms))
                        .map(|_| ())
                })
                .await;
            while let Ok(false) = view.update(cx, |shell, cx| {
                shell.finish_page_load(&identity, &doc_id, request, &loaded, cx)
            }) {
                clock.timer(PROJECT_RETRY).await;
            }
        })
        .detach();
    }

    /// Project a page that the session loaded. Returns `false` while the session is locked.
    fn finish_page_load(
        &mut self,
        identity: &Weak<()>,
        doc_id: &str,
        request: u64,
        loaded: &ClientResult<()>,
        cx: &mut Context<Self>,
    ) -> bool {
        // A switch that waited for this load can go on, whatever the shell shows now.
        cx.notify();
        let Some(connection) = (self.connection.as_mut())
            .filter(|c| c.is_same(identity) && c.pages.is_waiting_for(doc_id, request))
        else {
            return true;
        };
        let now_ms = (connection.now_ms)();
        let mut can_show = connection.is_workspace(self.state.active_workspace());
        if can_show && loaded.is_ok() {
            let Some(shared) = &self.workspace_bridge else {
                return true;
            };
            let Ok(mut bridge) = try_workspace_bridge(shared) else {
                return false;
            };
            bridge.sync_into_state(&mut self.state, now_ms);
            // The projection can find a revoked permission and select another workspace.
            can_show = bridge.can_project(&self.state);
        }
        connection.pages.waiting.remove(doc_id);
        if !can_show {
            // A page of a workspace that the shell shows again asks again.
            connection.pages.commands.clear();
            return true;
        }
        let load = match loaded {
            Ok(()) => None,
            Err(ClientError::DocumentLoading(_)) => Some(PageLoad::Loading),
            Err(ClientError::DocNotFound(_)) => Some(PageLoad::Missing),
            Err(_) => Some(PageLoad::Failed),
        };
        self.state
            .active_workspace_mut()
            .set_page_load(doc_id, load);
        // A tick that found this load in progress did nothing.
        if connection.account.is_some() {
            connection.wake.wake();
        }
        if self.state.page_doc_id() == Some(doc_id)
            && let Some(wake) = &connection.blob_wake
        {
            wake.wake();
        }
        self.run_page_commands(cx);
        true
    }

    /// Tell the session which page the shell shows and which pages the waiting commands need, so
    /// their sync goes first. The background sync waits while the app is in the background.
    pub(crate) fn follow_shown_page(&self, bridge: &mut MobileWorkspaceBridge, now_ms: i64) {
        let shown = self.state.page_doc_id();
        let ws = self.state.active_workspace();
        let session = bridge.session_mut();
        session.set_background_paused(!self.state.telemetry.foreground);
        if let Some(doc_id) = shown {
            session.touch_open_doc(doc_id);
        }
        let commands = ws.needed_pages().iter().map(String::as_str);
        let pages: Vec<_> = (shown.into_iter())
            .chain(commands.filter(|id| Some(*id) != shown))
            .filter_map(|id| Some((session.doc_address(id)?, ws.page_load(id))))
            .collect();
        let addresses: Vec<_> = pages.iter().map(|(address, _)| address.clone()).collect();
        session.set_catalog_foreground(&addresses);
        for (address, load) in &pages {
            if *load == Some(PageLoad::Loading) {
                session.request_foreground_doc(address, now_ms);
            }
        }
    }

    /// Load the pages without content that a flush wrote to the store. The server does not have
    /// the pages of `missing` either. Returns whether the shown page changed.
    pub(crate) fn retry_page_loads(
        &mut self,
        written: &BTreeSet<String>,
        missing: &[String],
    ) -> bool {
        for doc_id in written {
            let ws = self.state.active_workspace_mut();
            if matches!(
                ws.page_load(doc_id),
                Some(PageLoad::Loading | PageLoad::Missing)
            ) {
                ws.set_page_load(doc_id, None);
                self.request_connected_page(doc_id);
            }
        }
        let shown = self.state.page_doc_id().map(str::to_owned);
        let ws = self.state.active_workspace_mut();
        let mut changed = false;
        for doc_id in missing {
            if ws.page_load(doc_id) == Some(PageLoad::Loading) {
                ws.set_page_load(doc_id, Some(PageLoad::Missing));
                changed |= shown.as_ref() == Some(doc_id);
            }
        }
        changed
    }

    /// Load page `doc_id` of the connected workspace from SQLite into its session and show it,
    /// for a user command that needs the page at once. Returns `true` when the page was not in
    /// the session and now is. The call waits for a running sync tick, and fails while the shell
    /// shows another workspace. A page switch uses [`Self::show_connected_page`].
    pub fn hydrate_connected_doc(&mut self, doc_id: &str, now_ms: i64) -> ClientResult<bool> {
        let (Some(connection), Some(shared)) = (&self.connection, &self.workspace_bridge) else {
            return Err(ClientError::Store("no workspace is connected".into()));
        };
        // A page loads only into the session of the shown workspace.
        if !connection.is_workspace(self.state.active_workspace()) {
            return Err(ClientError::Store(
                "the connected workspace is not the shown one".into(),
            ));
        }
        let is_visible = self.visible_blob_page() == Some(doc_id);
        let mut bridge = shared.lock().unwrap_or_else(PoisonError::into_inner);
        let hydrated = !bridge.session().is_doc_loaded(doc_id);
        if hydrated {
            let session = bridge.session_mut();
            connection.host.save_local_with(|runtime, store| {
                runtime
                    .block_on(store.open_or_hydrate_document(session, doc_id, now_ms))
                    .map(|_| ())
            })?;
            bridge.sync_into_state(&mut self.state, now_ms);
        }
        drop(bridge);
        MobileWorkspaceBridge::prewarm_doc_off_lock(
            self.page_editor.blob_bridge.as_ref(),
            self.state.active_workspace_mut(),
            doc_id,
            is_visible,
        );
        if hydrated
            && is_visible
            && let Some(wake) = &connection.blob_wake
        {
            wake.wake();
        }
        Ok(hydrated)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, path::PathBuf, rc::Rc};

    use affine_client::{
        DEFAULT_MAX_OPEN_DOCS, HostKind, MemoryHostBridge, SqliteSyncHost, SqliteWorkspaceStore,
        remote::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteResult},
    };
    use affine_store::{
        DocAddress, PeerSyncEvent, PeerSyncState,
        workspace_db::{
            PendingDocUpdate,
            root_doc::{PageIdSource, WorkspaceRootDoc},
        },
    };
    use blocksuite_playground_doc::{
        read::{BlockContent, DatabaseCellValue},
        schema::{BlockSpec, ParagraphType},
    };
    use ui::{
        Application, ApplicationHandle, HeadlessPlatform, WindowHandle, WindowOptions, prelude::*,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{Locale, register_mobile_fonts, seed_showcase_state, show_session_workspace};

    const URL: &str = "https://app.affine.pro";
    const WS: &str = "ws-page-loads";
    const NOW: i64 = 5_000;

    /// A peer that sends nothing. A test sets its state.
    struct SilentPeer(Arc<Mutex<PeerSyncState>>);

    impl DocumentPeer for SilentPeer {
        fn state(&self) -> PeerSyncState {
            *self.0.lock().unwrap()
        }
        fn pending_pushes(&self) -> usize {
            0
        }
        fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn push(&mut self, _: PushUpdate, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn discard(&mut self, _: &DocAddress) {}
        fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            Vec::new()
        }
        fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            None
        }
    }

    /// Content of a page with one paragraph.
    fn page_update(id: &str, text: &str) -> Vec<u8> {
        let mut page = PageDocSession::new(id, 7).unwrap();
        for (block, spec, parent) in [
            ("page", BlockSpec::Page { title: id.into() }, None),
            ("note", BlockSpec::Note { xywh: None }, Some("page")),
            (
                "p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: text.into(),
                },
                Some("note"),
            ),
        ] {
            page.add_block(block, spec, parent, None, 1).unwrap();
        }
        page.encode_update_v1().unwrap()
    }

    /// A shell on a stored workspace.
    struct Shell {
        dir: PathBuf,
        server: &'static str,
        peer: Arc<Mutex<PeerSyncState>>,
        platform: Rc<HeadlessPlatform>,
        app: ApplicationHandle,
        window: WindowHandle<MobileShellView>,
        reader: LiveDocReader,
        store: Arc<SqliteWorkspaceStore>,
        runtime: tokio::runtime::Runtime,
    }

    impl Shell {
        /// Store the root with every page of `pages` and the content of those that have one.
        fn open(name: &str, is_cloud: bool, pages: &[(String, Option<Vec<u8>>)]) -> Self {
            let dir = std::env::temp_dir().join(format!("mobile-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let server = if is_cloud { "affine-cloud" } else { "" };
            let mut root = WorkspaceRootDoc::new(WS, 5);
            root.initialize_meta().unwrap();
            for (id, _) in pages {
                root.create_page(PageIdSource::Explicit(id), id, 1_000)
                    .unwrap();
            }
            let mut updates = vec![PendingDocUpdate {
                doc_id: WS.to_owned(),
                update: root.encode_update_v1().unwrap(),
            }];
            updates.extend(pages.iter().filter_map(|(id, update)| {
                Some(PendingDocUpdate {
                    doc_id: id.clone(),
                    update: update.clone()?,
                })
            }));
            let (store, mut session) = runtime.block_on(async {
                let peer = if is_cloud { server } else { "local" };
                let store = SqliteWorkspaceStore::open(&dir, "workspace", peer, WS)
                    .await
                    .unwrap();
                store
                    .storage()
                    .push_updates_batch(&updates, None, 1_000)
                    .await
                    .unwrap();
                let session = store
                    .load_workspace_session("u-1", 21, HostKind::Native, server, URL, NOW)
                    .await
                    .unwrap();
                (Arc::new(store), session)
            });
            let peer = Arc::new(Mutex::new(PeerSyncState::Offline));
            if is_cloud {
                let peer = Box::new(SilentPeer(peer.clone()));
                session.bind_document_peer(peer).unwrap();
            }
            let reader =
                LiveDocReader::new(store.storage().path(), 1_000, runtime.handle().clone());
            session.set_live_doc_reader(reader.clone());
            let host = SqliteSyncHost::new(
                store.clone(),
                Arc::new(Mutex::new(MemoryHostBridge::new(HostKind::Native, name))),
                URL.into(),
                runtime.handle().clone(),
            );
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-20");
            show_session_workspace(&mut state, &session);
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let window = Rc::new(RefCell::new(None));
            let slot = window.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                register_mobile_fonts(cx).unwrap();
                let opened = cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(state, cx);
                        let bridge = MobileWorkspaceBridge::new(session);
                        shell
                            .connect_workspace(bridge, host, NOW, |_| {}, cx)
                            .unwrap();
                        shell
                    })
                });
                *slot.borrow_mut() = Some(opened.unwrap());
            });
            let window = window.borrow_mut().take().unwrap();
            Self {
                dir,
                server,
                peer,
                platform,
                app,
                window,
                reader,
                store,
                runtime,
            }
        }

        fn update<T>(
            &self,
            run: impl FnOnce(&mut MobileShellView, &mut Context<MobileShellView>) -> T,
        ) -> T {
            self.app
                .update(|cx| self.window.update(cx, |shell, _, cx| run(shell, cx)))
                .unwrap()
        }

        fn frame(&self) {
            self.update(|_, cx| cx.notify());
            self.platform.windows()[0].request_frame();
            self.platform.run_until_parked();
        }

        fn show(&self, id: &str) {
            self.update(|shell, _| shell.state.open_document(id, 1_000.0));
            self.frame();
        }

        /// Run the store runtime and the shell until `check` holds. The bound only ends a test
        /// that fails.
        fn wait_for(&self, what: &str, check: impl Fn(&Self) -> bool) {
            let done = self.runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    while !check(self) {
                        self.platform.advance_clock(Duration::from_millis(1));
                        self.frame();
                        tokio::task::yield_now().await;
                    }
                })
                .await
            });
            assert!(done.is_ok(), "{what}");
        }

        fn is_settled(&self) -> bool {
            self.update(|shell, _| {
                let pages = &shell.connection.as_ref().unwrap().pages;
                pages.waiting.is_empty()
            })
        }

        fn session_lock(&self) -> Arc<Mutex<MobileWorkspaceBridge>> {
            self.update(|shell, _| shell.workspace_bridge.clone().unwrap())
        }

        /// The page and the paragraph that the mounted editor shows.
        fn shown_text(&self) -> Option<(String, String)> {
            self.update(|shell, cx| {
                let editor = shell.page_editor()?.read(cx);
                let snapshot = editor.page_snapshot()?;
                match &snapshot.block("p")?.content {
                    BlockContent::Paragraph { text, .. } => {
                        Some((editor.active_page_id()?.to_owned(), text.plain.clone()))
                    }
                    _ => None,
                }
            })
        }

        fn shows(&self, id: &str, text: &str) -> bool {
            self.shown_text() == Some((id.to_owned(), text.to_owned()))
        }

        fn type_text(&self, id: &str, text: &str) {
            self.update(|shell, cx| {
                let editor = shell.page_editor().unwrap().clone();
                editor.update(cx, |editor, cx| {
                    editor.edit_document(cx, |document| {
                        let page = document.workspace.page_mut(id).unwrap();
                        page.insert_text("p", "prop:text", 0, text, 2_000).unwrap();
                    });
                });
            });
            self.platform.run_until_parked();
        }

        /// Ask for a command on the page `id` that logs `name`.
        fn command(&self, id: &str, name: &'static str, log: &Log) {
            let (log, target) = (log.clone(), id.to_owned());
            self.update(|shell, _| {
                shell.after_connected_page(id, move |shell, _| {
                    let bridge = shell.workspace_bridge.as_ref().unwrap();
                    let bridge = bridge.lock().unwrap();
                    assert!(bridge.session().is_doc_loaded(&target), "{name}");
                    log.borrow_mut().push(name);
                });
            });
        }

        /// Store `update` of page `id` as another writer does.
        fn store_update(&self, id: &str, update: Vec<u8>) {
            let update = PendingDocUpdate {
                doc_id: id.to_owned(),
                update,
            };
            let storage = self.store.storage();
            self.runtime
                .block_on(storage.push_updates_batch(&[update], None, 2_000))
                .unwrap();
        }

        fn flush(&self) -> usize {
            self.update(|shell, _| shell.flush_connected_workspace(NOW + 60_000).unwrap())
        }

        /// The paragraph of page `id` in the database.
        fn stored_text(&self, id: &str) -> String {
            let record = self
                .runtime
                .block_on(self.store.storage().get_doc_readonly(id))
                .unwrap()
                .unwrap();
            let mut page = PageDocSession::new(id, 8).unwrap();
            page.apply_remote_update_v1(&record.bin).unwrap();
            match &page
                .read_page_snapshot()
                .unwrap()
                .block("p")
                .unwrap()
                .content
            {
                BlockContent::Paragraph { text, .. } => text.plain.clone(),
                other => panic!("not a paragraph: {other:?}"),
            }
        }

        fn close(self) {
            drop((self.window, self.app));
            self.runtime.block_on(async {
                self.reader.close().await;
                self.store.close().await;
            });
            std::fs::remove_dir_all(self.dir).unwrap();
        }
    }

    type Log = Rc<RefCell<Vec<&'static str>>>;

    fn stored(ids: &[&str]) -> Vec<(String, Option<Vec<u8>>)> {
        ids.iter()
            .map(|id| {
                (
                    (*id).to_owned(),
                    Some(page_update(id, &format!("text {id}"))),
                )
            })
            .collect()
    }

    #[test]
    fn stored_page_shows_under_a_held_session_lock_and_its_edit_reaches_the_store_once() {
        for is_cloud in [false, true] {
            let shell = Shell::open("held-lock", is_cloud, &stored(&["a", "b"]));
            let lock = shell.session_lock();
            let held = lock.lock().unwrap();
            shell.show("a");
            shell.wait_for("the stored page shows", |shell| shell.shows("a", "text a"));
            shell.type_text("a", "new ");
            shell.show("b");
            shell.wait_for("the next page shows", |shell| shell.shows("b", "text b"));
            assert!(!shell.is_settled(), "the session waits for its lock");
            drop(held);
            shell.wait_for("the session loads both pages", Shell::is_settled);
            shell.flush();
            assert_eq!(shell.stored_text("a"), "new text a", "{}", shell.server);
            assert_eq!(shell.stored_text("b"), "text b");
            shell.show("a");
            shell.wait_for("the edited page shows", |shell| {
                shell.shows("a", "new text a")
            });
            shell.close();
        }
    }

    #[test]
    fn late_answers_of_a_left_page_keep_the_editor_of_the_shown_page() {
        let shell = Shell::open("late-answer", false, &stored(&["a", "b"]));
        let lock = shell.session_lock();
        let held = lock.lock().unwrap();
        for id in ["a", "b", "a"] {
            shell.show(id);
        }
        shell.wait_for("the shown page shows", |shell| shell.shows("a", "text a"));
        shell.type_text("a", "kept ");
        drop(held);
        shell.wait_for("every load ends", |shell| {
            assert_ne!(
                shell.shown_text().map(|(id, _)| id).as_deref(),
                Some("b"),
                "a late answer changed the shown page"
            );
            shell.is_settled()
        });
        shell.frame();
        assert!(shell.shows("a", "kept text a"));
        shell.close();
    }

    #[test]
    fn page_without_valid_content_shows_its_state_and_takes_no_write() {
        let rootless = {
            let mut page = PageDocSession::new("rootless", 9).unwrap();
            page.apply_remote_update_v1(&page_update("other", "x"))
                .unwrap();
            let before = page.encode_state_vector_v1().unwrap();
            page.insert_text("p", "prop:text", 0, "y", 2).unwrap();
            page.encode_diff_v1(&before).unwrap()
        };
        for (name, is_cloud, content, expected) in [
            ("local-absent", false, None, PageLoad::Missing),
            ("absent", true, None, PageLoad::Loading),
            ("empty-frame", true, Some(vec![0, 0]), PageLoad::Loading),
            ("rootless", true, Some(rootless), PageLoad::Loading),
            ("damaged", true, Some(vec![255; 9]), PageLoad::Failed),
        ] {
            let mut pages = stored(&["a"]);
            pages.push(("x".to_owned(), content));
            let shell = Shell::open(name, is_cloud, &pages);
            shell.show("a");
            shell.wait_for("the first page shows", |shell| shell.shows("a", "text a"));
            shell.wait_for("the first page loads", Shell::is_settled);
            shell.flush();
            shell.show("x");
            assert_eq!(
                shell.shown_text(),
                None,
                "{name}: no editor of the last page"
            );
            shell.wait_for("the load ends", Shell::is_settled);
            for _ in 0..3 {
                shell.frame();
            }
            shell.update(|shell, _| {
                let ws = shell.state.active_workspace();
                assert_eq!(ws.page_load("x"), Some(expected), "{name}");
                assert!(shell.page_editor().is_none(), "{name}");
                assert!(!ws.doc_crdt_updates().contains_key("x"), "{name}");
            });
            shell.show("a");
            assert_eq!(shell.flush(), 0, "{name}: a visit writes nothing");
            shell.close();
        }
    }

    #[test]
    fn commands_on_cold_pages_run_once_each_and_only_in_the_visit_that_asked() {
        type Leave = fn(&Shell);
        let stay: Leave = |_| {};
        let cases: [(&str, Option<&str>, &str, Leave, &[&str]); 6] = [
            ("home", None, "b", stay, &["first", "second"]),
            ("page", Some("a"), "b", stay, &["first", "second"]),
            ("absent", None, "absent", stay, &[]),
            ("left", None, "b", |shell| shell.show("a"), &[]),
            (
                "page-return",
                Some("a"),
                "b",
                |shell| {
                    // The two changes come without a frame between them.
                    shell.update(|shell, _| {
                        shell.state.open_document("c", 1_000.0);
                        shell.state.open_document("a", 1_000.0);
                    });
                    shell.frame();
                },
                &[],
            ),
            (
                "home-return",
                None,
                "b",
                |shell| {
                    shell.show("c");
                    shell.update(|shell, _| {
                        crate::state::MobileBackCoordinator::handle_back(&mut shell.state, 2_000.0);
                        assert_eq!(shell.state.route, crate::state::MobileRoute::Home);
                    });
                    shell.frame();
                },
                &[],
            ),
        ];
        for (name, from, target, leave, expected) in cases {
            let mut pages = stored(&["a", "b", "c"]);
            pages.push(("absent".to_owned(), None));
            let shell = Shell::open(&format!("command-{name}"), false, &pages);
            shell.frame();
            if let Some(from) = from {
                shell.show(from);
                shell.wait_for("the first page loads", Shell::is_settled);
            }
            let lock = shell.session_lock();
            let held = lock.lock().unwrap();
            let log = Log::default();
            shell.command(target, "first", &log);
            shell.command(target, "second", &log);
            leave(&shell);
            assert!(log.borrow().is_empty(), "{name}: a cold page runs nothing");
            drop(held);
            shell.wait_for("the load ends", Shell::is_settled);
            shell.frame();
            assert_eq!(*log.borrow(), expected, "{name}");
            shell.update(|shell, _| {
                let pages = &shell.connection.as_ref().unwrap().pages;
                assert!(pages.commands.is_empty(), "{name}");
                let needed = shell.state.active_workspace().needed_pages();
                assert!(!needed.contains(target), "{name}");
            });
            shell.close();
        }
    }

    #[test]
    fn writes_of_one_cell_reach_a_loading_page_in_the_order_of_the_user() {
        let database = {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-20");
            crate::seed_showcase_database_backlink(&mut state, "b", "a").unwrap();
            state.active_workspace().doc_crdt_updates()["b"].clone()
        };
        // The sheet shows `40` and a checked box until the page loads.
        let (progress, done) = ("col-progress", "col-done");
        for (name, column, writes, leaves, expected) in [
            (
                "newer",
                progress,
                [20, 80],
                false,
                DatabaseCellValue::Integer(80),
            ),
            (
                "back",
                progress,
                [20, 40],
                false,
                DatabaseCellValue::Integer(40),
            ),
            (
                "left",
                progress,
                [20, 80],
                true,
                DatabaseCellValue::Integer(40),
            ),
            (
                "two-taps",
                done,
                [0, 0],
                false,
                DatabaseCellValue::Bool(true),
            ),
        ] {
            let mut pages = stored(&["a", "c"]);
            pages.push(("b".to_owned(), Some(database.clone())));
            let shell = Shell::open(&format!("cell-{name}"), false, &pages);
            shell.show("a");
            shell.wait_for("the first page loads", Shell::is_settled);
            shell.update(|shell, _| {
                (shell.state).open_sheet(crate::state::MobileSheet::DocInfo, 1_000.0);
            });
            let row = |shell: &Shell| {
                shell.update(|shell, _| {
                    let info = shell.state.page_session.doc_info.as_ref()?;
                    info.database_rows.first().cloned()
                })
            };
            shell.wait_for("the row shows", |shell| row(shell).is_some());
            let row = row(&shell).unwrap();
            let lock = shell.session_lock();
            let held = lock.lock().unwrap();
            let write = |percent| {
                shell.update(|shell, _| {
                    if column == done {
                        shell.tap_database_cell_action(0, column, 1_000.0)
                    } else {
                        shell.set_database_progress_action(0, column, percent, 1_000.0)
                    }
                })
            };
            assert!(write(writes[0]), "{name}");
            shell.wait_for("the store answers before the session", |shell| {
                shell.update(|shell, _| {
                    let ws = shell.state.active_workspace();
                    ws.stored_page_base("b").is_some()
                })
            });
            assert!(write(writes[1]), "{name}");
            if leaves {
                shell.show("c");
            }
            drop(held);
            shell.wait_for("every load ends", Shell::is_settled);
            shell.flush();
            shell.update(|shell, _| {
                let pages = &shell.connection.as_ref().unwrap().pages;
                assert!(pages.commands.is_empty(), "{name}");
            });
            let record = shell
                .runtime
                .block_on(shell.store.storage().get_doc_readonly("b"))
                .unwrap()
                .unwrap();
            let mut page = PageDocSession::new("b", 8).unwrap();
            page.apply_remote_update_v1(&record.bin).unwrap();
            let cells = row.read_cells(&page.read_page_snapshot().unwrap()).unwrap();
            let (_, value) = (cells.iter())
                .find(|(shown, _)| shown.id == column)
                .unwrap();
            assert_eq!(value.as_i64(), expected.as_i64(), "{name}");
            assert_eq!(value.as_bool(), expected.as_bool(), "{name}");
            shell.close();
        }
    }

    #[test]
    fn command_on_a_page_that_the_server_owes_waits_for_it_and_ends_with_a_missing_page() {
        for (name, arrives) in [("arrives", true), ("missing", false)] {
            let mut pages = stored(&["a"]);
            pages.push(("x".to_owned(), None));
            let shell = Shell::open(&format!("command-owed-{name}"), true, &pages);
            shell.frame();
            let log = Log::default();
            shell.command("x", "run", &log);
            shell.wait_for("the first load ends", Shell::is_settled);
            shell.frame();
            shell.update(|shell, _| {
                let load = shell.state.active_workspace().page_load("x");
                assert_eq!(load, Some(PageLoad::Loading));
                assert_eq!(shell.connection.as_ref().unwrap().pages.commands.len(), 1);
            });
            if arrives {
                shell.store_update("x", page_update("x", "text x"));
            }
            shell.update(|shell, cx| {
                let x = "x".to_owned();
                if arrives {
                    shell.retry_page_loads(&BTreeSet::from([x]), &[]);
                } else {
                    shell.retry_page_loads(&BTreeSet::new(), &[x]);
                }
                shell.run_page_commands(cx);
            });
            shell.wait_for("the second load ends", Shell::is_settled);
            let expected: &[&str] = if arrives { &["run"] } else { &[] };
            assert_eq!(*log.borrow(), expected, "{name}");
            shell.update(|shell, _| {
                let pages = &shell.connection.as_ref().unwrap().pages;
                assert!(pages.commands.is_empty(), "{name}");
            });
            shell.close();
        }
    }

    #[test]
    fn a_late_answer_of_an_earlier_visit_never_shows() {
        let shell = Shell::open("late-visit", false, &stored(&["a", "b"]));
        let old = page_update("a", "text a");
        let new = {
            let mut page = PageDocSession::new("a", 9).unwrap();
            page.apply_remote_update_v1(&old).unwrap();
            let before = page.encode_state_vector_v1().unwrap();
            page.insert_text("p", "prop:text", 0, "new ", 2).unwrap();
            page.encode_diff_v1(&before).unwrap()
        };
        let lock = shell.session_lock();
        let held = lock.lock().unwrap();
        shell.show("a");
        let request =
            shell.update(|shell, _| shell.connection.as_ref().unwrap().pages.waiting["a"].request);
        shell.show("b");
        shell.store_update("a", new);
        shell.show("a");
        shell.update(|shell, _| {
            let pages = &shell.connection.as_ref().unwrap().pages;
            assert!(!pages.is_waiting_for("a", request), "a visit asks again");
            let late = stored_page("a", StoredDocRead::Found(old));
            let mut answers = pages.answers.lock().unwrap();
            answers.insert(0, ("a".to_owned(), request, late));
            pages.wake.wake();
        });
        shell.wait_for("the new content shows", |shell| {
            assert!(!shell.shows("a", "text a"), "the late answer shows");
            shell.shows("a", "new text a")
        });
        drop(held);
        shell.wait_for("the session loads the page", Shell::is_settled);
        assert!(shell.shows("a", "new text a"));
        shell.close();
    }

    #[test]
    fn a_failed_merge_keeps_the_edited_page_until_a_later_merge_takes_it() {
        let shell = Shell::open("failed-merge", false, &stored(&["a", "b"]));
        let lock = shell.session_lock();
        let mut held = lock.lock().unwrap();
        shell.show("a");
        shell.wait_for("the stored page shows", |shell| shell.shows("a", "text a"));
        shell.type_text("a", "new ");
        held.fail_next_merge("b");
        drop(held);
        shell.wait_for("the load ends", Shell::is_settled);
        shell.update(|shell, _| {
            let ws = shell.state.active_workspace();
            assert!(ws.stored_page_base("a").is_some(), "the edit did not merge");
            assert!(!ws.is_stored_page_unedited("a"), "the edit stays");
        });
        assert!(shell.shows("a", "new text a"));
        shell.flush();
        assert_eq!(shell.stored_text("a"), "new text a");
        shell.close();
    }

    #[test]
    fn a_load_that_ends_after_a_revoked_permission_changes_no_other_workspace() {
        let shell = Shell::open("revoked", true, &stored(&["a", "b"]));
        // The revoked workspace leaves the list, so the other one has no fixed index.
        let other = shell.update(|shell, _| {
            let store = &mut shell.state.workspace_store;
            let index = store.iter().position(|ws| !ws.summary.is_cloud).unwrap();
            let mut page = store[index].docs()[0].clone();
            page.id = "a".into();
            page.blocks.clear();
            store[index].docs_mut().push(page);
            store[index].remove_doc_crdt_update("a");
            store[index].scope.workspace_id.clone()
        });
        shell.show("a");
        shell.wait_for("the stored page shows", |shell| shell.shows("a", "text a"));
        shell.wait_for("the page loads", Shell::is_settled);
        let log = Log::default();
        let (ran, peer) = (log.clone(), shell.peer.clone());
        // In one turn of the UI thread, so no sync tick leaves the workspace before the load.
        shell.update(|shell, cx| {
            shell.after_connected_page("a", move |_, _| ran.borrow_mut().push("run"));
            let connection = shell.connection.as_ref().unwrap();
            let identity = Arc::downgrade(&connection.work);
            let request = connection.pages.waiting["a"].request;
            *peer.lock().unwrap() = PeerSyncState::PermissionRevoked;
            // A sync tick that already runs can hold the session until it ends.
            while !shell.finish_page_load(&identity, "a", request, &Ok(()), cx) {
                std::thread::yield_now();
            }
            let ws = shell.state.active_workspace();
            assert_eq!(ws.scope.workspace_id, other);
            assert_eq!(ws.doc_crdt_revision("a"), None);
            assert_eq!(ws.page_load("a"), None);
            assert!(ws.doc("a").unwrap().blocks.is_empty());
        });
        shell.frame();
        assert!(log.borrow().is_empty());
        shell.close();
    }

    #[test]
    fn page_that_left_memory_after_many_visits_shows_its_last_edit_again() {
        let ids: Vec<String> = (0..DEFAULT_MAX_OPEN_DOCS + 6)
            .map(|i| format!("d{i}"))
            .collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let shell = Shell::open("many-visits", false, &stored(&ids));
        for (index, id) in ids.iter().enumerate() {
            shell.show(id);
            let text = format!("text {id}");
            shell.wait_for("the page shows", |shell| shell.shows(id, &text));
            shell.wait_for("the page loads", Shell::is_settled);
            if index == 0 {
                shell.type_text(id, "edited ");
            }
            shell.platform.advance_clock(Duration::from_secs(5));
            shell.flush();
        }
        let lock = shell.session_lock();
        {
            let bridge = lock.lock().unwrap();
            assert!(bridge.session().open_doc_versions().count() <= DEFAULT_MAX_OPEN_DOCS);
            assert!(!bridge.session().is_doc_loaded(ids[0]));
        }
        shell.update(|shell, _| {
            let ws = shell.state.active_workspace();
            assert!(ws.doc_crdt_updates().len() <= DEFAULT_MAX_OPEN_DOCS);
            assert!(ws.doc(ids[0]).unwrap().blocks.is_empty());
        });
        shell.show(ids[0]);
        shell.wait_for("the first page shows again", |shell| {
            shell.shows(ids[0], "edited text d0")
        });
        shell.close();
    }
}
