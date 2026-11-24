//! Local SQLite workspace behind the mobile shell, and the shell launch state.
//!
//! The host opens one allowlisted `<spaceType>/<peer>/<spaceId>.db` workspace in place, loads
//! each page into the [`MobileWorkspaceBridge`] when the shell opens it, and commits shell edits
//! back through `SqliteWorkspaceStore::flush_session_mutations`.

use std::{cell::RefCell, collections::HashSet, path::Path};

use affine_client::{
    ClientError, ClientResult, DirectKind, FolderForestCache, HostKind, LinkGraph, NavHistory,
    NavTarget, Origin, Scope, SqliteWorkspaceStore,
};
use affine_mobile::{
    MobileAppState, MobileLocale, MobileShellView, MobileWorkspaceBridge, ThemePreference,
    seed_showcase_state,
};
use ui::scheduler::Instant;
use ui_tokens::ThemeMode;

/// Locale, date, and appearance that the platform gives the shell at launch.
#[derive(Clone, Debug)]
pub(crate) struct ShellLaunch {
    pub(crate) locale: MobileLocale,
    pub(crate) today: String,
    pub(crate) dark: bool,
}

impl ShellLaunch {
    /// Resolve the launch values from a BCP 47 language tag, Unix epoch milliseconds, and the
    /// local UTC offset in minutes.
    pub(crate) fn new(
        language_tag: &str,
        now_ms: i64,
        utc_offset_minutes: i32,
        dark: bool,
    ) -> Self {
        let local_ms = now_ms.saturating_add(i64::from(utc_offset_minutes) * 60_000);
        let today = chrono::DateTime::from_timestamp_millis(local_ms)
            .map(|t| t.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let code = language_tag.split(['-', '_']).next().unwrap_or("en");
        Self {
            locale: MobileLocale::parse(&code.to_ascii_lowercase()),
            today,
            dark,
        }
    }

    /// Deterministic showcase workspaces, shown until the host mounts a local workspace.
    pub(crate) fn showcase_state(&self) -> MobileAppState {
        let mut state = seed_showcase_state(self.locale, self.theme(), &self.today);
        state.settings.theme_preference = ThemePreference::System;
        state.system_dark = self.dark;
        state.search_query.clear();
        state
    }

    /// One empty workspace with id `space_id`, which a mounted bridge fills.
    pub(crate) fn local_workspace_state(&self, space_id: &str, name: &str) -> MobileAppState {
        let mut state = self.showcase_state();
        state.workspace_store.truncate(1);
        state.active_workspace_idx = 0;
        state.settings.account_email.clear();
        state.settings.account_plan.clear();
        let scope = Scope::new("local", "", space_id);
        let mut history = NavHistory::new();
        history.push(
            scope.clone(),
            NavTarget::Home,
            Origin::Direct(DirectKind::Home),
            None,
        );
        let ws = &mut state.workspace_store[0];
        let stale: Vec<String> = ws.doc_crdt_updates().keys().cloned().collect();
        for doc_id in stale {
            ws.remove_doc_crdt_update(&doc_id);
        }
        ws.docs_mut().clear();
        ws.summary.id = space_id.to_string();
        ws.summary.name = name.to_string();
        ws.summary.doc_count = 0;
        ws.summary.is_cloud = false;
        ws.scope = scope;
        ws.folder_rows.clear();
        ws.folder_revision = ws.folder_revision.saturating_add(1);
        ws.folder_cache = FolderForestCache::new();
        ws.collections.clear();
        ws.tags.clear();
        ws.link_graph = LinkGraph::new();
        ws.history = history;
        ws.collapsed_folders.clear();
        state
    }

    fn theme(&self) -> ThemeMode {
        if self.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        }
    }
}

/// Open local SQLite workspace that the shell edits.
pub(crate) struct ShellWorkspace {
    runtime: tokio::runtime::Runtime,
    store: SqliteWorkspaceStore,
    /// Unix epoch milliseconds and scheduler time when the workspace was mounted.
    mounted: (i64, Instant),
    /// Pages that loaded from SQLite into the session.
    hydrated: RefCell<HashSet<String>>,
    /// Shown page whose last load failed, so the shell does not retry it on every frame.
    failed: RefCell<Option<String>>,
}

impl ShellWorkspace {
    /// Open `<base_dir>/workspaces/<space_type>/<peer>/<space_id>.db` and load its root
    /// document and `db$*` tables into a bridge. Pages load on demand through [`Self::hydrate`].
    pub(crate) fn open(
        base_dir: &Path,
        space_type: &str,
        peer: &str,
        space_id: &str,
        now_ms: i64,
        now: Instant,
    ) -> ClientResult<(Self, MobileWorkspaceBridge)> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| ClientError::Store(format!("starting the SQLite runtime: {e}")))?;
        let client_id = blocksuite_playground_doc::try_random_client_id()
            .map_err(|e| ClientError::Store(format!("making a client ID: {e}")))?;
        let store = runtime.block_on(SqliteWorkspaceStore::open(
            base_dir, space_type, peer, space_id,
        ))?;
        let session = runtime.block_on(store.load_workspace_session(
            "local",
            client_id,
            HostKind::Native,
            "",
            "https://app.affine.pro",
            now_ms,
        ))?;
        let workspace = Self {
            runtime,
            store,
            mounted: (now_ms, now),
            hydrated: RefCell::default(),
            failed: RefCell::default(),
        };
        Ok((workspace, MobileWorkspaceBridge::new(session)))
    }

    /// Unix epoch milliseconds at scheduler time `now`.
    pub(crate) fn now_ms(&self, now: Instant) -> i64 {
        let (mounted_ms, mounted_at) = self.mounted;
        let elapsed = now.saturating_duration_since(mounted_at).as_millis();
        mounted_ms.saturating_add(elapsed.min(i64::MAX as u128) as i64)
    }

    /// Load page `doc_id` from SQLite into the bridge's session. Returns `true` when the page
    /// was not in the session and now is. A failed load marks the page so that the shell tries
    /// it again only after it leaves and reopens the page.
    pub(crate) fn hydrate(
        &self,
        bridge: &mut MobileWorkspaceBridge,
        doc_id: &str,
        now_ms: i64,
    ) -> bool {
        if bridge.session().doc_revision(doc_id).is_some() {
            self.hydrated.borrow_mut().insert(doc_id.to_string());
            return false;
        }
        let loaded = self
            .runtime
            .block_on(
                self.store
                    .open_or_hydrate_document(bridge.session_mut(), doc_id, now_ms),
            )
            .is_ok();
        if loaded {
            self.hydrated.borrow_mut().insert(doc_id.to_string());
        } else {
            *self.failed.borrow_mut() = Some(doc_id.to_string());
        }
        loaded
    }

    /// Whether the shown page `doc_id` still needs a load. `None` means that no page shows,
    /// which allows another load of a page that failed before.
    pub(crate) fn needs_load(&self, doc_id: Option<&str>) -> bool {
        let mut failed = self.failed.borrow_mut();
        if failed.as_deref() != doc_id {
            *failed = None;
        }
        doc_id.is_some_and(|id| failed.is_none() && !self.hydrated.borrow().contains(id))
    }

    /// Merge the shell's edits into its bridge and commit the pending local changes. Without
    /// pending changes this returns `Ok(0)` before any SQLite access; the WAL checkpoint runs
    /// only after rows were written.
    pub(crate) fn commit(&self, shell: &MobileShellView, now_ms: i64) -> ClientResult<usize> {
        let Some(mut bridge) = shell.workspace_bridge() else {
            return Ok(0);
        };
        bridge.sync_from_state(&shell.state, now_ms)?;
        let written = self.runtime.block_on(self.store.flush_session_mutations(
            bridge.session_mut(),
            None,
            now_ms,
        ))?;
        if written > 0 {
            self.runtime.block_on(self.store.checkpoint())?;
        }
        Ok(written)
    }
}

impl Drop for ShellWorkspace {
    fn drop(&mut self) {
        self.runtime.block_on(self.store.close());
    }
}
