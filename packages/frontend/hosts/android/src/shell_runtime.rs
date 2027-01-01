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

use affine_client::AccountAccess;
use affine_mobile::{
    BackOutcome, MobileBackCoordinator, MobileRoute, MobileSheet, MobileShellView, MobileTab,
    NativeSelectionUi, ThemePreference,
    host_sync_bridge::{
        DeepLink, HostSyncBridge, LocalWorkspace, open_reader_link, parse_deep_link,
    },
};
use affine_store::AccountScope;
use playground::{FormFactor, PlaygroundTheme};
use ui::{AppContext, Context};

use super::{
    editor_runtime::AndroidEditorRuntime,
    runtime_root::{LinkNavigation, PendingWorkspaceLink, RuntimeRoot, ShellHost},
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
            pending_link: None,
            catalog_changed: Default::default(),
        };
        let sink = host.a11y.clone();
        let catalog_changed = host.catalog_changed.clone();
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
                    shell.on_native_catalog_changed(move || catalog_changed.set(true));
                    shell.set_cloud_host(super::cloud::active_mobile_cloud_host());
                    shell.set_public_reader(super::cloud::active_public_doc_reader());
                    shell.set_stream_ports(std::rc::Rc::new(super::cloud::active_byte_stream_port));
                    shell.set_link_preview_ports(std::rc::Rc::new(
                        super::cloud::active_link_preview_port,
                    ));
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

    pub(crate) fn finish_native_export(
        &mut self,
        generation: u64,
        outcome: affine_mobile::ExportOutcome,
    ) {
        if let Some(shell) = self.root.shell() {
            let _ = self.app.update(|cx| {
                shell.update(cx, |s, _, cx| {
                    s.finish_native_export(generation, outcome, cx)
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

    /// `Some(true)` when a shell field or a contributed field with an input handler has focus,
    /// `Some(false)` when a sheet captures input without a field, and `None` when the shell
    /// takes no part in text input.
    fn shell_text_focus(&self) -> Option<bool> {
        let shell = self.root.shell()?;
        self.app
            .update(|cx| {
                shell.update(cx, |s, window, cx| match s.state.active_sheet {
                    MobileSheet::None => (s.state.route == MobileRoute::Search
                        && s.search_focus.is_focused(window))
                    .then_some(true),
                    // Focus on the overlay wrapper or on a control has no input handler.
                    MobileSheet::Contributed if !s.state.active_sheet_captures_input() => None,
                    MobileSheet::Contributed => Some(
                        self.window
                            .state
                            .borrow()
                            .input_handler
                            .as_ref()
                            .and_then(ui::PlatformInputHandler::focus_id)
                            .is_some_and(|focus| focus.is_focused(window))
                            && s.sheet_text_field_focused(window, cx),
                    ),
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
        let mut pending = host.pending_link.take();
        let mounted = !entries.is_empty()
            && self
                .with_shell_sync(|sync, s, _, cx| {
                    let first_mount = sync.mounted().is_none();
                    pending = pending.take().filter(|link| link.navigation.is_current(s));
                    let mounted = sync.mount(s, &entries, now_ms, cx).is_ok();
                    if first_mount
                        && mounted
                        && let Some(link) = &mut pending
                    {
                        link.navigation = LinkNavigation::of(s);
                    }
                    cx.notify();
                    mounted
                })
                .unwrap_or(false);
        if let Some(host) = self.shell.as_mut() {
            host.pending_link = pending;
            if !entries.is_empty() {
                host.catalog_changed.set(true);
            }
        }
        // A page that a link opened loads before the first frame shows it.
        self.sync_shell_workspace();
        self.window.request_frame_now();
        mounted
    }

    /// Mount the workspace that the shell selected, then load the page that it shows from
    /// SQLite before it renders.
    pub(crate) fn sync_shell_workspace(&mut self) {
        let Some(host) = self.shell.as_mut() else {
            return;
        };
        let mut pending = host.pending_link.take();
        let catalog_changed = host.catalog_changed.replace(false);
        let _ = self.with_shell_sync(|sync, s, now_ms, cx| {
            pending = pending.take().filter(|link| {
                link.navigation.is_current(s)
                    && link.account.as_ref().is_none_or(|(scope, epoch)| {
                        s.state.cloud.active_account.as_ref() == Some(scope)
                            && s.state.cloud.session_epoch_for(scope) == *epoch
                            && s.state.cloud.effective_access(scope) == AccountAccess::Active
                    })
            });
            let switched = sync.reconcile(s, now_ms, cx);
            let probe_finished = sync.mounted().is_some_and(|key| key.account.is_some())
                && s.finish_native_legacy_probe();
            if (catalog_changed || probe_finished)
                && let Some(link) = pending.take()
            {
                pending = Self::open_workspace_link(sync, s, link.link, now_ms, cx).1;
            }
            if sync.hydrate_shown_page(s, now_ms) || switched {
                cx.notify();
            }
        });
        if let Some(host) = self.shell.as_mut() {
            host.pending_link = pending;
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

    /// Whether a commit or a page load of the mounted workspace runs.
    #[cfg(feature = "host-jni")]
    pub(crate) fn has_pending_shell_work(&mut self) -> bool {
        self.with_shell_sync(|sync, s, _, _| sync.has_pending_work(s))
            .unwrap_or(false)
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

    /// Open an `affine://` or server link in the shell. A workspace link can wait for its list.
    /// Returns `false` for a URL that is not a shell link.
    pub(crate) fn open_shell_url(&mut self, url: &str) -> bool {
        let (Some(link), Some(shell)) = (parse_deep_link(url), self.root.shell()) else {
            return false;
        };
        let (opened, pending) = match link {
            link @ DeepLink::Workspace { .. } => {
                if self.shell.as_ref().is_some_and(|h| h.sync.is_some()) {
                    self.with_shell_sync(|sync, s, now_ms, cx| {
                        Self::open_workspace_link(sync, s, link, now_ms, cx)
                    })
                    .unwrap_or((false, None))
                } else {
                    self.app
                        .update(|cx| {
                            shell.read_with(cx, |s, _| {
                                (true, Some(PendingWorkspaceLink::new(link, s)))
                            })
                        })
                        .unwrap_or((false, None))
                }
            }
            link => {
                let opened = self
                    .app
                    .update(|cx| {
                        shell.update(cx, |s, _, cx| {
                            let opened = open_reader_link(s, link, cx);
                            cx.notify();
                            opened
                        })
                    })
                    .unwrap_or(false);
                (opened, None)
            }
        };
        if opened && let Some(host) = self.shell.as_mut() {
            host.pending_link = pending;
        }
        self.sync_shell_workspace();
        self.window.request_frame_now();
        opened
    }

    fn open_workspace_link(
        sync: &mut HostSyncBridge,
        shell: &mut MobileShellView,
        link: DeepLink,
        now_ms: i64,
        cx: &mut Context<MobileShellView>,
    ) -> (bool, Option<PendingWorkspaceLink>) {
        if let DeepLink::Workspace { origin, .. } = &link {
            let mounted = sync.mounted();
            let waiting_for_probe = !mounted.is_some_and(|key| key.account.is_some())
                && shell.native_legacy_probe_pending(origin.as_ref());
            if !waiting_for_probe && sync.lists_workspace_link(shell, &link) {
                return (sync.open_deep_link(shell, link, now_ms, cx), None);
            }
            let waiting_for_mount = origin.is_none()
                && shell.native_local_catalog_ready().map_or_else(
                    || mounted.is_none() && !shell.native_account_restore_settled(),
                    |ready| !ready,
                );
            if waiting_for_probe
                || waiting_for_mount
                || shell.native_catalog_pending(origin.as_ref())
            {
                return (true, Some(PendingWorkspaceLink::new(link, shell)));
            }
            if mounted.is_some() && origin.is_some() {
                return (sync.open_deep_link(shell, link, now_ms, cx), None);
            }
        }
        (open_reader_link(shell, link, cx), None)
    }
}

impl PendingWorkspaceLink {
    fn new(link: DeepLink, shell: &MobileShellView) -> Self {
        let account = link_account(shell, &link);
        Self {
            link,
            navigation: LinkNavigation::of(shell),
            account,
        }
    }
}

fn link_account(shell: &MobileShellView, link: &DeepLink) -> Option<(AccountScope, Option<u64>)> {
    let DeepLink::Workspace { origin, .. } = link else {
        return None;
    };
    let cloud = &shell.state.cloud;
    let scope = cloud.active_account.as_ref()?;
    let origin = origin.as_ref().map_or_else(
        || cloud.official_cloud_url(),
        affine_store::CanonicalOrigin::as_str,
    );
    (scope.origin.as_str() == origin && cloud.effective_access(scope) == AccountAccess::Active)
        .then(|| (scope.clone(), cloud.session_epoch_for(scope)))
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

    /// Whether the editor shows the page of the route and the mounted session holds that page.
    fn page_is_ready(rt: &AndroidEditorRuntime) -> bool {
        rt.app.update(|cx| {
            let Some(id) = rt
                .root
                .editor(cx)
                .and_then(|editor| editor.read(cx).active_doc_id().map(str::to_owned))
            else {
                return false;
            };
            rt.root.shell().is_none_or(|shell| {
                shell
                    .read_with(cx, |s, _| {
                        s.workspace_bridge()
                            .is_none_or(|bridge| bridge.session().is_doc_loaded(&id))
                    })
                    .unwrap_or(false)
            })
        })
    }

    /// Run the shell until the shown page has its stored content, then focus its text.
    fn focus_page_text(rt: &mut AndroidEditorRuntime) {
        /// Far more frames than a load on a busy machine takes.
        const MAX_FRAMES: usize = 200_000;
        let ready = (0..MAX_FRAMES).any(|_| {
            page_is_ready(rt) || {
                let _ = rt.drain_tasks();
                let _ = rt.render_frame();
                std::thread::yield_now();
                false
            }
        });
        if !ready {
            let state = rt.app.update(|cx| {
                let editor = rt.root.editor(cx);
                let shown = editor.and_then(|e| e.read(cx).active_doc_id().map(str::to_owned));
                let shell = rt.root.shell().map(|shell| {
                    shell.read_with(cx, |shell, _| format!("{:?}", shell.state.route))
                });
                format!("editor page {shown:?}, shell route {shell:?}")
            });
            panic!("the page is not ready after {MAX_FRAMES} frames: {state}");
        }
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
    fn new_page_tap_with_event_timestamp_survives_slow_scheduler_clock() {
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        with_shell(&mut rt, |shell| {
            let locale = shell.state.locale();
            let theme = shell.state.resolved_theme();
            let date = &shell.state.today_date;
            shell.state.workspace_store =
                affine_mobile::seed_showcase_state(locale, theme, date).workspace_store;
        });
        assert_eq!(rt.shell_route(), 1, "launch shows Home");

        let (x, y) = node_center(&rt, "mobile.tab.new_page").expect("new_page node");
        rt.dispatch_touch_at(10, 0, x, y, Some(10_000));
        rt.dispatcher
            .advance_test_clock(std::time::Duration::from_millis(600));
        rt.dispatch_touch_at(10, 2, x, y, Some(10_016));
        let _ = rt.render_frame();
        assert_eq!(
            rt.shell_route(),
            5,
            "16 ms event-timestamped tap must open Page even after a 600 ms scheduler stall"
        );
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

    /// Commit the edits of the shown workspace. A tick that a page load started can commit them
    /// first, and then this flush writes no row. A failed write is negative.
    fn commit_pages(rt: &mut AndroidEditorRuntime) {
        let rows = rt.flush_shell_workspace();
        assert!(rows >= 0, "the flush failed: {rows}");
        assert_eq!(rt.flush_shell_workspace(), 0, "nothing stays pending");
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
            for (before, after) in [(1, 0), (0, 1)] {
                rt.delete_surrounding_text(before, after);
                assert!(!rt.delete_surrounding_text_in_code_points(before, after));
            }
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
                assert_eq!(ws.docs().len(), 2);
                assert!(
                    ws.docs()
                        .iter()
                        .any(|d| d.title.starts_with("Getting Started"))
                );
                assert!(
                    ws.docs()
                        .iter()
                        .any(|d| d.title.starts_with("How to use folder and Tags"))
                );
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
        commit_pages(&mut rt);
        drop(rt);
        for pass in 0..2 {
            let mut rt = open();
            assert_eq!(mount_first(&mut rt, &files.0), id);
            assert_eq!(
                with_shell(&mut rt, |s| s.state.active_workspace().docs().len()),
                4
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
                commit_pages(&mut rt);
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
        commit_pages(&mut rt);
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
        commit_pages(&mut writer);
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
        commit_pages(&mut writer);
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
        assert!(rt.shell.as_ref().unwrap().pending_link.is_some());
        assert!(rt.open_shell_url(&format!("affine://workspace/ws-link/{doc_id}")));
        assert!(rt.shell.as_ref().unwrap().pending_link.is_some());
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

    const SELF_HOSTED_TEST_SERVER_ID: &str = "test-server";

    fn sign_in_and_list_cloud_notebook(rt: &mut AndroidEditorRuntime, origin: &str) {
        let account = affine_store::AccountScope {
            origin: affine_store::CanonicalOrigin::parse(origin).expect("origin"),
            user_id: "alice".into(),
        };
        with_shell(rt, |s| {
            if origin != s.state.cloud.official_cloud_url() {
                s.state
                    .cloud
                    .registry
                    .add_self_hosted_server(SELF_HOSTED_TEST_SERVER_ID, origin, None)
                    .unwrap();
                s.persist_native_servers();
            }
            s.state
                .register_signed_in_account(account.clone(), "lin@example.com", "Cloud", 0.0);
            s.state.cloud.active_account = Some(account);
            s.state
                .workspace_store
                .push(affine_mobile::WorkspaceData::empty(
                    affine_client::Scope::new("alice", origin, "cloud-notebook"),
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

    fn seed_link_local_store(base: &Path) {
        TokioStoreRuntime::new().unwrap().block_on(async {
            let store =
                affine_client::SqliteWorkspaceStore::open(base, "workspace", "local", "ws-local")
                    .await
                    .unwrap();
            let mut root = affine_store::workspace_db::WorkspaceRootDoc::new("ws-local", 1);
            let update = root.initialize_meta().unwrap().unwrap();
            store
                .storage()
                .push_update("ws-local", update, 1)
                .await
                .unwrap();
            store.close().await;
        });
    }

    #[test]
    fn shell_cold_https_links_keep_the_legacy_origin_and_ignore_an_unavailable_preference() {
        use affine_legacy_import::{LegacyLocalStorageSnapshot, LegacyServerMetadata};
        use serde_json::json;

        let _guard = crate::cloud::active_cloud_test_guard();
        let base = std::env::temp_dir().join(format!(
            "affine-android-shell-legacy-link-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let origin = "https://legacy.example.com:8443";
        let other = "https://legacy.example.com:8444";
        let pref = base.join("android-cloud-preferences.json");
        let active = base.join("workspaces/shell-active-workspace.json");
        seed_link_local_store(&base);
        let new_shell = || {
            AndroidEditorRuntime::new_shell(390.0, 844.0, 1.0, FormFactor::Phone, &launch())
                .unwrap()
        };
        let mut writer = new_shell();
        assert!(mount(&mut writer, &base, &["ws-local"], 10));
        sign_in_and_list_cloud_notebook(&mut writer, origin);
        with_shell(&mut writer, |s| s.state.select_workspace(1, 20.0));
        writer.sync_shell_workspace();
        write_page(&mut writer, 1, "Legacy-only server page");
        commit_pages(&mut writer);
        let doc_id = with_shell(&mut writer, |s| {
            s.state.active_workspace().docs()[0].id.clone()
        });
        drop(writer);

        let legacy = LegacyLocalStorageSnapshot {
            server_list: vec![LegacyServerMetadata {
                id: SELF_HOSTED_TEST_SERVER_ID.into(),
                base_url: origin.into(),
            }],
            ..Default::default()
        };
        for (name, endpoint, kind, before_probe, preference) in [
            ("legacy before probe", origin, "workspace", true, None),
            ("different port", other, "workspace", true, None),
            ("public share before probe", origin, "share", true, None),
            (
                "missing preferred account",
                origin,
                "workspace",
                false,
                Some(false),
            ),
            (
                "locked preferred account",
                origin,
                "workspace",
                false,
                Some(true),
            ),
        ] {
            std::fs::remove_file(&pref).unwrap();
            std::fs::remove_file(&active).unwrap();
            if preference.is_some() {
                std::fs::write(
                    &pref,
                    json!({"ext.cloud.account": json!([other, "bob"]).to_string()}).to_string(),
                )
                .unwrap();
            }
            let mut rt = new_shell();
            assert!(!mount(&mut rt, &base, &[], 30));
            assert!(rt.apply_native_cloud_event(r#"{"type":"accountRestore","state":"pending"}"#));
            with_shell(&mut rt, |s| {
                assert!(
                    !s.state
                        .cloud
                        .registry
                        .list()
                        .iter()
                        .any(|entry| entry.base_url == origin)
                );
                assert!(s.state.cloud.active_account.is_none());
            });
            let link = format!("{endpoint}/{kind}/cloud-notebook/{doc_id}");
            let reader = |rt: &mut AndroidEditorRuntime| {
                with_shell(rt, |s| {
                    s.public_doc_viewer().map(|view| {
                        assert_eq!(view.address.doc_id, doc_id);
                        view.address.origin.as_str().to_owned()
                    })
                })
            };
            if before_probe {
                assert!(rt.open_shell_url(&link));
                let opened = reader(&mut rt);
                let waiting = rt.shell.as_ref().unwrap().pending_link.is_some();
                eprintln!("{name}: before probe reader={opened:?}, pending={waiting}");
                assert_eq!(opened.as_deref(), (kind == "share").then_some(endpoint));
                assert_eq!(waiting, kind == "workspace");
            }
            rt.restore_legacy_servers(&legacy);
            assert!(mount(&mut rt, &base, &["ws-local"], 40));
            assert!(rt.apply_native_cloud_event(
                r#"{"type":"androidBootstrap","localCatalogReady":true}"#,
            ));
            if preference == Some(true) {
                assert!(
                    rt.apply_native_cloud_event(
                        &json!({
                            "type": "account", "origin": other, "userId": "bob",
                            "access": "vault_locked", "restored": true,
                        })
                        .to_string()
                    )
                );
            }
            if !before_probe {
                assert!(rt.open_shell_url(&link));
            }
            // MainActivity requests a frame after delivering the bootstrap event.
            rt.mark_dirty();
            assert!(rt.render_frame());
            let private = kind == "workspace" && endpoint == origin;
            let opened = reader(&mut rt);
            let waiting = rt.shell.as_ref().unwrap().pending_link.is_some();
            eprintln!("{name}: before account restore reader={opened:?}, pending={waiting}");
            assert_eq!(opened.as_deref(), (!private).then_some(endpoint));
            assert_eq!(waiting, private);

            assert!(
                rt.apply_native_cloud_event(
                    &json!({
                        "type": "account", "origin": origin, "userId": "alice",
                        "access": "active", "restored": true,
                    })
                    .to_string()
                )
            );
            with_shell(&mut rt, |s| {
                let scope = s.state.cloud.active_account.as_ref().unwrap();
                assert_eq!(scope.origin.as_str(), origin);
                assert_eq!(
                    s.state.cloud.accounts[scope].server_id,
                    SELF_HOSTED_TEST_SERVER_ID
                );
                s.state
                    .workspace_store
                    .push(affine_mobile::WorkspaceData::empty(
                        affine_client::Scope::new("alice", origin, "cloud-notebook"),
                        affine_mobile::WorkspaceSummary {
                            id: "cloud-notebook".into(),
                            name: "Cloud Notebook".into(),
                            doc_count: 0,
                            is_cloud: true,
                        },
                        affine_mobile::Locale::En,
                    ));
            });
            let restored = if preference == Some(true) {
                "locked"
            } else {
                "ready"
            };
            assert!(rt.apply_native_cloud_event(
                &json!({"type":"accountRestore","state": restored}).to_string(),
            ));
            rt.mark_dirty();
            assert!(rt.render_frame());
            let (route, opens) = with_shell(&mut rt, |s| {
                let opens = s.state.workspace_store.iter().flat_map(|ws| ws.history.entries()).filter(|entry| {
                    matches!(&entry.target, affine_client::NavTarget::Doc(id) if id == &doc_id)
                }).count();
                (s.state.route.clone(), opens)
            });
            let opened = reader(&mut rt);
            eprintln!("{name}: after catalog reader={opened:?}, route={route:?}, opens={opens}");
            if private {
                assert_eq!((route, opens), (MobileRoute::Page(doc_id.clone()), 1));
                assert!(opened.is_none());
                focus_page_text(&mut rt);
                assert_eq!(
                    String::from_utf16_lossy(&rt.utf16_text()),
                    "Legacy-only server page"
                );
            } else {
                assert_eq!((route, opens), (MobileRoute::Home, 0));
                assert_eq!(opened.as_deref(), Some(endpoint));
            }
            assert!(rt.shell.as_ref().unwrap().pending_link.is_none());
            drop(rt);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shell_unknown_https_link_waits_until_legacy_probe_retry_ends() {
        let _guard = crate::cloud::active_cloud_test_guard();
        let origin = "https://legacy.example.com:8443";
        let official = "https://app.affine.pro";
        for (name, cloud_mount, local_ready) in [
            ("probe completed", false, true),
            ("retry budget exhausted", false, false),
            ("cloud mounted", true, false),
        ] {
            let base = std::env::temp_dir().join(format!(
                "affine-android-pending-legacy-link-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&base);
            if cloud_mount {
                let workspaces = base.join("workspaces");
                std::fs::create_dir_all(&workspaces).unwrap();
                std::fs::write(
                    workspaces.join("shell-active-workspace.json"),
                    serde_json::json!({
                        "space_id": "cloud-notebook", "account": [official, "alice"]
                    })
                    .to_string(),
                )
                .unwrap();
            }
            let mut rt =
                AndroidEditorRuntime::new_shell(390.0, 844.0, 1.0, FormFactor::Phone, &launch())
                    .unwrap();
            assert!(!mount(&mut rt, &base, &[], 30));
            let reader = |rt: &mut AndroidEditorRuntime| {
                with_shell(rt, |s| {
                    s.public_doc_viewer()
                        .map(|view| view.address.origin.as_str().to_owned())
                })
            };
            assert!(rt.apply_native_cloud_event(r#"{"type":"accountRestore","state":"pending"}"#));
            assert!(rt.open_shell_url(&format!("{origin}/workspace/ws-legacy/doc-legacy")));
            assert!(rt.apply_native_cloud_event(
                r#"{"type":"androidBootstrap","localCatalogReady":false,"legacyProbePending":true}"#,
            ));
            assert!(rt.apply_native_cloud_event(r#"{"type":"accountRestore","state":"ready"}"#));
            rt.mark_dirty();
            assert!(rt.render_frame());
            let opened = reader(&mut rt);
            let pending = rt.shell.as_ref().unwrap().pending_link.is_some();
            eprintln!(
                "unknown HTTPS after first no-result and vault completion: reader={opened:?}, pending={pending}"
            );
            assert!(opened.is_none(), "{name}");
            assert!(pending, "{name}");
            assert!(mounted_id(&rt).is_none());
            if cloud_mount {
                sign_in_and_list_cloud_notebook(&mut rt, official);
                assert_eq!(mounted_id(&rt).as_deref(), Some("cloud-notebook"));
            } else {
                assert!(
                    rt.apply_native_cloud_event(
                        &serde_json::json!({
                            "type":"androidBootstrap",
                            "localCatalogReady":local_ready,
                            "legacyProbePending":false,
                        })
                        .to_string(),
                    )
                );
                rt.mark_dirty();
                assert!(rt.render_frame());
            }
            let opened = reader(&mut rt);
            let pending = rt.shell.as_ref().unwrap().pending_link.is_some();
            eprintln!("{name}: reader={opened:?}, pending={pending}");
            assert_eq!(opened.as_deref(), Some(origin));
            assert!(!pending);
            drop(rt);
            let _ = std::fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn shell_local_link_waits_for_the_bootstrap_retry_after_account_restore() {
        let base = std::env::temp_dir().join(format!(
            "affine-android-shell-local-link-retry-{}",
            std::process::id(),
        ));
        let _ = std::fs::remove_dir_all(&base);
        seed_link_local_store(&base);
        let new_shell = || {
            AndroidEditorRuntime::new_shell(390.0, 844.0, 1.0, FormFactor::Phone, &launch())
                .unwrap()
        };
        let mut writer = new_shell();
        assert!(mount(&mut writer, &base, &["ws-local"], 10));
        write_page(&mut writer, 1, "Page after local bootstrap retry");
        commit_pages(&mut writer);
        let doc_id = with_shell(&mut writer, |s| {
            s.state.active_workspace().docs()[0].id.clone()
        });
        drop(writer);
        let mut rt = new_shell();
        assert!(!mount(&mut rt, &base, &[], 20));
        assert!(rt.apply_native_cloud_event(r#"{"type":"accountRestore","state":"pending"}"#));
        assert!(rt.open_shell_url(&format!("affine://workspace/ws-local/{doc_id}")));
        assert!(rt.apply_native_cloud_event(
            r#"{"type":"androidBootstrap","localCatalogReady":false}"#,
        ));
        assert!(rt.apply_native_cloud_event(r#"{"type":"accountRestore","state":"ready"}"#));
        rt.mark_dirty();
        assert!(rt.render_frame());
        let waiting = rt.shell.as_ref().unwrap().pending_link.is_some();
        eprintln!("bootstrap failed and account restore settled: pending={waiting}");
        assert!(waiting);
        assert!(mount(&mut rt, &base, &["ws-local"], 30));
        assert!(
            rt.apply_native_cloud_event(r#"{"type":"androidBootstrap","localCatalogReady":true}"#,)
        );
        rt.mark_dirty();
        assert!(rt.render_frame());
        assert_eq!(rt.shell_route(), 5);
        assert!(rt.shell.as_ref().unwrap().pending_link.is_none());
        focus_page_text(&mut rt);
        assert_eq!(
            String::from_utf16_lossy(&rt.utf16_text()),
            "Page after local bootstrap retry",
        );
        back_to_home(&mut rt);
        rt.sync_shell_workspace();
        assert_eq!(rt.shell_route(), 1);
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn first_workspace_empty_probe_keeps_the_cloud_restore_before_and_after_its_catalog_arrives() {
        let _guard = crate::cloud::active_cloud_test_guard();
        let files = PrivateFiles::new();
        let workspaces = files.0.join("workspaces");
        std::fs::create_dir(&workspaces).unwrap();
        let active = workspaces.join("shell-active-workspace.json");
        let origin = "https://app.affine.pro";
        std::fs::write(
            &active,
            serde_json::json!({"space_id":"cloud-notebook","account":[origin,"alice"]}).to_string(),
        )
        .unwrap();
        let mut rt =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .unwrap();
        assert!(!mount(&mut rt, &files.0, &[], 10));
        assert!(bootstrap(&files.0, FRESH, true).is_err());
        assert!(with_shell(&mut rt, |s| s.create_doc_action(None, 0.0)).is_empty());
        sign_in_and_list_cloud_notebook(&mut rt, origin);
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
    fn shell_cold_affine_links_follow_the_active_account_catalog() {
        use ColdLinkCase::*;
        check_cold_workspace_links(&[
            BeforeLocal,
            AfterLocal,
            CloudOnly,
            MixedVault,
            Navigate,
            SignOut,
            SwitchAccount,
            Missing,
            Failed,
            EmptyVault,
            LockedVault,
        ]);
    }

    #[test]
    fn shell_cold_https_links_wait_only_for_a_catalog_on_the_link_server() {
        use ColdLinkCase::*;
        check_cold_workspace_links(&[
            OfficialHttps,
            SelfHostedHttps,
            HttpsMissing,
            OtherOrigin,
            Share,
            PublicOnly,
        ]);
    }

    #[test]
    fn shell_self_hosted_https_pending_link_on_rejected_or_accepted_second_link() {
        use ColdLinkCase::*;
        check_cold_workspace_links(&[
            SelfHostedHttps,
            SelfHostedHttpsRejectedSecond,
            SelfHostedHttpsShareSecond,
            SelfHostedHttpsListedSecond,
        ]);
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum ColdLinkCase {
        BeforeLocal,
        AfterLocal,
        CloudOnly,
        MixedVault,
        Navigate,
        SignOut,
        SwitchAccount,
        Missing,
        Failed,
        EmptyVault,
        LockedVault,
        OfficialHttps,
        SelfHostedHttps,
        SelfHostedHttpsRejectedSecond,
        SelfHostedHttpsShareSecond,
        SelfHostedHttpsListedSecond,
        HttpsMissing,
        OtherOrigin,
        Share,
        PublicOnly,
    }

    fn check_cold_workspace_links(cases: &[ColdLinkCase]) {
        use affine_client::AccountAccess;
        use affine_client::remote::{CatalogPort, RemoteError, RemoteFuture, RemoteWorkspace};
        use affine_store::{AccountScope, CanonicalOrigin};
        use futures::channel::oneshot;
        use serde_json::json;

        use ColdLinkCase as Case;

        struct Catalog {
            scope: AccountScope,
            reply: Option<oneshot::Receiver<Result<Vec<RemoteWorkspace>, RemoteError>>>,
        }

        impl CatalogPort for Catalog {
            fn list_workspaces<'a>(
                &'a mut self,
                scope: &'a AccountScope,
            ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
                assert_eq!(scope, &self.scope);
                let reply = self.reply.take().expect("one catalog read");
                Box::pin(async move { reply.await.map_err(|_| RemoteError::PermissionRevoked)? })
            }

            fn create_workspace<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: Option<Vec<u8>>,
            ) -> RemoteFuture<'a, RemoteWorkspace> {
                unreachable!()
            }

            fn delete_workspace<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
            ) -> RemoteFuture<'a, ()> {
                unreachable!()
            }

            fn quota<'a>(
                &'a mut self,
                _: &'a AccountScope,
            ) -> RemoteFuture<'a, affine_client::remote::Quota> {
                unreachable!()
            }

            fn account_profile<'a>(
                &'a mut self,
                _: &'a AccountScope,
            ) -> RemoteFuture<'a, affine_client::remote::AccountProfile> {
                Box::pin(async { Err(RemoteError::PermissionRevoked) })
            }
        }

        impl affine_mobile::state::MobileCloudHost for Catalog {
            fn catalog_port(&mut self) -> Option<&mut dyn CatalogPort> {
                Some(self)
            }
        }

        let _guard = crate::cloud::active_cloud_test_guard();
        let base = std::env::temp_dir().join(format!(
            "affine-android-shell-delayed-catalog-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let new_shell = || {
            AndroidEditorRuntime::new_shell(390.0, 844.0, 1.0, FormFactor::Phone, &launch())
                .expect("shell runtime")
        };
        create_empty_stores(&base, &["ws-local"]);
        let official = "https://app.affine.pro";
        let self_hosted = "https://notes.example.com:8443";
        let seed_page = |origin| {
            let mut writer = new_shell();
            assert!(mount(&mut writer, &base, &["ws-local"], 10));
            sign_in_and_list_cloud_notebook(&mut writer, origin);
            with_shell(&mut writer, |s| s.state.select_workspace(1, 20.0));
            writer.sync_shell_workspace();
            write_page(&mut writer, 1, "Saved cloud page");
            commit_pages(&mut writer);
            let doc_id = with_shell(&mut writer, |s| {
                s.state.active_workspace().docs()[0].id.clone()
            });
            drop(writer);
            if origin == self_hosted {
                let path = affine_store::sqlite::resolve_workspace_db_path(
                    &base,
                    "workspace",
                    SELF_HOSTED_TEST_SERVER_ID,
                    "cloud-notebook",
                )
                .unwrap();
                assert!(
                    path.is_file(),
                    "the self-hosted page uses the server's store"
                );
            }
            // Start from the local workspace even though the cloud page exists on disk.
            std::fs::remove_file(base.join("workspaces/shell-active-workspace.json")).unwrap();
            doc_id
        };
        let official_doc = seed_page(official);
        let is_self_hosted = |case| {
            matches!(
                case,
                Case::SelfHostedHttps
                    | Case::SelfHostedHttpsRejectedSecond
                    | Case::SelfHostedHttpsShareSecond
                    | Case::SelfHostedHttpsListedSecond
            )
        };
        let self_hosted_doc = cases
            .iter()
            .copied()
            .any(is_self_hosted)
            .then(|| seed_page(self_hosted));
        let local_second_doc = cases.contains(&Case::SelfHostedHttpsListedSecond).then(|| {
            let mut writer = new_shell();
            assert!(mount(&mut writer, &base, &["ws-local"], 10));
            write_page(&mut writer, 2, "Second local page");
            commit_pages(&mut writer);
            with_shell(&mut writer, |s| {
                s.state.active_workspace().docs()[0].id.clone()
            })
        });
        for &case in cases {
            let (origin, doc_id) = if is_self_hosted(case) {
                (self_hosted, self_hosted_doc.as_ref().unwrap())
            } else {
                (official, &official_doc)
            };
            let outside = "https://app.affine.pro:8443";
            let (prefix, kind) = match case {
                Case::OfficialHttps
                | Case::SelfHostedHttps
                | Case::SelfHostedHttpsRejectedSecond
                | Case::SelfHostedHttpsShareSecond
                | Case::SelfHostedHttpsListedSecond
                | Case::HttpsMissing
                | Case::PublicOnly => (format!("{origin}/"), "workspace"),
                Case::OtherOrigin => (format!("{outside}/"), "workspace"),
                Case::Share => (format!("{origin}/"), "share"),
                _ => ("affine://".into(), "workspace"),
            };
            let link = format!("{prefix}{kind}/cloud-notebook/{doc_id}");
            let mut rt = new_shell();
            let (respond, receive) = oneshot::channel();
            with_shell(&mut rt, |s| {
                s.set_cloud_host(Box::new(Catalog {
                    scope: AccountScope {
                        origin: CanonicalOrigin::parse(origin).unwrap(),
                        user_id: "alice".into(),
                    },
                    reply: Some(receive),
                }));
            });
            rt.apply_native_cloud_event(r#"{"type":"accountRestore","state":"pending"}"#);
            let before_mount = matches!(case, Case::BeforeLocal | Case::CloudOnly);
            if before_mount {
                rt.open_shell_url(&link);
            }
            let locals: &[&str] = if case == Case::CloudOnly {
                &[]
            } else {
                &["ws-local"]
            };
            assert_eq!(mount(&mut rt, &base, locals, 30), !locals.is_empty());
            assert!(rt.apply_native_cloud_event(
                r#"{"type":"androidBootstrap","localCatalogReady":true}"#,
            ));
            if !before_mount {
                rt.open_shell_url(&link);
            }
            assert_eq!(mounted_id(&rt).as_deref(), locals.first().copied());
            assert_eq!(rt.shell_route(), 1);
            let reader_origin = |rt: &mut AndroidEditorRuntime| {
                with_shell(rt, |s| {
                    s.public_doc_viewer().map(|v| {
                        let expected_doc = if case == Case::SelfHostedHttpsShareSecond {
                            "second-doc"
                        } else {
                            doc_id.as_str()
                        };
                        assert_eq!(v.address.doc_id, expected_doc);
                        v.address.origin.as_str().to_owned()
                    })
                })
            };
            let immediate_reader = match case {
                Case::OtherOrigin => Some(outside),
                Case::Share => Some(official),
                _ => None,
            };
            let reader_before_catalog = reader_origin(&mut rt);
            eprintln!("{case:?} before account restore: reader={reader_before_catalog:?}");
            assert_eq!(
                reader_before_catalog.as_deref(),
                immediate_reader,
                "{case:?}"
            );
            if !matches!(
                case,
                Case::EmptyVault | Case::LockedVault | Case::PublicOnly
            ) {
                assert!(
                    rt.apply_native_cloud_event(
                        &json!({
                            "type": "account", "origin": origin, "userId": "alice",
                            "access": "active", "restored": true,
                        })
                        .to_string()
                    )
                );
            }
            if case == Case::MixedVault {
                assert!(
                    rt.apply_native_cloud_event(
                        &json!({
                            "type": "account", "origin": origin, "userId": "bob",
                            "access": "vault_locked", "restored": true,
                        })
                        .to_string()
                    )
                );
                with_shell(&mut rt, |s| {
                    let scope = |user_id: &str| AccountScope {
                        origin: CanonicalOrigin::parse(origin).unwrap(),
                        user_id: user_id.into(),
                    };
                    assert_eq!(s.state.cloud.active_account, Some(scope("alice")));
                    assert_eq!(
                        s.state.cloud.effective_access(&scope("alice")),
                        AccountAccess::Active
                    );
                    assert_eq!(
                        s.state.cloud.effective_access(&scope("bob")),
                        AccountAccess::VaultLocked
                    );
                });
            }
            let state = if matches!(case, Case::LockedVault | Case::MixedVault) {
                "locked"
            } else {
                "ready"
            };
            rt.apply_native_cloud_event(
                &serde_json::json!({"type": "accountRestore", "state": state}).to_string(),
            );
            let _ = rt.render_frame();
            if is_self_hosted(case)
                || matches!(
                    case,
                    Case::MixedVault | Case::OfficialHttps | Case::HttpsMissing
                )
            {
                let pending = rt.shell.as_ref().unwrap().pending_link.is_some();
                eprintln!("{case:?} after account restore: pending={pending}");
                assert!(pending, "{case:?} waits for the active account's list");
                assert!(reader_origin(&mut rt).is_none());
            }
            let second = match case {
                Case::SelfHostedHttpsRejectedSecond => {
                    Some(("affine://workspace/not-listed/doc".into(), false))
                }
                Case::SelfHostedHttpsShareSecond => {
                    Some((format!("{origin}/share/published/second-doc"), true))
                }
                Case::SelfHostedHttpsListedSecond => Some((
                    format!(
                        "affine://workspace/ws-local/{}",
                        local_second_doc.as_ref().unwrap()
                    ),
                    true,
                )),
                _ => None,
            };
            let kept_first = if let Some((url, expected)) = second {
                with_shell(&mut rt, |s| {
                    assert!(s.native_account_restore_settled());
                    assert_eq!(s.native_local_catalog_ready(), Some(true));
                    assert!(
                        s.native_catalog_pending(Some(&CanonicalOrigin::parse(origin).unwrap()))
                    );
                });
                let old_link = rt.shell.as_ref().unwrap().pending_link.as_ref().unwrap();
                assert_eq!(old_link.link, parse_deep_link(&link).unwrap());
                let accepted = rt.open_shell_url(&url);
                let host = rt.shell.as_ref().unwrap();
                let pending = host.pending_link.is_some();
                let kept_first = host
                    .pending_link
                    .as_ref()
                    .is_some_and(|pending| pending.link == parse_deep_link(&link).unwrap());
                let catalog_changed = host.catalog_changed.get();
                eprintln!(
                    "{case:?}: second={accepted}, pending={pending}, catalog_changed={catalog_changed}"
                );
                assert_eq!(accepted, expected, "{case:?}");
                if accepted {
                    assert!(
                        !pending,
                        "{case:?} an accepted link replaces the first link"
                    );
                }
                assert_eq!(
                    reader_origin(&mut rt).as_deref(),
                    match case {
                        Case::SelfHostedHttpsShareSecond => Some(origin),
                        _ => None,
                    }
                );
                assert_eq!(
                    rt.shell_route(),
                    if case == Case::SelfHostedHttpsListedSecond {
                        5
                    } else {
                        1
                    }
                );
                kept_first
            } else {
                false
            };
            match case {
                Case::Navigate => tap(&mut rt, 2, "mobile.tab.explorer"),
                Case::SignOut => {
                    assert!(rt.apply_native_cloud_event(
                        r#"{"type":"account","origin":"https://app.affine.pro","userId":"alice","access":"signed_out"}"#
                    ));
                }
                Case::SwitchAccount => with_shell(&mut rt, |s| {
                    let account = AccountScope {
                        origin: affine_store::CanonicalOrigin::parse("https://app.affine.pro")
                            .unwrap(),
                        user_id: "bob".into(),
                    };
                    s.state.register_signed_in_account(
                        account.clone(),
                        "bob@example.com",
                        "Cloud",
                        0.0,
                    );
                    s.state.cloud.active_account = Some(account);
                }),
                _ => {}
            }
            let listed = vec![RemoteWorkspace {
                id: "cloud-notebook".into(),
                name: "Cloud Notebook".into(),
                read_only: false,
            }];
            let answer = match case {
                Case::Missing | Case::HttpsMissing => Ok(vec![]),
                Case::Failed => Err(RemoteError::PermissionRevoked),
                _ => Ok(listed),
            };
            let _ = respond.send(answer);
            let _ = rt.render_frame();
            let (route, opens) = with_shell(&mut rt, |s| {
                let opens = s.state.workspace_store.iter().flat_map(|ws| ws.history.entries()).filter(|entry| {
                    matches!(&entry.target, affine_client::NavTarget::Doc(id) if id == doc_id)
                }).count();
                (s.state.route.clone(), opens)
            });
            eprintln!(
                "{case:?}: workspace={:?}, route={route:?}, opens={opens}",
                mounted_id(&rt)
            );
            if case == Case::SelfHostedHttpsRejectedSecond {
                assert!(
                    kept_first,
                    "a rejected second link must preserve the first link"
                );
            }
            let opens_page = matches!(
                case,
                Case::BeforeLocal
                    | Case::AfterLocal
                    | Case::CloudOnly
                    | Case::MixedVault
                    | Case::OfficialHttps
                    | Case::SelfHostedHttps
                    | Case::SelfHostedHttpsRejectedSecond
            );
            let expected_route = if opens_page {
                MobileRoute::Page(doc_id.clone())
            } else if case == Case::SelfHostedHttpsListedSecond {
                MobileRoute::Page(local_second_doc.as_ref().unwrap().clone())
            } else if case == Case::Navigate {
                MobileRoute::Explorer
            } else {
                MobileRoute::Home
            };
            assert_eq!(
                (route, opens),
                (expected_route, usize::from(opens_page)),
                "{case:?}",
            );
            assert!(rt.shell.as_ref().unwrap().pending_link.is_none());
            let expected_reader = match case {
                Case::HttpsMissing | Case::PublicOnly | Case::SelfHostedHttpsShareSecond => {
                    Some(origin)
                }
                _ => immediate_reader,
            };
            let reader = reader_origin(&mut rt);
            eprintln!("{case:?} after catalog: reader={reader:?}");
            assert_eq!(reader.as_deref(), expected_reader, "{case:?}");
            if opens_page {
                assert_eq!(mounted_id(&rt).as_deref(), Some("cloud-notebook"));
                assert!(
                    node_center(&rt, "mobile.page.").is_some(),
                    "page accessibility nodes"
                );
                focus_page_text(&mut rt);
                assert_eq!(
                    String::from_utf16_lossy(&rt.utf16_text()),
                    "Saved cloud page"
                );
                back_to_home(&mut rt);
            }
            if case == Case::SelfHostedHttpsListedSecond {
                assert_eq!(mounted_id(&rt).as_deref(), Some("ws-local"));
                focus_page_text(&mut rt);
                assert_eq!(
                    String::from_utf16_lossy(&rt.utf16_text()),
                    "Second local page"
                );
                back_to_home(&mut rt);
            }
            rt.sync_shell_workspace();
            assert_eq!(rt.shell_route(), if case == Case::Navigate { 2 } else { 1 });
            drop(rt);
            std::fs::remove_file(base.join("workspaces/shell-active-workspace.json")).unwrap();
        }
        let _ = std::fs::remove_dir_all(&base);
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
        sign_in_and_list_cloud_notebook(&mut rt, "https://app.affine.pro");
        with_shell(&mut rt, |s| s.state.select_workspace(1, 20.0));
        rt.sync_shell_workspace();
        assert_eq!(mounted_id(&rt).as_deref(), Some("cloud-notebook"));
        write_page(&mut rt, 1, "Cloud page");
        commit_pages(&mut rt);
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
        sign_in_and_list_cloud_notebook(&mut rt, "https://app.affine.pro");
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
    fn contributed_overlays_route_text_and_restore_editor_input() {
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
            control: FocusHandle,
            text: Rc<RefCell<String>>,
            marked: Rc<RefCell<Option<Range<usize>>>>,
            key_downs: Rc<RefCell<Vec<String>>>,
            alternate: Option<ui::Entity<Self>>,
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
                let control = div()
                    .id("contrib.child.control")
                    .track_focus(&self.control)
                    .w_full()
                    .h(px(44.0));
                let input = div()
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
                    );
                div()
                    .w_full()
                    .child(input)
                    .child(control)
                    .children(self.alternate.iter().cloned())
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
            static ALTERNATE_FOCUS: RefCell<Option<FocusHandle>> = const { RefCell::new(None) };
            static CHILD_CONTROL_FOCUS: RefCell<Option<FocusHandle>> = const { RefCell::new(None) };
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
                    build: Rc::new(move |_, _, cx| {
                        let alternate = (id == "contrib.text.dock").then(|| {
                            cx.new(|cx| {
                                let focus = cx.focus_handle();
                                ALTERNATE_FOCUS.with(|c| *c.borrow_mut() = Some(focus.clone()));
                                ChildInputView {
                                    focus,
                                    control: cx.focus_handle(),
                                    text: Rc::default(),
                                    marked: Rc::default(),
                                    key_downs: Rc::default(),
                                    alternate: None,
                                }
                            })
                        });
                        let text = CHILD_TEXT.with(|c| c.borrow().clone());
                        let key_downs = CHILD_KEYS.with(|c| c.borrow().clone());
                        let view = cx.new(|cx| {
                            let focus = cx.focus_handle();
                            let control = cx.focus_handle();
                            CHILD_FOCUS.with(|c| *c.borrow_mut() = Some(focus.clone()));
                            CHILD_CONTROL_FOCUS.with(|c| *c.borrow_mut() = Some(control.clone()));
                            ChildInputView {
                                focus,
                                control,
                                text,
                                marked: Rc::new(RefCell::new(None)),
                                key_downs,
                                alternate,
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
            // The overlay takes focus from the page editor, and no field holds it yet.
            assert!(rt.shell_blocks_text_input(), "{sheet_id} opened");
            assert!(!rt.wants_software_keyboard(), "{sheet_id} opened");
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

            // Focus on an overlay element without an input handler blocks text and hides the
            // keyboard, the same as no focus.
            let control = CHILD_CONTROL_FOCUS
                .with(|c| c.borrow().clone())
                .expect("control focus");
            for (case, target) in [("control", Some(&control)), ("blurred", None)] {
                let _ = rt.app.update(|cx| {
                    shell.update(cx, |_, window, cx| match target {
                        Some(focus) => window.focus(focus, cx),
                        None => window.blur(cx),
                    })
                });
                let _ = rt.render_frame();
                assert!(rt.shell_blocks_text_input(), "{sheet_id} {case}");
                assert!(!rt.wants_software_keyboard(), "{sheet_id} {case}");
                rt.commit_text_utf16(&units("LEAK"), 1);
                assert_eq!(
                    CHILD_TEXT.with(|c| c.borrow().borrow().clone()),
                    "hi好",
                    "{sheet_id} {case} drops text"
                );
            }

            // Closing the overlay gives the text input back to the page editor that had it.
            assert!(rt.app.update(|cx| sheets.close_bottom_sheet(cx)));
            let _ = rt.render_frame();
            assert!(!rt.shell_blocks_text_input(), "{sheet_id} closed");
            assert_eq!(rt.utf16_text(), page_before, "{sheet_id} closed");
        }

        // Keep the animated close on its first frame. The page owns input on that frame.
        rt.dispatcher.advance_test_clock(std::time::Duration::ZERO);
        let shell = rt.root.shell().expect("shell");
        for (sheet_id, closes_with_animation) in [
            ("contrib.text.sheet", true),
            ("contrib.text.full", false),
            ("contrib.text.dock", true),
        ] {
            assert!(rt.app.update(|cx| sheets.open_bottom_sheet(sheet_id, cx)));
            let _ = rt.render_frame();
            rt.dispatcher
                .advance_test_clock(std::time::Duration::from_secs(1));
            let child_focus = CHILD_FOCUS
                .with(|c| c.borrow().clone())
                .expect("child focus");
            let _ = rt
                .app
                .update(|cx| shell.update(cx, |_, window, cx| window.focus(&child_focus, cx)));
            let _ = rt.render_frame();
            assert!(rt.shell_search_focused(), "{sheet_id}");
            let field_target = rt.ime_target_hash();
            // Composition in the same input keeps the IME target.
            rt.set_composing_text_utf16(&units("ni"), 1);
            let _ = rt.render_frame();
            assert!(rt.composing_range().is_some(), "{sheet_id}");
            assert_eq!(rt.ime_target_hash(), field_target, "{sheet_id}");
            let seq = rt.text_input_change_seq();
            rt.window.state.borrow_mut().last_text_input_change = None;
            assert!(rt.app.update(|cx| sheets.close_bottom_sheet(cx)));
            let _ = rt.render_frame();
            assert!(
                !rt.shell_blocks_text_input() && rt.wants_software_keyboard(),
                "{sheet_id}"
            );
            assert!(rt.text_input_change_seq() > seq, "{sheet_id}");
            assert_eq!(
                rt.window.state.borrow().last_text_input_change,
                Some(ui::TextInputStateChange::ContentChanged),
                "{sheet_id}"
            );
            assert_ne!(rt.ime_target_hash(), field_target, "{sheet_id}");
            let closing = rt
                .app
                .update(|cx| shell.read_with(cx, |s, _| s.state.closing_sheet))
                .expect("closing sheet");
            assert_eq!(closing.is_some(), closes_with_animation, "{sheet_id}");
            assert_eq!(rt.composing_range(), None, "{sheet_id}");
            assert_eq!(rt.utf16_text(), page_before, "{sheet_id}");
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

        let page_block = rt.focused_block_hash();
        assert_ne!(page_block, 0);
        assert!(
            rt.app
                .update(|cx| sheets.open_bottom_sheet("contrib.text.dock", cx))
        );
        let _ = rt.render_frame();
        let primary = CHILD_FOCUS
            .with(|c| c.borrow().clone())
            .expect("child focus");
        let alternate = ALTERNATE_FOCUS
            .with(|c| c.borrow().clone())
            .expect("alternate focus");
        let focus_field = |rt: &mut AndroidEditorRuntime, focus: &FocusHandle| {
            rt.app
                .update(|cx| shell.update(cx, |_, window, cx| window.focus(focus, cx)))
                .expect("focus field");
            let _ = rt.render_frame();
            assert!(rt.shell_search_focused() && rt.wants_software_keyboard());
        };

        // The block hash and keyboard visibility stay the same as focus moves between the fields.
        focus_field(&mut rt, &primary);
        let first = rt.ime_target_hash();
        let field_block = rt.focused_block_hash();
        focus_field(&mut rt, &alternate);
        let second = rt.ime_target_hash();
        assert_eq!(rt.focused_block_hash(), field_block);
        assert_ne!(
            first, second,
            "switching fields changes the IME target on the same block"
        );
        rt.set_composing_text_utf16(&units("ni"), 1);
        assert_eq!(rt.composing_range(), Some((0, 2)));
        assert_eq!(rt.ime_target_hash(), second);

        let passive = ContributedPresentation::BottomDock {
            captures_input: false,
        };
        assert!(rt.app.update(|cx| sheets.set_presentation(passive, cx)));
        let _ = rt.render_frame();
        assert_eq!(
            rt.app.update(|cx| sheets.active_presentation(cx)),
            Some(passive)
        );
        assert!(!rt.shell_search_focused() && !rt.shell_blocks_text_input());
        assert!(rt.wants_software_keyboard());
        assert_eq!(rt.focused_block_hash(), page_block);
        assert_ne!(rt.ime_target_hash(), second);
        assert_eq!(rt.composing_range(), None);
        assert_eq!(rt.utf16_text(), page_before);
        let (start, end) = rt.selection_range();
        rt.commit_text_utf16(&units("PAGE"), 1);
        let mut expected = page_before;
        expected.splice(start..end, units("PAGE"));
        assert_eq!(rt.utf16_text(), expected);
        assert_eq!(active_sheet(&rt), Some(MobileSheet::None));
    }
}
