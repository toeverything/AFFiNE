//! The shell launch state, and the runtime that runs the SQLite store of the shell's mounted
//! workspace for [`affine_mobile::host_sync_bridge::HostSyncBridge`].

use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use affine_client::{
    ClientError, ClientResult, HostBridge, PlatformKind, SqliteSyncHost, SqliteWorkspaceStore,
};
use affine_mobile::{
    Locale, MobileAppState, ThemePreference, host_sync_bridge::StoreRuntime, seed_showcase_state,
};
use ui_tokens::ThemeMode;

/// Locale, date, and appearance that the platform gives the shell at launch.
#[derive(Clone, Debug)]
pub(crate) struct ShellLaunch {
    pub(crate) locale: Locale,
    pub(crate) today: String,
    /// Local UTC offset in minutes, which places times on local calendar days.
    pub(crate) utc_offset_minutes: i32,
    pub(crate) dark: bool,
    /// Extra composition that the app root runs on the new shell.
    pub(crate) configure: Option<affine_mobile::ShellConfigure>,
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
        Self {
            locale: Locale::parse(language_tag),
            today,
            utc_offset_minutes,
            dark,
            configure: None,
        }
    }

    /// The shell cannot accept edits until the host mounts a workspace.
    /// The official server is the Android server of the release channel.
    pub(crate) fn initial_state(&self) -> MobileAppState {
        let mut state = seed_showcase_state(self.locale, self.theme(), &self.today);
        state.workspace_store = vec![affine_mobile::WorkspaceData::pending_local(self.locale)];
        state.utc_offset_minutes = self.utc_offset_minutes;
        state.cloud.set_platform(PlatformKind::Android);
        state.settings.theme_preference = ThemePreference::System;
        state.system_dark = self.dark;
        state.search_query.clear();
        state.search_selection = 0..0;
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

/// The tokio runtime that runs the SQLite store of the shell's mounted workspace. Clones share
/// the runtime.
#[derive(Clone)]
pub(crate) struct TokioStoreRuntime(Arc<tokio::runtime::Runtime>);

impl TokioStoreRuntime {
    pub(crate) fn new() -> ClientResult<Self> {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("affine-shell-sqlite")
            .enable_all()
            .build()
            .map(|runtime| Self(Arc::new(runtime)))
            .map_err(|e| ClientError::Store(format!("starting the SQLite runtime: {e}")))
    }

    /// Run `future` to completion on this runtime.
    pub(crate) fn block_on<F: std::future::Future>(&self, future: F) -> F::Output {
        self.0.block_on(future)
    }
}

impl StoreRuntime for TokioStoreRuntime {
    fn open_store(
        &self,
        base_dir: &Path,
        peer: &str,
        space_id: &str,
    ) -> ClientResult<SqliteWorkspaceStore> {
        if peer == "local" {
            self.block_on(crate::storage::check_local_database(
                base_dir, space_id, false,
            ))
            .map_err(|err| ClientError::Store(err.to_string()))?;
        }
        self.0.block_on(SqliteWorkspaceStore::open(
            base_dir,
            "workspace",
            peer,
            space_id,
        ))
    }

    fn sync_host(
        &self,
        store: Arc<SqliteWorkspaceStore>,
        transport: Arc<Mutex<dyn HostBridge + Send>>,
        url: String,
    ) -> SqliteSyncHost {
        SqliteSyncHost::new(store, transport, url, self.0.handle().clone())
    }
}
