//! Mobile product shell mounted as the root view of [`AndroidEditorRuntime`].
//!
//! The shell owns routes, sheets, Search input, and the embedded page editor. The runtime
//! routes text input to whichever of them has focus, runs the platform back action through
//! `MobileBackCoordinator`, and hands the shell's workspaces to one [`HostSyncBridge`]: it
//! mounts the workspace that the shell selects, loads each page when the shell opens it, and
//! syncs edits through the shell's connected workspace.

use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use affine_mobile::{
    BackOutcome, MobileBackCoordinator, MobileRoute, MobileSheet, MobileShellView, MobileTab,
    NativeSelectionUi, ThemePreference,
    host_sync_bridge::{
        DeepLink, HostSyncBridge, LocalWorkspace, open_reader_link, parse_deep_link,
    },
};
use playground::{FormFactor, PlaygroundTheme};
use ui::{AppContext, Context};

use super::{
    editor_runtime::AndroidEditorRuntime,
    runtime_root::{RuntimeRoot, ShellHost},
    shell_workspace::{ShellLaunch, TokioStoreRuntime},
};

/// Route of the shell as a C-ABI code.
pub(crate) fn route_code(route: &MobileRoute) -> u8 {
    match route {
        MobileRoute::Home => 1,
        MobileRoute::Explorer => 2,
        MobileRoute::Journals => 3,
        MobileRoute::Search => 4,
        MobileRoute::Page(_) => 5,
        MobileRoute::Settings => 6,
    }
}

impl AndroidEditorRuntime {
    /// Start with a read-only Home until a workspace mounts.
    pub(crate) fn new_shell(
        width_dp: f32,
        height_dp: f32,
        density: f32,
        form_factor: FormFactor,
        launch: &ShellLaunch,
    ) -> Option<Self> {
        let state = launch.initial_state();
        let host = ShellHost {
            a11y: affine_mobile::InMemoryPlatformAccessibility::new(),
            sync: None,
            runtime: None,
            epoch: None,
            pending_links: Vec::new(),
        };
        let sink = host.a11y.clone();
        let configure = launch.configure;
        Self::open(
            width_dp,
            height_dp,
            density,
            form_factor,
            Some(host),
            move |_, cx| {
                cx.new(|cx| {
                    let mut shell =
                        MobileShellView::with_a11y_sink(state, Arc::new(Mutex::new(sink)), cx);
                    // The host draws the handles, the magnifier, and the action mode; the GPU
                    // keeps the caret and the selection highlight.
                    shell.set_native_selection_ui(NativeSelectionUi {
                        native_selection_ui: true,
                        native_suppresses_gpu_caret_and_selection: false,
                    });
                    shell.enable_native_media();
                    shell.enable_native_export(true);
                    shell.set_native_auth_dispatch(super::cloud::dispatch_shell_auth);
                    shell.set_cloud_host(super::cloud::active_mobile_cloud_host());
                    shell.set_public_reader(super::cloud::active_public_doc_reader());
                    shell.set_stream_ports(std::rc::Rc::new(super::cloud::active_byte_stream_port));
                    shell.set_opaque_events(super::cloud::active_opaque_events());
                    if let Some(configure) = configure {
                        shell.configure(configure);
                    }
                    shell
                })
            },
            RuntimeRoot::Shell,
        )
    }

    /// Shell route code (`0` when the root is a bare page editor).
    pub(crate) fn shell_route(&self) -> u8 {
        let Some(shell) = self.root.shell() else {
            return 0;
        };
        self.app
            .update(|cx| shell.read_with(cx, |s, _| route_code(&s.state.route)))
            .unwrap_or(0)
    }

    /// Theme of the root view.
    pub(crate) fn root_theme(&self) -> Option<PlaygroundTheme> {
        match self.root {
            RuntimeRoot::Editor(_) => self
                .app
                .update(|cx| self.view().read_with(cx, |v, _| v.theme()))
                .ok(),
            RuntimeRoot::Shell(shell) => self
                .app
                .update(|cx| {
                    shell.read_with(cx, |s, _| match s.state.resolved_theme() {
                        ui_tokens::ThemeMode::Light => PlaygroundTheme::Light,
                        ui_tokens::ThemeMode::Dark => PlaygroundTheme::Dark,
                    })
                })
                .ok(),
        }
    }

    /// Follow the platform appearance: the shell resolves its `System` preference with it.
    /// Returns `false` when the root is a bare page editor.
    pub(crate) fn set_shell_system_dark(&mut self, dark: bool) -> bool {
        let Some(shell) = self.root.shell() else {
            return false;
        };
        let _ = self.app.update(|cx| {
            shell.update(cx, |s, _, cx| {
                if s.state.system_dark != dark {
                    s.state.system_dark = dark;
                    if s.state.settings.theme_preference == ThemePreference::System {
                        cx.notify();
                    }
                }
            })
        });
        self.window.request_frame_now();
        true
    }

    /// Close a sheet or step back through the route history.
    /// Returns `false` at the root route, where the platform handles back.
    pub(crate) fn shell_back(&mut self) -> bool {
        let Some(shell) = self.root.shell() else {
            return false;
        };
        let handled = self.app.update(|cx| {
            shell.update(cx, |s, _, cx| {
                if s.public_doc_viewer().is_some() {
                    s.close_public_doc();
                    cx.notify();
                    return true;
                }
                let now_ms = s.clock_ms(cx);
                let handled = match MobileBackCoordinator::handle_back(&mut s.state, now_ms) {
                    // Without history left, another tab steps back to Home before the app exits.
                    BackOutcome::YieldToHostExit if s.state.route != MobileRoute::Home => {
                        s.state.switch_tab(MobileTab::Home, now_ms);
                        true
                    }
                    BackOutcome::YieldToHostExit => false,
                    _ => true,
                };
                if handled {
                    cx.notify();
                }
                handled
            })
        });
        let handled = matches!(handled, Ok(true));
        if handled {
            self.window.request_frame_now();
        }
        handled
    }

    pub(crate) fn apply_native_cloud_event(&mut self, json: &str) -> bool {
        let Some(shell) = self.root.shell() else {
            return false;
        };
        let handled = self
            .app
            .update(|cx| shell.update(cx, |s, _, cx| s.apply_native_cloud_event(json, cx)))
            .unwrap_or(false);
        if handled {
            self.window.request_frame_now();
        }
        handled
    }

    pub(crate) fn restore_legacy_servers(
        &mut self,
        snapshot: &affine_legacy_import::LegacyLocalStorageSnapshot,
    ) {
        if !snapshot.server_list.is_empty()
            && let Some(shell) = self.root.shell()
        {
            let _ = self.app.update(|cx| {
                shell.update(cx, |s, _, _| {
                    s.state.cloud.registry.hydrate_from_legacy(snapshot);
                    s.persist_native_servers();
                })
            });
        }
    }

    pub(crate) fn take_native_export(&mut self) -> Option<affine_mobile::ExportPayload> {
        let shell = self.root.shell()?;
        self.app
            .update(|cx| shell.update(cx, |s, _, _| s.take_native_export()))
            .ok()?
    }

    pub(crate) fn native_export_is_current(&self, generation: u64) -> bool {
        self.root.shell().is_some_and(|shell| {
            self.app
                .update(|cx| shell.read_with(cx, |s, _| s.native_export_is_current(generation)))
                .unwrap_or(false)
        })
    }

    pub(crate) fn finish_native_export(&mut self, generation: u64, success: bool) {
        if let Some(shell) = self.root.shell() {
            let _ = self.app.update(|cx| {
                shell.update(cx, |s, _, cx| {
                    s.finish_native_export(generation, success, cx)
                })
            });
            self.window.request_frame_now();
        }
    }

    pub(crate) fn take_native_media_request(&mut self) -> u32 {
        let Some(shell) = self.root.shell() else {
            return 0;
        };
        self.app
            .update(|cx| shell.update(cx, |s, _, _| s.take_native_media_request()))
            .unwrap_or(0)
    }

    pub(crate) fn ingest_native_media(
        &mut self,
        request: u32,
        input: affine_client::PickedMediaInput,
    ) -> bool {
        let mut input = Some(input);
        if let Some(accepted) = self.with_shell_sync(|sync, s, now_ms, cx| {
            input
                .take()
                .is_some_and(|picked| sync.ingest_media(s, request, picked, now_ms, cx))
        }) {
            return accepted;
        }
        let (Some(shell), Some(picked)) = (self.root.shell(), input.take()) else {
            return false;
        };
        self.app
            .update(|cx| {
                shell.update(cx, |s, _, cx| {
                    if s.is_contributed_media_request(request) {
                        s.ingest_native_media(request, picked, 0, cx)
                    } else {
                        s.consume_orphaned_media_request(request);
                        false
                    }
                })
            })
            .unwrap_or(false)
    }

    pub(crate) fn take_shell_haptic(&mut self) -> u8 {
        let Some(shell) = self.root.shell() else {
            return 0;
        };
        self.app
            .update(|cx| shell.update(cx, |s, _, _| s.take_haptic()))
            .unwrap_or(0)
    }

    pub(crate) fn shell_has_back_destination(&self) -> bool {
        let Some(shell) = self.root.shell() else {
            return false;
        };
        self.app
            .update(|cx| shell.read_with(cx, |s, _| s.has_back_destination(true)))
            .unwrap_or(false)
    }

    /// Whether a shell text field holds keyboard focus.
    pub(crate) fn shell_search_focused(&self) -> bool {
        self.shell_text_focus() == Some(true)
    }

    /// Whether a sheet covers the shell and blocks text and composition edits.
    pub(crate) fn shell_blocks_text_input(&self) -> bool {
        self.shell_text_focus() == Some(false)
    }

    /// `Some(true)` when a shell text field or a text-taking contributed overlay has focus,
    /// `Some(false)` when a sheet covers the shell without one, and `None` when the shell takes
    /// no part in text input.
    fn shell_text_focus(&self) -> Option<bool> {
        let shell = self.root.shell()?;
        self.app
            .update(|cx| {
                shell.update(cx, |s, window, cx| match s.state.active_sheet {
                    MobileSheet::None => (s.state.route == MobileRoute::Search
                        && s.search_focus.is_focused(window))
                    .then_some(true),
                    _ => Some(s.sheet_text_field_focused(window, cx)),
                })
            })
            .ok()
            .flatten()
    }

    /// Ask the platform for the software keyboard when a touch leaves a shell field focused.
    pub(crate) fn request_keyboard_for_search_focus(&mut self) {
        if self.shell_search_focused() {
            self.window.state.borrow_mut().soft_keyboard_requested = true;
        }
    }

    /// Latest accessibility tree that the shell published, as JSON.
    pub(crate) fn shell_accessibility_json(&self) -> Option<String> {
        let tree = self.shell.as_ref()?.a11y.latest_tree()?;
        serde_json::to_string(&tree).ok()
    }

    /// Run `f` with the shell's workspace bridge, the shell, and the host time in Unix epoch
    /// milliseconds. `None` before the host mounted its workspaces.
    fn with_shell_sync<R>(
        &mut self,
        f: impl FnOnce(
            &mut HostSyncBridge,
            &mut MobileShellView,
            i64,
            &mut Context<MobileShellView>,
        ) -> R,
    ) -> Option<R> {
        let shell = self.root.shell()?;
        let host = self.shell.as_mut()?;
        let (epoch_ms, epoch) = host.epoch?;
        let mut sync = host.sync.take()?;
        let out = self.app.update(|cx| {
            let elapsed = cx
                .background_executor()
                .now()
                .saturating_duration_since(epoch);
            let now_ms = epoch_ms.saturating_add(elapsed.as_millis().min(i64::MAX as u128) as i64);
            shell.update(cx, |s, _, cx| f(&mut sync, s, now_ms, cx))
        });
        if let Some(host) = self.shell.as_mut() {
            host.sync = Some(sync);
        }
        out.ok()
    }

    /// Replace the temporary view with the allowlisted local workspaces `space_ids` of
    /// `<base_dir>/workspaces/workspace/local/` and mount the one that the shell showed last,
    /// else the first. Only its root document and `db$*` tables load now; pages load when the
    /// shell opens them.
    pub(crate) fn mount_shell_workspaces(
        &mut self,
        base_dir: &Path,
        space_ids: &[String],
        now_ms: i64,
    ) -> bool {
        let Some(shell) = self.root.shell() else {
            return false;
        };
        let Some(host) = self.shell.as_mut() else {
            return false;
        };
        if host.sync.is_none() {
            let Ok(runtime) = TokioStoreRuntime::new() else {
                return false;
            };
            let mut sync = HostSyncBridge::new(Box::new(runtime.clone()), base_dir);
            sync.set_cloud_binder(super::cloud::shell_cloud_binder());
            sync.defer_local_mount();
            let epoch = self.app.update(|cx| {
                let now = cx.background_executor().now();
                shell
                    .update(cx, |s, _, _| {
                        s.set_prefs_path(base_dir.join("mobile-preferences.json"));
                        s.restore_android_cloud_preferences(
                            base_dir.join("android-cloud-preferences.json"),
                        );
                    })
                    .map(|()| now)
            });
            let Ok(now) = epoch else {
                return false;
            };
            host.sync = Some(sync);
            host.runtime = Some(runtime);
            host.epoch = Some((now_ms, now));
        }
        let entries: Vec<LocalWorkspace> = space_ids
            .iter()
            .map(|id| LocalWorkspace {
                space_id: id.clone(),
                name: id.clone(),
            })
            .collect();
        let mounted = !entries.is_empty()
            && self
                .with_shell_sync(|sync, s, _, cx| {
                    let mounted = sync.mount(s, &entries, now_ms, cx).is_ok();
                    cx.notify();
                    mounted
                })
                .unwrap_or(false);
        // A page that a link opened loads before the first frame shows it.
        self.sync_shell_workspace();
        self.window.request_frame_now();
        mounted
    }

    /// Mount the workspace that the shell selected, then load the page that it shows from
    /// SQLite before it renders.
    pub(crate) fn sync_shell_workspace(&mut self) {
        let _ = self.with_shell_sync(|sync, s, now_ms, cx| {
            let switched = sync.reconcile(s, now_ms, cx);
            if sync.hydrate_shown_page(s, now_ms) || switched {
                cx.notify();
            }
        });
        let Some(host) = self.shell.as_mut() else {
            return;
        };
        // An empty local list can leave the first mount to the cloud catalog.
        if !host.pending_links.is_empty()
            && host
                .sync
                .as_ref()
                .and_then(HostSyncBridge::mounted)
                .is_some()
        {
            let links = std::mem::take(&mut host.pending_links);
            let _ = self.with_shell_sync(|sync, s, now_ms, cx| {
                for link in links {
                    sync.open_deep_link(s, link, now_ms, cx);
                }
                if sync.hydrate_shown_page(s, now_ms) {
                    cx.notify();
                }
            });
        }
    }

    /// Commit the shell's changes to the mounted SQLite workspace now.
    /// Returns the number of written rows, or `-1` when nothing is mounted or the commit fails.
    pub(crate) fn flush_shell_workspace(&mut self) -> i64 {
        // A frame moves the page editor's last edits into the shell first.
        self.window.request_frame_now();
        self.with_shell_sync(|sync, s, now_ms, _| sync.flush(s, now_ms))
            .and_then(Result::ok)
            .map_or(-1, |n| n.min(i64::MAX as usize) as i64)
    }

    /// Free the block search index of the shown workspace. Returns `false` when no workspace
    /// is mounted.
    pub(crate) fn release_shell_memory(&mut self) -> bool {
        self.with_shell_sync(|sync, _, _, _| sync.release_block_search_memory())
            .is_some()
    }

    /// ID of the mounted local workspace.
    pub(crate) fn shell_local_workspace_id(&self) -> Option<String> {
        let key = self.shell.as_ref()?.sync.as_ref()?.mounted()?;
        key.account.is_none().then(|| key.space_id.clone())
    }

    /// The displayed local store must still be the writable mount of this installation.
    pub(crate) fn share_destination(&mut self, files: &Path, scope: &str) -> Option<String> {
        let id = self.shell_local_workspace_id()?;
        let identity = crate::first_workspace::share_identity(files, scope, &id).ok()?;
        self.with_shell_sync(|sync, shell, _, _| {
            let state = &shell.state;
            let workspace = state.active_workspace();
            // Restored shell events carry no vault epoch. Compare account membership and
            // access here, leaving session/retirement checks to the disk fingerprint.
            let cloud = &state.cloud;
            (!cloud.auth_in_flight
                && cloud.accounts.keys().eq(identity.accounts.iter())
                && identity.accounts.iter().all(|account| {
                    matches!(
                        cloud.effective_access(account),
                        affine_client::AccountAccess::Active
                            | affine_client::AccountAccess::ReauthRequired
                    )
                })
                && !workspace.summary.is_cloud
                && workspace.summary.id == id
                && !state.is_active_workspace_write_fenced()
                && sync.local_db_path(shell, &id).is_some())
            .then(|| format!("workspace:local:{id}"))
        })
        .flatten()
    }

    pub(crate) fn shell_share_workspace(&mut self, explicit_key: Option<&str>) -> Option<String> {
        let Some(key) = explicit_key else {
            return self.shell_local_workspace_id();
        };
        let id = key.strip_prefix("workspace:local:")?;
        self.with_shell_sync(|sync, shell, _, _| {
            sync.local_db_path(shell, id).map(|_| id.to_owned())
        })
        .flatten()
    }

    pub(crate) fn shell_share_committed(
        &mut self,
        explicit_key: Option<&str>,
        share_id: &str,
    ) -> Option<bool> {
        let id = self.shell_share_workspace(explicit_key)?;
        let runtime = self.shell.as_ref()?.runtime.clone()?;
        self.with_shell_sync(|sync, shell, _, _| {
            sync.local_db_path(shell, &id).is_some_and(|path| {
                runtime
                    .block_on(affine_store::share_ingest::is_share_durably_committed(
                        &path, share_id,
                    ))
                    .unwrap_or(false)
            })
        })
    }

    /// Commit the shell's edits, run `write` on the closed database of the shown local
    /// workspace with the store runtime, then mount it again. An inactive store stays detached.
    pub(crate) fn write_shell_workspace<R>(
        &mut self,
        space_id: &str,
        write: impl FnOnce(&Path, &TokioStoreRuntime) -> R,
    ) -> Option<R> {
        let runtime = self.shell.as_ref()?.runtime.clone()?;
        self.window.request_frame_now();
        let written = self
            .with_shell_sync(|sync, s, now_ms, cx| {
                let written =
                    sync.write_detached(s, space_id, now_ms, cx, |path| write(path, &runtime));
                cx.notify();
                written.ok()
            })
            .flatten();
        self.window.request_frame_now();
        written
    }

    /// Open an `affine://` or server link in the shell. A workspace link waits for the mount.
    /// Returns `false` for a URL that is not a shell link.
    pub(crate) fn open_shell_url(&mut self, url: &str) -> bool {
        let (Some(link), Some(shell)) = (parse_deep_link(url), self.root.shell()) else {
            return false;
        };
        let opened = match link {
            DeepLink::Workspace { .. }
                if self.shell.as_ref().is_some_and(|h| {
                    h.sync.as_ref().and_then(HostSyncBridge::mounted).is_none()
                }) =>
            {
                if let Some(host) = self.shell.as_mut() {
                    host.pending_links.push(link);
                }
                true
            }
            DeepLink::Workspace { .. } => self
                .with_shell_sync(|sync, s, now_ms, cx| sync.open_deep_link(s, link, now_ms, cx))
                .unwrap_or(false),
            link => self
                .app
                .update(|cx| {
                    shell.update(cx, |s, _, cx| {
                        let opened = open_reader_link(s, link, cx);
                        cx.notify();
                        opened
                    })
                })
                .unwrap_or(false),
        };
        self.sync_shell_workspace();
        self.window.request_frame_now();
        opened
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn node_center(rt: &AndroidEditorRuntime, prefix: &str) -> Option<(f32, f32)> {
        let json = rt.shell_accessibility_json()?;
        let tree: affine_client::AccessibilityTree = serde_json::from_str(&json).ok()?;
        tree.nodes
            .values()
            .filter(|n| n.id.starts_with(prefix) && n.bounds.width > 0.0 && n.bounds.height > 0.0)
            .min_by(|a, b| {
                a.bounds
                    .y
                    .total_cmp(&b.bounds.y)
                    .then(a.bounds.x.total_cmp(&b.bounds.x))
            })
            .map(|n| {
                (
                    n.bounds.x + n.bounds.width * 0.5,
                    n.bounds.y + n.bounds.height * 0.5,
                )
            })
    }

    fn tap(rt: &mut AndroidEditorRuntime, id: u64, prefix: &str) {
        let (x, y) = node_center(rt, prefix).unwrap_or_else(|| panic!("node {prefix}"));
        rt.dispatch_touch(id, 0, x, y);
        rt.dispatch_touch(id, 2, x, y);
        let _ = rt.render_frame();
    }

    fn focus_page_text(rt: &mut AndroidEditorRuntime) {
        let _ = rt.app.update(|cx| {
            rt.view()
                .update(cx, |v, w, cx| v.focus_first_text_block(w, cx))
        });
        let _ = rt.render_frame();
    }

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn launch() -> ShellLaunch {
        ShellLaunch::new("zh-CN", 1_764_000_000_000, 480, false)
    }

    #[test]
    fn new_shell_runs_configure_once_on_the_new_shell() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn count(_: &mut affine_mobile::WindowContributions<'_>) {
            CALLS.fetch_add(1, Ordering::SeqCst);
        }
        let mut launch = launch();
        launch.configure = Some(count);
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch)
                .expect("shell runtime");
        let _ = rt.render_frame();
        let _ = rt.render_frame();
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn new_shell_takes_the_local_date_and_utc_offset_of_the_launch() {
        // Launch at 2025-11-24 16:00 UTC. `(UTC offset in minutes, local date)`
        for (offset, today) in [
            (480, "2025-11-25"),
            (-300, "2025-11-24"),
            (330, "2025-11-24"),
        ] {
            let launch = ShellLaunch::new("en-US", 1_764_000_000_000, offset, false);
            let rt =
                AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch)
                    .expect("shell runtime");
            let shell = rt.root.shell().expect("shell");
            let state = rt
                .app
                .update(|cx| {
                    shell.read_with(cx, |s, _| {
                        (s.state.utc_offset_minutes, s.state.today_date.clone())
                    })
                })
                .expect("read the shell");
            assert_eq!(state, (offset, today.to_string()));
        }
    }

    fn open_sheet(rt: &mut AndroidEditorRuntime, sheet: MobileSheet) {
        if let Some(shell) = rt.root.shell() {
            let _ = rt.app.update(|cx| {
                shell.update(cx, |s, _, cx| {
                    s.state.open_sheet(sheet, 0.0);
                    cx.notify();
                })
            });
        }
        let _ = rt.render_frame();
    }

    fn active_sheet(rt: &AndroidEditorRuntime) -> Option<MobileSheet> {
        let shell = rt.root.shell()?;
        rt.app
            .update(|cx| shell.read_with(cx, |s, _| s.state.active_sheet))
            .ok()
    }

    use crate::first_workspace::tests::{FRESH, PrivateFiles, bootstrap};

    fn create_empty_stores(base: &Path, ids: &[&str]) {
        TokioStoreRuntime::new().unwrap().block_on(async {
            for &id in ids {
                let store =
                    affine_client::SqliteWorkspaceStore::open(base, "workspace", "local", id)
                        .await
                        .unwrap();
                let mut root = affine_store::workspace_db::WorkspaceRootDoc::new(id, 1);
                let update = root.initialize_meta().unwrap().unwrap();
                store.storage().push_update(id, update, 1).await.unwrap();
                store.close().await;
            }
        });
    }

    fn mount_first(rt: &mut AndroidEditorRuntime, files: &Path) -> String {
        assert!(!mount(rt, files, &[], 10));
        let id = bootstrap(files, FRESH, true).unwrap();
        assert!(mount(rt, files, &[&id], 100));
        let _ = rt.render_frame();
        id
    }

    fn mount(
        rt: &mut AndroidEditorRuntime,
        base: &std::path::Path,
        ids: &[&str],
        now_ms: i64,
    ) -> bool {
        let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        rt.mount_shell_workspaces(base, &ids, now_ms)
    }

    fn mounted_id(rt: &AndroidEditorRuntime) -> Option<String> {
        let key = rt.shell.as_ref()?.sync.as_ref()?.mounted()?;
        Some(key.space_id.clone())
    }

    fn completed_ticks(rt: &AndroidEditorRuntime) -> u64 {
        rt.shell
            .as_ref()
            .and_then(|h| h.sync.as_ref())
            .map_or(0, HostSyncBridge::completed_ticks)
    }

    fn with_shell<R>(
        rt: &mut AndroidEditorRuntime,
        f: impl FnOnce(&mut MobileShellView) -> R,
    ) -> R {
        let shell = rt.root.shell().expect("shell");
        let out = rt
            .app
            .update(|cx| {
                shell.update(cx, |s, _, cx| {
                    let out = f(s);
                    cx.notify();
                    out
                })
            })
            .expect("shell update");
        let _ = rt.render_frame();
        out
    }

    /// Type `text` into a new page of the shown workspace and return to Home.
    fn write_page(rt: &mut AndroidEditorRuntime, id: u64, text: &str) {
        tap(rt, id, "mobile.tab.new_page");
        assert_eq!(rt.shell_route(), 5);
        focus_page_text(rt);
        rt.commit_text_utf16(&units(text), 1);
        back_to_home(rt);
    }

    /// Open the first page of Home and return its text.
    fn read_first_page(rt: &mut AndroidEditorRuntime, id: u64) -> String {
        tap(rt, id, "mobile.home.doc.");
        assert_eq!(rt.shell_route(), 5);
        focus_page_text(rt);
        let text = String::from_utf16_lossy(&rt.utf16_text());
        back_to_home(rt);
        text
    }

    /// Pages that the bridge's session holds in memory.
    fn loaded_pages(rt: &AndroidEditorRuntime) -> usize {
        let Some(shell) = rt.root.shell() else {
            return 0;
        };
        rt.app
            .update(|cx| {
                shell.read_with(cx, |s, _| {
                    s.workspace_bridge()
                        .map_or(0, |b| b.session().open_doc_revisions().count())
                })
            })
            .unwrap_or(0)
    }

    fn back_to_home(rt: &mut AndroidEditorRuntime) {
        for _ in 0..4 {
            if rt.shell_route() == 1 {
                return;
            }
            assert!(rt.handle_back());
            let _ = rt.render_frame();
        }
        assert_eq!(rt.shell_route(), 1, "back must reach Home");
    }

    #[test]
    fn shell_routes_page_ime_search_ime_and_system_back() {
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        let files = PrivateFiles::new();
        mount_first(&mut rt, &files.0);
        let _ = rt.render_frame();
        assert_eq!(rt.shell_route(), 1, "launch shows Home");
        assert!(!rt.wants_software_keyboard() && rt.utf16_len() == 0);

        // A Home row opens the Page route; the embedded editor owns the InputConnection.
        tap(&mut rt, 1, "mobile.home.doc.");
        assert_eq!(rt.shell_route(), 5);
        focus_page_text(&mut rt);
        let before = rt.utf16_len();
        rt.set_composing_text_utf16(&units("ni"), 1);
        assert_eq!(rt.composing_range().map(|(s, e)| e - s), Some(2));
        rt.commit_text_utf16(&units("你好 Hi"), 1);
        assert_eq!(rt.composing_range(), None);
        assert_eq!(rt.utf16_len(), before + 5);
        assert!(String::from_utf16_lossy(&rt.utf16_text()).contains("你好 Hi"));
        assert!(rt.caret_rect_dp().is_some());

        // Modal sheets hide the page editor from the native input system until Back.
        let page_text = rt.utf16_text();
        for sheet in [MobileSheet::DocActions, MobileSheet::WorkspaceSelector] {
            open_sheet(&mut rt, sheet);
            assert_eq!(active_sheet(&rt), Some(sheet));
            assert!(rt.shell_blocks_text_input());
            // Text and composition edits under the sheet are dropped.
            rt.set_composing_text_utf16(&units("ni"), 1);
            rt.commit_text_utf16(&units("LEAK"), 1);
            let _ = rt.render_frame();
            assert!(rt.utf16_text().is_empty(), "{sheet:?} input text");
            assert_eq!(rt.composing_range(), None, "{sheet:?} composing text");
            assert!(
                rt.app.update(|cx| rt.root.editor(cx)).is_none(),
                "{sheet:?}"
            );
            assert_eq!(
                rt.pack_document_selection_floats()[0],
                0.0,
                "{sheet:?} hides the page selection handles"
            );
            assert!(rt.handle_back(), "back closes {sheet:?}");
            let _ = rt.render_frame();
            assert_eq!(active_sheet(&rt), Some(MobileSheet::None));
            assert_eq!(
                rt.shell_route(),
                5,
                "back after {sheet:?} stays on the page"
            );
            focus_page_text(&mut rt);
            assert_eq!(rt.utf16_text(), page_text, "{sheet:?} keeps the page text");
        }

        // Dark mode follows the system while the shell runs.
        assert!(!rt.is_dark_theme());
        assert!(rt.set_shell_system_dark(true));
        assert!(rt.is_dark_theme());
        assert!(rt.set_shell_system_dark(false));
        assert!(!rt.is_dark_theme());

        // System back closes the page, then the Search field takes the IME.
        assert!(rt.handle_back());
        let _ = rt.render_frame();
        assert_eq!(rt.shell_route(), 1);
        assert_eq!(rt.utf16_len(), 0);
        let _ = rt.take_software_keyboard_request();
        tap(&mut rt, 2, "mobile.home.quick_search");
        assert_eq!(rt.shell_route(), 4);
        tap(&mut rt, 3, "mobile.search.input");
        assert!(rt.take_software_keyboard_request() && rt.wants_software_keyboard());
        assert_eq!(rt.utf16_len(), 0, "Search launches with an empty query");
        rt.set_composing_text_utf16(&units("tong"), 1);
        rt.commit_text_utf16(&units("同步"), 1);
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), "同步");

        // Back steps through the history to Home, then yields to the Activity.
        let mut steps = 0;
        while rt.handle_back() {
            steps += 1;
            assert!(steps < 8, "back must reach the root route");
        }
        assert_eq!(rt.shell_route(), 1);

        // The Home workspace button opens a modal sheet and Back dismisses it.
        tap(&mut rt, 4, "mobile.home.workspace_btn");
        assert_eq!(active_sheet(&rt), Some(MobileSheet::WorkspaceSelector));
        assert!(rt.shell_blocks_text_input());
        assert!(rt.handle_back());
        let _ = rt.render_frame();
        assert_eq!(active_sheet(&rt), Some(MobileSheet::None));
        assert!(!rt.shell_search_focused() && !rt.shell_blocks_text_input());
        assert_eq!(rt.shell_route(), 1);

        // The sign-in sheet focuses its field, so the keyboard text reaches the email field.
        open_sheet(&mut rt, MobileSheet::SignIn);
        assert!(rt.shell_search_focused() && !rt.shell_blocks_text_input());
        rt.commit_text_utf16(&units("lin@example.com"), 1);
        let email = rt
            .root
            .shell()
            .and_then(|shell| {
                rt.app
                    .update(|cx| shell.read_with(cx, |s, _| s.state.cloud.email_field.text.clone()))
                    .ok()
            })
            .unwrap_or_default();
        assert_eq!(email, "lin@example.com");
    }

    #[test]
    fn first_workspace_stays_read_only_until_mount_and_keeps_two_edits_across_cold_starts() {
        let files = PrivateFiles::new();
        let open = || {
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .unwrap()
        };
        let mut rt = open();
        let _ = rt.render_frame();
        assert!(node_center(&rt, "mobile.home.doc.").is_none());
        assert!(with_shell(&mut rt, |s| s.create_doc_action(None, 0.0)).is_empty());
        assert!(rt.shell_share_workspace(None).is_none());
        let id = mount_first(&mut rt, &files.0);
        assert_eq!(
            with_shell(&mut rt, |s| {
                let ws = s.state.active_workspace();
                assert_eq!(ws.docs().len(), 1);
                assert_eq!(ws.docs()[0].title, "Getting Started");
                ws.summary.name.clone()
            }),
            "Demo Workspace"
        );
        assert!(read_first_page(&mut rt, 1).contains("Welcome to AFFiNE!"));
        let mut docs = Vec::new();
        for (tap_id, text) in [(2, "Friday"), (3, "Second 本地")] {
            tap(&mut rt, tap_id, "mobile.tab.new_page");
            focus_page_text(&mut rt);
            rt.commit_text_utf16(&units(text), 1);
            docs.push((
                with_shell(&mut rt, |s| s.state.page_doc_id().unwrap().to_owned()),
                text.to_owned(),
            ));
            back_to_home(&mut rt);
        }
        assert!(rt.flush_shell_workspace() > 0);
        drop(rt);
        for pass in 0..2 {
            let mut rt = open();
            assert_eq!(mount_first(&mut rt, &files.0), id);
            assert_eq!(
                with_shell(&mut rt, |s| s.state.active_workspace().docs().len()),
                3
            );
            for (doc, text) in &mut docs {
                assert!(rt.open_shell_url(&format!("affine://workspace/{id}/{doc}")));
                let _ = rt.render_frame();
                focus_page_text(&mut rt);
                assert_eq!(&String::from_utf16_lossy(&rt.utf16_text()), text);
                if pass == 0 {
                    rt.commit_text_utf16(&units("!"), 1);
                    *text = String::from_utf16_lossy(&rt.utf16_text());
                    assert!(text.contains('!'));
                }
                back_to_home(&mut rt);
            }
            if pass == 0 {
                assert!(rt.flush_shell_workspace() > 0);
            }
        }
    }

    #[test]
    fn first_workspace_failed_mount_refuses_edits_and_retries_the_same_id() {
        let files = PrivateFiles::new();
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .unwrap();
        assert!(!mount(&mut rt, &files.0, &["missing"], 1));
        assert!(with_shell(&mut rt, |s| s.create_doc_action(None, 0.0)).is_empty());
        assert!(
            !files
                .0
                .join("workspaces/workspace/local/missing.db")
                .exists()
        );
        create_empty_stores(&files.0, &["missing"]);
        assert!(mount(&mut rt, &files.0, &["missing"], 2));
        write_page(&mut rt, 1, "Recovered");
        assert!(rt.flush_shell_workspace() > 0);
    }

    #[test]
    fn first_workspace_share_stays_bound_to_the_last_explicit_mount_across_restarts() {
        let files = PrivateFiles::new();
        let base = &files.0;
        crate::datastore::update_file_string(
            &crate::datastore::auth_datastore_path(base),
            crate::datastore::AUTH_INSTALLATION_ID_KEY,
            "installation",
        )
        .unwrap();
        let fresh = crate::first_workspace::incoming_share_scope(base).unwrap();
        create_empty_stores(base, &["ws-a", "ws-b"]);
        assert!(crate::first_workspace::incoming_share_scope(base).is_none());
        let open = || {
            let mut rt =
                AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                    .unwrap();
            assert!(mount(&mut rt, base, &["ws-a", "ws-b"], 10));
            rt
        };
        let mut writer = open();
        assert!(writer.share_destination(base, &fresh).is_none());
        let a = crate::first_workspace::incoming_share_scope(base).unwrap();
        with_shell(&mut writer, |s| s.state.select_workspace(1, 2.0));
        let b = crate::first_workspace::incoming_share_scope(base).unwrap();
        drop(writer);
        let mut reader = open();
        assert!(reader.share_destination(base, &a).is_none());
        assert_eq!(
            reader.share_destination(base, &b).as_deref(),
            Some("workspace:local:ws-b")
        );
    }

    #[test]
    fn shell_workspaces_switch_tick_and_restore_through_one_store_owner() {
        let base =
            std::env::temp_dir().join(format!("affine-android-shell-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        create_empty_stores(&base, &["ws-a", "ws-b"]);
        let mut writer =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        assert!(mount(&mut writer, &base, &["ws-a", "ws-b"], 10));
        assert!(
            !mount(&mut writer, &base, &["ws-a", "ws-b"], 11),
            "one mount per shell"
        );
        let _ = writer.render_frame();
        assert_eq!(mounted_id(&writer).as_deref(), Some("ws-a"));
        assert!(
            node_center(&writer, "mobile.home.doc.").is_none(),
            "no showcase rows"
        );
        let listed = with_shell(&mut writer, |s| s.state.workspace_store.len());
        assert_eq!(listed, 2, "every allowlisted workspace is listed");

        write_page(&mut writer, 1, "Durable A");
        // One second of scheduler time runs the shell's sync tick, which commits page A.
        writer
            .dispatcher
            .advance_test_clock(std::time::Duration::from_millis(1_100));
        while completed_ticks(&writer) == 0 {
            let _ = writer.drain_tasks();
            std::thread::yield_now();
        }

        // Switching commits A, closes its store, drops its cached pages, and mounts B.
        with_shell(&mut writer, |s| s.state.select_workspace(1, 2.0));
        assert_eq!(mounted_id(&writer).as_deref(), Some("ws-b"));
        let a_cached = with_shell(&mut writer, |s| {
            s.state.workspace_store[0].doc_crdt_updates().len()
        });
        assert_eq!(a_cached, 0, "the switch frees the pages of A");
        write_page(&mut writer, 2, "Durable B");
        assert!(writer.flush_shell_workspace() > 0, "flush commits page B");
        assert_eq!(writer.flush_shell_workspace(), 0, "nothing stays pending");
        drop(writer);

        // A restart mounts B, the workspace of the last session, and decodes no page.
        let mut reader =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("reader shell");
        assert!(mount(&mut reader, &base, &["ws-a", "ws-b"], 20));
        let _ = reader.render_frame();
        assert_eq!(mounted_id(&reader).as_deref(), Some("ws-b"));
        assert_eq!(loaded_pages(&reader), 0, "a cold mount decodes no page");
        assert_eq!(read_first_page(&mut reader, 30), "Durable B");
        assert_eq!(
            loaded_pages(&reader),
            1,
            "opening a page loads only that page"
        );
        with_shell(&mut reader, |s| s.state.select_workspace(0, 3.0));
        assert_eq!(mounted_id(&reader).as_deref(), Some("ws-a"));
        assert_eq!(
            read_first_page(&mut reader, 31),
            "Durable A",
            "the tick committed A"
        );
        drop(reader);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shell_share_ingest_writes_through_the_mounted_workspace_and_keeps_the_open_page_edit() {
        use affine_store::share_ingest::{
            ShareIngestRequest, SharePayloadKind, ingest_share_item_into_sqlite,
        };
        let base =
            std::env::temp_dir().join(format!("affine-android-shell-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        create_empty_stores(&base, &["ws-share"]);
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        assert!(mount(&mut rt, &base, &["ws-share"], 10));
        let _ = rt.render_frame();
        // An edit in the open page that no tick or flush committed yet.
        tap(&mut rt, 1, "mobile.tab.new_page");
        focus_page_text(&mut rt);
        rt.commit_text_utf16(&units("In flight"), 1);
        // The share intent writes a page while the shell's store is detached, then the shell
        // mounts it again and lists the page.
        let request = ShareIngestRequest {
            share_id: "share-1".into(),
            import_attempt_id: "attempt-1".into(),
            doc_id: "doc-shared".into(),
            kind: SharePayloadKind::Text,
            title: "Shared note".into(),
            text_or_url: "From the share sheet".into(),
            secondary_text: String::new(),
            tag_ids: Vec::new(),
            collection_id: None,
            attachments: Vec::new(),
            client_id: 0,
            now_ms: 1_764_000_000_500,
        };
        let ingested = rt.write_shell_workspace("ws-share", |db_path, runtime| {
            runtime
                .block_on(ingest_share_item_into_sqlite(
                    db_path,
                    "ws-share",
                    &request,
                    &[],
                ))
                .is_ok()
        });
        assert_eq!(ingested, Some(true));
        assert_eq!(
            rt.write_shell_workspace("ws-other", |_, _| ()),
            None,
            "only the shown local workspace takes writes"
        );
        let titles = with_shell(&mut rt, |s| {
            s.state
                .active_workspace()
                .docs()
                .iter()
                .map(|d| d.title.clone())
                .collect::<Vec<_>>()
        });
        assert!(titles.iter().any(|t| t == "Shared note"), "{titles:?}");
        assert_eq!(rt.shell_route(), 5, "the page stays open");
        focus_page_text(&mut rt);
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), "In flight");
        let MobileRoute::Page(page_id) = with_shell(&mut rt, |s| s.state.route.clone()) else {
            panic!("the page stays open");
        };
        drop(rt);
        // No tick or flush ran after the share write, so the stored edit is the one that the shell
        // committed before the share write.
        let check = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("check runtime");
        let stored = check.block_on(async {
            let store =
                affine_client::SqliteWorkspaceStore::open(&base, "workspace", "local", "ws-share")
                    .await
                    .expect("store");
            let doc = store.storage().get_doc(&page_id).await.expect("page");
            store.close().await;
            doc.map(|record| record.bin).unwrap_or_default()
        });
        assert!(
            stored.windows(9).any(|w| w == b"In flight"),
            "the edit reached SQLite before the share write"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shell_links_open_pages_readers_and_invites_and_wait_for_the_mount() {
        // The anonymous reader uses the active cloud runtime. Keep other tests out.
        let _guard = crate::cloud::active_cloud_test_guard();
        let base =
            std::env::temp_dir().join(format!("affine-android-shell-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        create_empty_stores(&base, &["ws-link"]);
        let mut writer =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("writer shell");
        assert!(mount(&mut writer, &base, &["ws-link"], 10));
        let _ = writer.render_frame();
        write_page(&mut writer, 1, "Linked page");
        assert!(writer.flush_shell_workspace() > 0);
        let doc_id = with_shell(&mut writer, |s| {
            s.state.active_workspace().docs()[0].id.clone()
        });
        drop(writer);

        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        let _ = rt.render_frame();
        for url in [
            "affine://authentication?method=oauth&payload=%7B%7D",
            "affine://share-inbox",
            "affine://workspace/..%2Fws-link/doc",
            "file:///etc/passwd",
        ] {
            assert!(!rt.open_shell_url(url), "{url}");
        }
        // A workspace link waits for the mount, then opens its page.
        assert!(rt.open_shell_url(&format!("affine://workspace/ws-link/{doc_id}")));
        assert_eq!(rt.shell_route(), 1);
        assert!(!mount(&mut rt, &base, &[], 19));
        assert_eq!(rt.shell_route(), 1);
        assert_eq!(rt.shell.as_ref().unwrap().pending_links.len(), 1);
        assert!(rt.open_shell_url(&format!("affine://workspace/ws-link/{doc_id}")));
        assert_eq!(rt.shell.as_ref().unwrap().pending_links.len(), 2);
        assert!(mount(&mut rt, &base, &["ws-link"], 20));
        let _ = rt.render_frame();
        assert_eq!(rt.shell_route(), 5, "the link opened its page");
        focus_page_text(&mut rt);
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), "Linked page");
        back_to_home(&mut rt);
        // A link to a workspace that the shell does not list opens nothing on its own.
        assert!(!rt.open_shell_url("affine://workspace/ws-other/doc"));

        // A share link reads the published page; the reader holds no workspace session.
        assert!(rt.open_shell_url("affine://share/ws-pub/doc-pub"));
        let address = with_shell(&mut rt, |s| {
            s.public_doc_viewer().map(|v| {
                (
                    v.address.origin.as_str().to_owned(),
                    v.address.doc_id.clone(),
                )
            })
        });
        let official = with_shell(&mut rt, |s| s.state.cloud.official_cloud_url().to_owned());
        assert_eq!(address, Some((official, "doc-pub".to_owned())));
        with_shell(&mut rt, MobileShellView::close_public_doc);

        // An invitation without a signed-in account waits in its sheet for a sign-in.
        assert!(rt.open_shell_url("affine://invite/tok-1"));
        let pending = with_shell(&mut rt, |s| {
            (
                s.state.active_sheet,
                s.state.collab.invite.as_ref().map(|p| p.preview.is_none()),
            )
        });
        assert_eq!(pending, (MobileSheet::InviteAccept, Some(true)));
        assert_eq!(
            mounted_id(&rt).as_deref(),
            Some("ws-link"),
            "links switch no account"
        );
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn android_shell_signs_in_to_the_android_official_server() {
        use affine_client::{PlatformKind, official_cloud_base_url};
        let rt = AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
            .expect("shell runtime");
        let shell = rt.root.shell().expect("shell");
        let (platform, channel, url) = rt
            .app
            .update(|cx| {
                shell.read_with(cx, |s, _| {
                    let cloud = &s.state.cloud;
                    (
                        cloud.registry.platform(),
                        cloud.release_channel,
                        cloud.official_cloud_url().to_owned(),
                    )
                })
            })
            .expect("shell state");
        assert_eq!(platform, PlatformKind::Android);
        assert_eq!(url, official_cloud_base_url(PlatformKind::Android, channel));
        assert_ne!(url, official_cloud_base_url(PlatformKind::Ios, channel));
    }

    fn sign_in_and_list_cloud_notebook(rt: &mut AndroidEditorRuntime) {
        let account = affine_store::AccountScope {
            origin: affine_store::CanonicalOrigin::parse("https://app.affine.pro").expect("origin"),
            user_id: "alice".into(),
        };
        with_shell(rt, |s| {
            s.state
                .register_signed_in_account(account.clone(), "lin@example.com", "Cloud", 0.0);
            s.state.cloud.active_account = Some(account);
            s.state
                .workspace_store
                .push(affine_mobile::WorkspaceData::empty(
                    affine_client::Scope::new("alice", "https://app.affine.pro", "cloud-notebook"),
                    affine_mobile::WorkspaceSummary {
                        id: "cloud-notebook".into(),
                        name: "Cloud Notebook".into(),
                        doc_count: 0,
                        is_cloud: true,
                    },
                    affine_mobile::Locale::En,
                ));
        });
    }

    #[test]
    fn first_workspace_empty_probe_keeps_the_cloud_restore_before_and_after_its_catalog_arrives() {
        let _guard = crate::cloud::active_cloud_test_guard();
        let files = PrivateFiles::new();
        let workspaces = files.0.join("workspaces");
        std::fs::create_dir(&workspaces).unwrap();
        let active = workspaces.join("shell-active-workspace.json");
        std::fs::write(
            &active,
            r#"{"space_id":"cloud-notebook","account":["https://app.affine.pro","alice"]}"#,
        )
        .unwrap();
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .unwrap();
        assert!(!mount(&mut rt, &files.0, &[], 10));
        assert!(bootstrap(&files.0, FRESH, true).is_err());
        assert!(with_shell(&mut rt, |s| s.create_doc_action(None, 0.0)).is_empty());
        sign_in_and_list_cloud_notebook(&mut rt);
        rt.sync_shell_workspace();
        assert_eq!(mounted_id(&rt).as_deref(), Some("cloud-notebook"));
        let restored = std::fs::read(&active).unwrap();
        assert!(bootstrap(&files.0, FRESH, false).is_err());
        assert!(!mount(&mut rt, &files.0, &[], 20));
        assert_eq!(mounted_id(&rt).as_deref(), Some("cloud-notebook"));
        assert_eq!(std::fs::read(active).unwrap(), restored);
        assert!(!workspaces.join("workspace/local").exists());
    }

    #[test]
    fn shell_mounts_a_cloud_workspace_offline_and_restores_it_once_the_catalog_lists_it() {
        // No cloud runtime runs while this test does.
        let _guard = crate::cloud::active_cloud_test_guard();
        let base =
            std::env::temp_dir().join(format!("affine-android-shell-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        create_empty_stores(&base, &["ws-local"]);
        // A cloud workspace that the catalog lists mounts through the production binder without
        // a running cloud runtime and keeps its edits.
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        assert!(mount(&mut rt, &base, &["ws-local"], 10));
        sign_in_and_list_cloud_notebook(&mut rt);
        with_shell(&mut rt, |s| s.state.select_workspace(1, 20.0));
        rt.sync_shell_workspace();
        assert_eq!(mounted_id(&rt).as_deref(), Some("cloud-notebook"));
        write_page(&mut rt, 1, "Cloud page");
        assert!(
            rt.flush_shell_workspace() > 0,
            "the cloud page reaches SQLite"
        );
        drop(rt);
        // Two restarts before the catalog arrives show the local workspace and keep the choice.
        for now_ms in [30, 40] {
            let mut rt =
                AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                    .expect("shell runtime");
            assert!(mount(&mut rt, &base, &["ws-local"], now_ms));
            assert_eq!(mounted_id(&rt).as_deref(), Some("ws-local"));
            drop(rt);
        }
        // Once the catalog lists it, the cloud workspace mounts again and decodes no page.
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        assert!(mount(&mut rt, &base, &["ws-local"], 50));
        sign_in_and_list_cloud_notebook(&mut rt);
        rt.sync_shell_workspace();
        assert_eq!(mounted_id(&rt).as_deref(), Some("cloud-notebook"));
        assert_eq!(loaded_pages(&rt), 0, "a restored mount decodes no page");
        assert_eq!(read_first_page(&mut rt, 2), "Cloud page");
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shell_workspace_links_open_their_page_in_the_view_mode_of_the_link() {
        use affine_mobile::state::DocMode;
        let base =
            std::env::temp_dir().join(format!("affine-android-shell-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        create_empty_stores(&base, &["ws-link"]);
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        assert!(mount(&mut rt, &base, &["ws-link"], 10));
        write_page(&mut rt, 1, "A local notebook page");
        let id = with_shell(&mut rt, |s| s.state.active_workspace().docs()[0].id.clone());
        for (query, mode) in [("page", DocMode::Page), ("edgeless", DocMode::Edgeless)] {
            assert!(rt.open_shell_url(&format!("affine://workspace/ws-link/{id}?mode={query}")));
            assert_eq!(rt.shell_route(), 5, "{query}");
            let shown = with_shell(&mut rt, |s| s.state.page_view_mode(&id));
            assert_eq!(shown, mode, "{query}");
            back_to_home(&mut rt);
        }
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shell_new_mounts_anonymous_public_reader_with_zero_startup_requests() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use affine_client::remote::PublicDocViewMode;
        use affine_mobile::PublicReaderPhase;
        use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};

        use crate::cloud::{
            CloudConfig, CloudRuntime, HostCallKind, HostReply, active_cloud_test_guard,
        };

        let _guard = active_cloud_test_guard();
        // Anonymous startup with no signed-in account and no CloudRuntime panics nowhere.
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        let _ = rt.render_frame();
        assert_eq!(rt.shell_route(), 1);

        // Start CloudRuntime AFTER new_shell to exercise real late-binding through active_slot().
        let dir = std::env::temp_dir().join(format!(
            "affine-android-shell-public-reader-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cloud = CloudRuntime::start(CloudConfig {
            installation_id: "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d".into(),
            device_name: Some("Pixel".into()),
            files_dir: dir.clone(),
        })
        .expect("cloud runtime");
        assert!(
            cloud.host().try_next().is_none(),
            "starting cloud runtime after new_shell sends zero startup requests"
        );

        let mut page = PageDocSession::new("doc-pub", 1).expect("page session");
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Published Notes".into(),
            },
            None,
            None,
            1,
        )
        .expect("page root");
        let update_v1 = page.encode_update_v1().expect("encode v1");

        let host_calls = cloud.host().clone();
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = requests.clone();
        let (answered_tx, answered_rx) = std::sync::mpsc::channel();
        let responder = std::thread::spawn(move || {
            while let Some((id, kind)) = host_calls.next() {
                if let HostCallKind::Http { headers, url, .. } = kind {
                    counter.fetch_add(1, Ordering::Relaxed);
                    assert!(
                        headers
                            .iter()
                            .all(|(k, _)| !k.eq_ignore_ascii_case("authorization")
                                && !k.eq_ignore_ascii_case("cookie")),
                        "anonymous public doc fetch must carry zero credentials: {headers:?}"
                    );
                    let reply = if url.ends_with("/root-doc") {
                        HostReply {
                            status: 404,
                            headers: Vec::new(),
                            body: br#"{"name":"DOC_NOT_FOUND"}"#.to_vec(),
                        }
                    } else {
                        HostReply {
                            status: 200,
                            headers: vec![("publish-mode".into(), "page".into())],
                            body: update_v1.clone(),
                        }
                    };
                    host_calls.complete(id, reply);
                    let _ = answered_tx.send(());
                }
            }
        });

        let shell = rt.root.shell().expect("shell");
        let opened = rt
            .app
            .update(|cx| {
                shell.update(cx, |s, _, cx| {
                    s.open_public_doc_url("https://app.affine.pro/workspace/ws-pub/doc-pub", cx)
                })
            })
            .expect("open url");
        assert!(opened);

        // Two deterministic HTTP round-trips: doc update, then optional root-doc.
        for _ in 0..2 {
            let _ = rt.drain_tasks();
            answered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("http reply");
        }
        let _ = rt.drain_tasks();

        let phase = rt
            .app
            .update(|cx| shell.read_with(cx, |s, _| s.public_doc_viewer().map(|v| v.phase.clone())))
            .expect("phase");
        assert_eq!(
            phase,
            Some(PublicReaderPhase::Ready {
                title: "Published Notes".into(),
                mode: PublicDocViewMode::Page,
            })
        );
        assert_eq!(requests.load(Ordering::Relaxed), 2);

        cloud.close();
        responder.join().expect("responder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shell_export_sheet_offers_png_beside_markdown_and_pdf() {
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        let files = PrivateFiles::new();
        mount_first(&mut rt, &files.0);
        let _ = rt.render_frame();
        tap(&mut rt, 1, "mobile.home.doc.");
        assert_eq!(rt.shell_route(), 5);
        open_sheet(&mut rt, MobileSheet::Export);
        assert_eq!(active_sheet(&rt), Some(MobileSheet::Export));
        for format in ["markdown", "png", "pdf"] {
            let id = format!("mobile.sheet.export.{format}");
            assert!(node_center(&rt, &id).is_some(), "{id}");
        }
    }

    #[test]
    fn opened_window_is_the_last_shown_window_and_never_a_hidden_capture() {
        use ui::{PlatformWindow, WindowBounds, WindowOptions, point, px, size};
        let rt = AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
            .expect("shell runtime");
        // The shell window opens after an earlier shown window, then a capture opens hidden.
        let open = |width: f32, show: bool| {
            let bounds = ui::Bounds::new(point(px(0.0), px(0.0)), size(px(width), px(200.0)));
            rt.app
                .update(|cx| {
                    cx.open_window(
                        WindowOptions {
                            show,
                            focus: show,
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            ..WindowOptions::default()
                        },
                        |_, cx| cx.new(|_| ui::EmptyView),
                    )
                })
                .expect("window")
        };
        let shell = open(360.0, true);
        let capture = open(320.0, false);
        let opened = rt.platform.opened_window().expect("opened window");
        assert_eq!(f32::from(opened.bounds().size.width), 360.0);
        let image = rt
            .app
            .update(|cx| capture.update(cx, |_, window, _| window.render_to_image()));
        assert!(
            matches!(image, Ok(Err(_))),
            "the test platform has no renderer to read back"
        );
        for window in [capture.into(), shell.into()] {
            let window: ui::AnyWindowHandle = window;
            let _ = rt
                .app
                .update(|cx| window.update(cx, |_, window, _| window.remove_window()));
        }
    }

    #[test]
    fn contributed_sheet_child_input_receives_text_ime_and_keys_while_non_text_sheets_block() {
        use std::{cell::RefCell, ops::Range, rc::Rc};

        use affine_mobile::contributions::{
            ContributedPresentation, ContributedSheet, SheetHandle, WindowContributions,
        };
        use ui::{
            Bounds, ElementInputHandler, EntityInputHandler, FocusHandle, InteractiveElement,
            IntoElement, KeyDownEvent, ParentElement, Pixels, Point, Render, Styled,
            UTF16Selection, Window, canvas, div, px,
        };

        struct ChildInputView {
            focus: FocusHandle,
            text: Rc<RefCell<String>>,
            marked: Rc<RefCell<Option<Range<usize>>>>,
            key_downs: Rc<RefCell<Vec<String>>>,
        }

        impl EntityInputHandler for ChildInputView {
            fn text_for_range(
                &mut self,
                range: Range<usize>,
                adjusted: &mut Option<Range<usize>>,
                _: &mut Window,
                _: &mut Context<Self>,
            ) -> Option<String> {
                let text = self.text.borrow();
                let units: Vec<u16> = text.encode_utf16().collect();
                let start = range.start.min(units.len());
                let end = range.end.min(units.len()).max(start);
                *adjusted = Some(start..end);
                Some(String::from_utf16_lossy(&units[start..end]))
            }

            fn selected_text_range(
                &mut self,
                _: bool,
                _: &mut Window,
                _: &mut Context<Self>,
            ) -> Option<UTF16Selection> {
                let len = self.text.borrow().encode_utf16().count();
                Some(UTF16Selection {
                    range: len..len,
                    reversed: false,
                })
            }

            fn marked_text_range(
                &self,
                _: &mut Window,
                _: &mut Context<Self>,
            ) -> Option<Range<usize>> {
                self.marked.borrow().clone()
            }

            fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
                *self.marked.borrow_mut() = None;
                cx.notify();
            }

            fn replace_text_in_range(
                &mut self,
                range: Option<Range<usize>>,
                new_text: &str,
                _: &mut Window,
                cx: &mut Context<Self>,
            ) {
                let mut text = self.text.borrow_mut();
                let mut units: Vec<u16> = text.encode_utf16().collect();
                let replace = range
                    .or_else(|| self.marked.borrow().clone())
                    .unwrap_or(units.len()..units.len());
                let start = replace.start.min(units.len());
                let end = replace.end.min(units.len()).max(start);
                units.splice(start..end, new_text.encode_utf16());
                *text = String::from_utf16_lossy(&units);
                *self.marked.borrow_mut() = None;
                cx.notify();
            }

            fn replace_and_mark_text_in_range(
                &mut self,
                range: Option<Range<usize>>,
                new_text: &str,
                _: Option<Range<usize>>,
                _: &mut Window,
                cx: &mut Context<Self>,
            ) {
                let mut text = self.text.borrow_mut();
                let mut units: Vec<u16> = text.encode_utf16().collect();
                let replace = range
                    .or_else(|| self.marked.borrow().clone())
                    .unwrap_or(units.len()..units.len());
                let start = replace.start.min(units.len());
                let end = replace.end.min(units.len()).max(start);
                let inserted: Vec<u16> = new_text.encode_utf16().collect();
                let mark_end = start + inserted.len();
                units.splice(start..end, inserted);
                *text = String::from_utf16_lossy(&units);
                *self.marked.borrow_mut() = (start < mark_end).then_some(start..mark_end);
                cx.notify();
            }

            fn bounds_for_range(
                &mut self,
                _: Range<usize>,
                bounds: Bounds<Pixels>,
                _: &mut Window,
                _: &mut Context<Self>,
            ) -> Option<Bounds<Pixels>> {
                Some(bounds)
            }

            fn character_index_for_point(
                &mut self,
                _: Point<Pixels>,
                _: &mut Window,
                _: &mut Context<Self>,
            ) -> Option<usize> {
                Some(self.text.borrow().encode_utf16().count())
            }
        }

        impl Render for ChildInputView {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let focus = self.focus.clone();
                let entity = cx.entity().clone();
                div()
                    .id("contrib.child.input")
                    .track_focus(&self.focus)
                    .w_full()
                    .h(px(48.0))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        this.key_downs
                            .borrow_mut()
                            .push(event.keystroke.key.clone());
                        if event.keystroke.key == "backspace" {
                            this.text.borrow_mut().pop();
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, (), window, cx| {
                                window.handle_input(
                                    &focus,
                                    ElementInputHandler::new(bounds, entity.clone()),
                                    cx,
                                );
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
            }
        }

        struct PlainOverlayView;
        impl Render for PlainOverlayView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w_full().h(px(48.0))
            }
        }

        thread_local! {
            static SHEETS: RefCell<Option<SheetHandle>> = const { RefCell::new(None) };
            static CHILD_FOCUS: RefCell<Option<FocusHandle>> = const { RefCell::new(None) };
            static CHILD_TEXT: RefCell<Rc<RefCell<String>>> = RefCell::new(Rc::new(RefCell::new(String::new())));
            static CHILD_KEYS: RefCell<Rc<RefCell<Vec<String>>>> = RefCell::new(Rc::new(RefCell::new(Vec::new())));
        }

        fn configure(slots: &mut WindowContributions<'_>) {
            for (id, presentation) in [
                ("contrib.text.sheet", ContributedPresentation::BottomSheet),
                ("contrib.text.full", ContributedPresentation::FullScreen),
                (
                    "contrib.text.dock",
                    ContributedPresentation::BottomDock {
                        captures_input: true,
                    },
                ),
            ] {
                slots.register_bottom_sheet(ContributedSheet {
                    id,
                    title: "Composer",
                    title_in: None,
                    takes_text: true,
                    presentation,
                    visible: None,
                    build: Rc::new(|_, _, cx| {
                        let text = CHILD_TEXT.with(|c| c.borrow().clone());
                        let key_downs = CHILD_KEYS.with(|c| c.borrow().clone());
                        let view = cx.new(|cx| {
                            let focus = cx.focus_handle();
                            CHILD_FOCUS.with(|c| *c.borrow_mut() = Some(focus.clone()));
                            ChildInputView {
                                focus,
                                text,
                                marked: Rc::new(RefCell::new(None)),
                                key_downs,
                            }
                        });
                        view.into()
                    }),
                });
            }
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.plain",
                title: "Info",
                title_in: None,
                takes_text: false,
                presentation: ContributedPresentation::BottomSheet,
                visible: None,
                build: Rc::new(|_, _, cx| cx.new(|_| PlainOverlayView).into()),
            });
            SHEETS.with(|c| *c.borrow_mut() = Some(slots.sheets()));
        }

        let mut launch = launch();
        launch.configure = Some(configure);
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch)
                .expect("shell runtime");
        let files = PrivateFiles::new();
        mount_first(&mut rt, &files.0);
        let _ = rt.render_frame();
        tap(&mut rt, 1, "mobile.home.doc.");
        assert_eq!(rt.shell_route(), 5);
        focus_page_text(&mut rt);
        let page_before = rt.utf16_text();
        let sheets = SHEETS.with(|c| c.borrow().clone()).expect("sheet handle");

        for sheet_id in [
            "contrib.text.sheet",
            "contrib.text.full",
            "contrib.text.dock",
        ] {
            CHILD_TEXT.with(|c| c.borrow().borrow_mut().clear());
            CHILD_KEYS.with(|c| c.borrow().borrow_mut().clear());
            assert!(rt.app.update(|cx| sheets.open_bottom_sheet(sheet_id, cx)));
            let _ = rt.render_frame();
            let child_focus = CHILD_FOCUS
                .with(|c| c.borrow().clone())
                .expect("child focus");
            let shell = rt.root.shell().expect("shell");
            let search_is_focused = rt
                .app
                .update(|cx| {
                    shell.update(cx, |s, window, cx| {
                        window.focus(&child_focus, cx);
                        s.search_focus.is_focused(window)
                    })
                })
                .expect("focus child");
            assert!(
                !search_is_focused,
                "{sheet_id}: child input owns a distinct FocusHandle"
            );
            let _ = rt.render_frame();
            assert!(!rt.shell_blocks_text_input(), "{sheet_id}");
            assert!(rt.shell_search_focused(), "{sheet_id}");
            assert!(rt.wants_software_keyboard(), "{sheet_id}");

            rt.commit_text_utf16(&units("hi"), 1);
            rt.set_composing_text_utf16(&units("ni"), 1);
            assert_eq!(
                rt.composing_range().map(|(s, e)| e - s),
                Some(2),
                "{sheet_id}"
            );
            rt.commit_text_utf16(&units("好!"), 1);
            rt.delete_surrounding_text(1, 0);
            assert!(rt.dispatch_key_code(
                crate::editor_runtime::KEYCODE_ENTER,
                false,
                false,
                false
            ));
            assert_eq!(
                CHILD_TEXT.with(|c| c.borrow().borrow().clone()),
                "hi好",
                "{sheet_id}"
            );
            assert_eq!(
                CHILD_KEYS.with(|c| c.borrow().borrow().clone()),
                vec!["enter".to_string()],
                "{sheet_id}"
            );

            // Blurring the child input blocks text and hides the keyboard while the sheet is open.
            let _ = rt
                .app
                .update(|cx| shell.update(cx, |_, window, cx| window.blur(cx)));
            let _ = rt.render_frame();
            assert!(rt.shell_blocks_text_input(), "{sheet_id} blurred");
            assert!(!rt.wants_software_keyboard(), "{sheet_id} blurred");
            rt.commit_text_utf16(&units("LEAK"), 1);
            assert_eq!(
                CHILD_TEXT.with(|c| c.borrow().borrow().clone()),
                "hi好",
                "{sheet_id} blurred drops text"
            );

            assert!(rt.app.update(|cx| sheets.close_bottom_sheet(cx)));
            let _ = rt.render_frame();
        }

        // Ordinary contributed sheets without text input still block text input.
        assert!(
            rt.app
                .update(|cx| sheets.open_bottom_sheet("contrib.plain", cx))
        );
        let _ = rt.render_frame();
        assert!(rt.shell_blocks_text_input());
        assert!(!rt.wants_software_keyboard());
        rt.commit_text_utf16(&units("LEAK"), 1);
        assert!(rt.app.update(|cx| sheets.close_bottom_sheet(cx)));
        let _ = rt.render_frame();

        // Underlying page prose stayed untouched across every overlay.
        focus_page_text(&mut rt);
        assert_eq!(rt.utf16_text(), page_before);
    }
}
