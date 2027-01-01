//! Mobile product shell mounted as the root view of [`IosEditorRuntime`].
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
    BackOutcome, MobileA11yAction, MobileBackCoordinator, MobileRoute, MobileShellView, MobileTab,
    NativeSelectionUi, ThemePreference,
    host_sync_bridge::{
        DeepLink, HostSyncBridge, LocalWorkspace, open_reader_link, parse_deep_link,
    },
};
use affine_store::share_ingest::{
    ShareIngestOutcome, ShareIngestRequest, ingest_share_item_into_sqlite,
};
use playground::{FormFactor, PlaygroundTheme};
use ui::{AppContext, Context};

mod text_focus;

use super::{
    editor_runtime::IosEditorRuntime,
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

impl IosEditorRuntime {
    /// Mount the mobile shell with a read-only placeholder while the host checks storage.
    pub(crate) fn new_shell(
        width_pt: f32,
        height_pt: f32,
        scale_factor: f32,
        form_factor: FormFactor,
        launch: &ShellLaunch,
    ) -> Option<Self> {
        let state = launch.bootstrap_state();
        let host = ShellHost {
            a11y: affine_mobile::InMemoryPlatformAccessibility::new(),
            sync: None,
            epoch: None,
            local_catalog_mounted: false,
            pending_links: Vec::new(),
        };
        let sink = host.a11y.clone();
        let configure = launch.configure;
        Self::open(
            width_pt,
            height_pt,
            scale_factor,
            form_factor,
            Some(host),
            move |_, cx| {
                cx.new(|cx| {
                    let mut shell =
                        MobileShellView::with_a11y_sink(state, Arc::new(Mutex::new(sink)), cx);
                    // `UITextInteraction` draws the handles, the caret, and the selection.
                    shell.set_native_selection_ui(NativeSelectionUi {
                        native_selection_ui: true,
                        native_suppresses_gpu_caret_and_selection: true,
                    });
                    shell.enable_native_media();
                    shell.enable_native_export(true);
                    shell.set_native_auth_dispatch(super::cloud::dispatch_shell_auth);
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
        let accepted = if let Some(accepted) = self.with_shell_sync(|sync, s, now_ms, cx| {
            input
                .take()
                .is_some_and(|picked| sync.ingest_media(s, request, picked, now_ms, cx))
        }) {
            accepted
        } else if let Some(shell) = self.root.shell()
            && let Some(picked) = input.take()
        {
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
        } else {
            false
        };
        if accepted {
            self.window.request_frame_now();
        }
        accepted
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
            .update(|cx| shell.read_with(cx, |s, _| s.has_back_destination(false)))
            .unwrap_or(false)
    }

    /// Whether an iOS touch at `(x, y)` hits a floating shell overlay, non-editor shell chrome,
    /// or non-text interactive editor widget and should bypass `UITextInteraction`.
    pub(crate) fn should_forward_touch_immediately(&self, x: f32, y: f32) -> bool {
        if let Some(shell) = self.root.shell() {
            let hits_shell_overlay = self
                .app
                .update(|cx| shell.read_with(cx, |s, _| s.hit_tests_floating_overlay(x, y)))
                .unwrap_or(false);
            if hits_shell_overlay {
                return true;
            }
        }
        let view = self.view();
        // Shell screens without a page editor own every touch: tabs, rows, and the Search field.
        let without_editor = self.root.shell().is_some();
        self.app
            .update(|cx| {
                view.update(cx, |v, w, _| {
                    v.should_forward_ios_touch_immediately(x, y, w)
                })
            })
            .unwrap_or(without_editor)
    }

    /// Latest accessibility tree that the shell published, as JSON.
    pub(crate) fn shell_accessibility_json(&self) -> Option<String> {
        let tree = self.shell.as_ref()?.a11y.latest_tree()?;
        serde_json::to_string(&tree).ok()
    }

    pub(crate) fn shell_accessibility_publish_count(&self) -> u64 {
        self.shell
            .as_ref()
            .map_or(0, |shell| shell.a11y.publish_count() as u64)
    }

    pub(crate) fn shell_perform_accessibility_action(&mut self, node_id: &str, focus: bool) -> i32 {
        let Some(shell) = self.root.shell() else {
            return 0;
        };
        let action = if focus {
            MobileA11yAction::Focus
        } else {
            MobileA11yAction::Activate
        };
        match self.app.update(|cx| {
            shell.update(cx, |shell, window, cx| {
                let node = shell.published_a11y_tree().node(node_id);
                if !node.is_some_and(|n| !n.state.hidden && (focus || !n.state.disabled)) {
                    return Some(false);
                }
                shell.perform_platform_a11y_action(node_id, action, window, cx)
            })
        }) {
            Ok(Some(true)) => {
                self.window.request_frame_now();
                1
            }
            Ok(Some(false)) | Err(_) => 0,
            Ok(None) => -1,
        }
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

    /// Start the sync bridge even while the local catalog is empty so cloud restore can run.
    /// Once available, pass the checked local catalog to the same bridge.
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
        if host.sync.is_some() && space_ids.is_empty() {
            return false;
        }
        if host.sync.is_none() {
            let Ok(runtime) = TokioStoreRuntime::new() else {
                return false;
            };
            let mut sync = HostSyncBridge::new(Box::new(runtime), base_dir);
            sync.defer_local_mount();
            sync.set_cloud_binder(super::cloud::shell_cloud_binder());
            let Ok(now) = self.app.update(|cx| {
                let now = cx.background_executor().now();
                shell.update(cx, |s, _, _| {
                    s.set_prefs_path(base_dir.join("mobile-preferences.json"));
                })?;
                Ok::<_, anyhow::Error>(now)
            }) else {
                return false;
            };
            host.sync = Some(sync);
            host.epoch = Some((now_ms, now));
        }
        let entries: Vec<LocalWorkspace> = space_ids
            .iter()
            .map(|id| LocalWorkspace {
                space_id: id.clone(),
                name: id.clone(),
            })
            .collect();
        let mounted = entries.is_empty()
            || self
                .with_shell_sync(|sync, s, _, cx| {
                    let mounted = sync.mount(s, &entries, now_ms, cx).is_ok();
                    cx.notify();
                    mounted
                })
                .unwrap_or(false);
        if let Some(host) = self.shell.as_mut() {
            host.local_catalog_mounted |= mounted && !entries.is_empty();
        }
        self.sync_shell_workspace();
        self.window.request_frame_now();
        mounted
    }

    pub(crate) fn first_workspace_has_no_cloud_target(&mut self) -> bool {
        let Some(shell) = self.root.shell() else {
            return false;
        };
        self.app
            .update(|cx| {
                shell.read_with(cx, |s, _| {
                    let cloud = &s.state.cloud;
                    cloud.accounts.is_empty()
                        && cloud.active_account.is_none()
                        && !cloud.auth_in_flight
                        && !cloud.native_sign_in_busy
                        && cloud.sign_in_flow.is_none()
                        && !cloud.cloud_request_in_flight
                        && !s.state.workspace_store.iter().any(|ws| ws.summary.is_cloud)
                })
            })
            .unwrap_or(false)
    }

    pub(crate) fn mounted_local_workspace_id(&self) -> Option<&str> {
        let key = self.shell.as_ref()?.sync.as_ref()?.mounted()?;
        key.account.is_none().then_some(key.space_id.as_str())
    }

    /// Mount the workspace that the shell selected, then load the page that it shows from
    /// SQLite before it renders.
    pub(crate) fn sync_shell_workspace(&mut self) {
        let Some(host) = self.shell.as_mut().filter(|h| h.sync.is_some()) else {
            return;
        };
        let mut links = std::mem::take(&mut host.pending_links);
        let catalog_mounted = host.local_catalog_mounted;
        let _ = self.with_shell_sync(|sync, s, now_ms, cx| {
            let switched = sync.reconcile(s, now_ms, cx);
            links.retain(|link| {
                if !catalog_mounted
                    && let DeepLink::Workspace { workspace_id, .. } = link
                    && !s
                        .state
                        .workspace_store
                        .iter()
                        .any(|ws| ws.summary.id == *workspace_id)
                {
                    return true;
                }
                sync.open_deep_link(s, link.clone(), now_ms, cx);
                false
            });
            if sync.hydrate_shown_page(s, now_ms) || switched {
                cx.notify();
            }
        });
        if let Some(host) = self.shell.as_mut() {
            host.pending_links = links;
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

    /// Write one share inbox item to the shown local workspace `space_id` while its store is
    /// detached, then mount the workspace again so the shell shows the shared page. The shell's
    /// edits commit first if the shell shows `space_id`.
    pub(crate) fn ingest_share_into_shell(
        &mut self,
        space_id: &str,
        request: &ShareIngestRequest,
        blob: &[u8],
    ) -> Option<Result<ShareIngestOutcome, String>> {
        // A frame moves the page editor's last edits into the shell first.
        self.window.request_frame_now();
        let written = self.with_shell_sync(|sync, s, now_ms, cx| {
            sync.local_db_path(s, space_id)?;
            let written = sync.write_detached(s, space_id, now_ms, cx, |db_path| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())?
                    .block_on(ingest_share_item_into_sqlite(
                        db_path, space_id, request, blob,
                    ))
                    .map_err(|e| e.to_string())
            });
            cx.notify();
            Some(written)
        })??;
        self.window.request_frame_now();
        Some(
            written
                .map_err(|e| e.to_string())
                .and_then(|outcome| outcome),
        )
    }

    /// Open an `affine://` or server link in the shell. A workspace link waits for the mount.
    /// Returns `false` for a URL that is not a shell link.
    pub(crate) fn open_shell_url(&mut self, url: &str) -> bool {
        let (Some(link), Some(shell)) = (parse_deep_link(url), self.root.shell()) else {
            return false;
        };
        let opened = match link {
            DeepLink::Workspace { .. }
                if self
                    .shell
                    .as_ref()
                    .is_some_and(|h| !h.local_catalog_mounted) =>
            {
                if let Some(host) = self.shell.as_mut() {
                    if !host.pending_links.contains(&link) {
                        host.pending_links.push(link);
                    }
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

    use affine_client::{DirectKind, Origin};
    use affine_mobile::MobileSheet;

    use super::*;
    use crate::{AffineUtf16Range, selection::AffinePoint};

    fn node_center(rt: &IosEditorRuntime, prefix: &str) -> Option<(String, f32, f32)> {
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
                    n.id.clone(),
                    n.bounds.x + n.bounds.width * 0.5,
                    n.bounds.y + n.bounds.height * 0.5,
                )
            })
    }

    fn tap(rt: &mut IosEditorRuntime, id: u64, prefix: &str) -> String {
        let (node, x, y) = node_center(rt, prefix).unwrap_or_else(|| panic!("node {prefix}"));
        rt.dispatch_touch(id, 0, x, y);
        rt.dispatch_touch(id, 2, x, y);
        let _ = rt.render_frame(id as f64);
        node
    }

    /// Whether the editor shows the page of the route and the mounted session holds that page.
    fn page_is_ready(rt: &IosEditorRuntime) -> bool {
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
    fn focus_page_text(rt: &mut IosEditorRuntime) {
        /// Far more frames than a load on a busy machine takes.
        const MAX_FRAMES: usize = 200_000;
        let ready = (0..MAX_FRAMES).any(|_| {
            page_is_ready(rt) || {
                let _ = rt.drain_tasks();
                let _ = rt.render_frame(0.5);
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
        let _ = rt.render_frame(0.5);
    }

    fn launch() -> ShellLaunch {
        ShellLaunch::new("en-US", 1_764_000_000_000, 480, false)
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
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch)
            .expect("shell runtime");
        let _ = rt.render_frame(0.1);
        let _ = rt.render_frame(0.2);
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
            let rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch)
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

    #[test]
    fn page_editor_without_input_reports_its_menu_request_without_a_selection() {
        type Leave = fn(&mut IosEditorRuntime);
        type Return = fn(&mut IosEditorRuntime, &str);
        fn show_page(rt: &mut IosEditorRuntime, doc_id: &str) {
            with_shell(rt, |shell| {
                shell
                    .state
                    .open_doc(doc_id, Origin::Direct(DirectKind::Home));
            });
            let _ = rt.render_frame(0.7);
        }
        let cases: [(&str, Leave, Return); 2] = [
            (
                "under a sheet",
                |rt| open_sheet(rt, MobileSheet::DocActions),
                |rt, _| {
                    assert!(rt.handle_back());
                    let _ = rt.render_frame(0.7);
                },
            ),
            (
                "without page content",
                |rt| {
                    let missing = with_shell(rt, |shell| {
                        let shown = shell.state.page_doc_id().map(str::to_owned);
                        let ws = shell.state.active_workspace_mut();
                        ws.store_backed = true;
                        ws.docs()
                            .iter()
                            .map(|doc| doc.id.clone())
                            .find(|id| {
                                Some(id) != shown.as_ref() && ws.doc_crdt_revision(id).is_none()
                            })
                            .expect("a page without stored content")
                    });
                    show_page(rt, &missing);
                },
                show_page,
            ),
        ];
        for (label, leave, come_back) in cases {
            let mut rt =
                IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
                    .expect("shell runtime");
            let _ = rt.render_frame(0.1);
            assert_eq!(rt.document_selection_geometry().menu_request_seq, 0);
            show_test_pages(&mut rt);
            tap(&mut rt, 1, "mobile.home.doc.");
            focus_page_text(&mut rt);
            rt.app
                .update(|cx| {
                    rt.view()
                        .update(cx, |view, _, _| view.bump_selection_menu_request_seq())
                })
                .expect("page editor");
            let doc_id = with_shell(&mut rt, |shell| {
                shell.state.page_doc_id().expect("page").to_owned()
            });
            let shown = rt.document_selection_geometry();
            assert_eq!(
                (shown.has_selection, shown.menu_request_seq),
                (true, 1),
                "{label}"
            );

            leave(&mut rt);
            let away = rt.document_selection_geometry();
            assert_eq!(
                (away.has_selection, away.action_mask, away.menu_request_seq),
                (false, 0, 1),
                "{label}"
            );

            come_back(&mut rt, &doc_id);
            let back = rt.document_selection_geometry();
            assert_eq!(
                (back.has_selection, back.menu_request_seq),
                (true, 1),
                "{label}"
            );
        }
    }

    fn open_sheet(rt: &mut IosEditorRuntime, sheet: MobileSheet) {
        if let Some(shell) = rt.root.shell() {
            let _ = rt.app.update(|cx| {
                shell.update(cx, |s, _, cx| {
                    s.state.open_sheet(sheet, 0.0);
                    cx.notify();
                })
            });
        }
        let _ = rt.render_frame(0.7);
    }

    fn active_sheet(rt: &IosEditorRuntime) -> Option<MobileSheet> {
        let shell = rt.root.shell()?;
        rt.app
            .update(|cx| shell.read_with(cx, |s, _| s.state.active_sheet))
            .ok()
    }

    fn mount(rt: &mut IosEditorRuntime, base: &std::path::Path, ids: &[&str], now_ms: i64) -> bool {
        let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        rt.mount_shell_workspaces(base, &ids, now_ms)
    }

    fn seed_empty_locals(base: &std::path::Path, ids: &[&str]) {
        use affine_store::workspace_db::{PendingDocUpdate, WorkspaceRootDoc};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for id in ids {
            runtime.block_on(async {
                let store =
                    affine_client::SqliteWorkspaceStore::open(base, "workspace", "local", id)
                        .await
                        .unwrap();
                let mut root = WorkspaceRootDoc::new(*id, 1);
                let update = root.initialize_meta().unwrap().unwrap();
                store
                    .storage()
                    .push_updates_batch(
                        &[PendingDocUpdate {
                            doc_id: (*id).into(),
                            update,
                        }],
                        None,
                        1,
                    )
                    .await
                    .unwrap();
                store.close().await;
            });
        }
    }

    fn show_test_pages(rt: &mut IosEditorRuntime) {
        with_shell(rt, |shell| {
            let locale = shell.state.locale();
            let theme = shell.state.resolved_theme();
            let date = &shell.state.today_date;
            shell.state.workspace_store =
                affine_mobile::seed_showcase_state(locale, theme, date).workspace_store;
        });
    }

    fn mounted_id(rt: &IosEditorRuntime) -> Option<String> {
        let key = rt.shell.as_ref()?.sync.as_ref()?.mounted()?;
        Some(key.space_id.clone())
    }

    fn completed_ticks(rt: &IosEditorRuntime) -> u64 {
        rt.shell
            .as_ref()
            .and_then(|h| h.sync.as_ref())
            .map_or(0, HostSyncBridge::completed_ticks)
    }

    fn with_shell<R>(rt: &mut IosEditorRuntime, f: impl FnOnce(&mut MobileShellView) -> R) -> R {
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
        let _ = rt.render_frame(1.5);
        out
    }

    /// Type `text` into a new page of the shown workspace and return to Home.
    fn write_page(rt: &mut IosEditorRuntime, id: u64, text: &str) {
        let _ = tap(rt, id, "mobile.tab.new_page");
        assert_eq!(rt.shell_route(), 5);
        focus_page_text(rt);
        rt.insert_text(&text.encode_utf16().collect::<Vec<u16>>());
        back_to_home(rt);
    }

    /// Commit the edits of the shown workspace. A tick that a page load started can commit them
    /// first, and then this flush writes no row. A failed write is negative.
    fn commit_pages(rt: &mut IosEditorRuntime) {
        let rows = rt.flush_shell_workspace();
        assert!(rows >= 0, "the flush failed: {rows}");
        assert_eq!(rt.flush_shell_workspace(), 0, "nothing stays pending");
    }

    /// Open the first page of Home and return its text.
    fn read_first_page(rt: &mut IosEditorRuntime, id: u64) -> String {
        let _ = tap(rt, id, "mobile.home.doc.");
        assert_eq!(rt.shell_route(), 5);
        focus_page_text(rt);
        let text = String::from_utf16_lossy(&rt.utf16_text());
        back_to_home(rt);
        text
    }

    /// Pages that the bridge's session holds in memory.
    fn loaded_pages(rt: &IosEditorRuntime) -> usize {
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

    fn back_to_home(rt: &mut IosEditorRuntime) {
        for _ in 0..4 {
            if rt.shell_route() == 1 {
                return;
            }
            assert!(rt.handle_back());
            let _ = rt.render_frame(0.9);
        }
        assert_eq!(rt.shell_route(), 1, "back must reach Home");
    }

    #[test]
    fn new_page_tap_with_event_timestamp_survives_slow_scheduler_clock() {
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
            .expect("shell runtime");
        show_test_pages(&mut rt);
        let _ = rt.render_frame(0.1);
        assert_eq!(rt.shell_route(), 1, "launch shows Home");

        let (_, x, y) = node_center(&rt, "mobile.tab.new_page").expect("new_page node");
        rt.dispatch_touch_at(10, 0, x, y, Some(10_000));
        rt.dispatcher
            .advance_test_clock(std::time::Duration::from_millis(600));
        rt.dispatch_touch_at(10, 2, x, y, Some(10_016));
        let _ = rt.render_frame(10.0);
        assert_eq!(
            rt.shell_route(),
            5,
            "16 ms event-timestamped tap must open Page even after a 600 ms scheduler stall"
        );
    }

    #[test]
    fn shell_routes_page_ime_search_ime_and_back_coordinator() {
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
            .expect("shell runtime");
        show_test_pages(&mut rt);
        let _ = rt.render_frame(0.1);
        assert_eq!(rt.shell_route(), 1, "launch shows Home");
        assert!(node_center(&rt, "mobile.tab.new_page").is_some());
        assert!(node_center(&rt, "mobile.home.quick_search").is_some());
        assert!(!rt.wants_software_keyboard() && rt.utf16_len() == 0);

        // Home row tap opens the Page route; the embedded editor owns text input.
        let row = tap(&mut rt, 1, "mobile.home.doc.");
        assert_eq!(rt.shell_route(), 5, "tapping {row} opens the page");
        focus_page_text(&mut rt);
        let before = rt.utf16_len();
        rt.insert_text(&"Hi 世界".encode_utf16().collect::<Vec<u16>>());
        let text = String::from_utf16_lossy(&rt.utf16_text());
        assert!(text.contains("Hi 世界"), "page text {text:?}");
        assert_eq!(rt.utf16_len(), before + 5);
        let sel = rt.selected_range();
        assert!(rt.caret_rect(sel.location).is_some());
        let (start, end) = rt.doc_document_bounds().expect("document bounds");
        assert!(start.valid && end.valid);
        assert!(rt.doc_caret_rect_for_token(end.endpoint_token).is_some());
        let rect = rt.caret_rect(sel.location).expect("caret");
        assert!(
            rt.closest_offset(AffinePoint {
                x: rect.x,
                y: rect.y + rect.height * 0.5,
            })
            .is_some()
        );

        // Modal sheets hide the page editor from the native input system until Back.
        let page_text = rt.utf16_text();
        for sheet in [MobileSheet::DocActions, MobileSheet::WorkspaceSelector] {
            open_sheet(&mut rt, sheet);
            assert_eq!(active_sheet(&rt), Some(sheet));
            assert!(rt.shell_blocks_text_input());
            // Text and composition edits under the sheet are dropped.
            rt.insert_text(&"LEAK".encode_utf16().collect::<Vec<u16>>());
            rt.set_marked_text(
                &"ni".encode_utf16().collect::<Vec<u16>>(),
                AffineUtf16Range {
                    location: 2,
                    length: 0,
                },
            );
            let _ = rt.render_frame(0.75);
            assert!(rt.utf16_text().is_empty(), "{sheet:?} input text");
            assert_eq!(rt.marked_range().length, 0, "{sheet:?} marked text");
            assert!(
                rt.app.update(|cx| rt.root.editor(cx)).is_none(),
                "{sheet:?}"
            );
            assert!(rt.doc_document_bounds().is_none(), "{sheet:?}");
            assert!(rt.handle_back(), "back closes {sheet:?}");
            let _ = rt.render_frame(0.8);
            assert_eq!(active_sheet(&rt), Some(MobileSheet::None));
            assert_eq!(
                rt.shell_route(),
                5,
                "back after {sheet:?} stays on the page"
            );
            focus_page_text(&mut rt);
            assert_eq!(rt.utf16_text(), page_text, "{sheet:?} keeps the page text");
        }

        // Back leaves the page; the page editor no longer owns input.
        assert!(rt.handle_back());
        let _ = rt.render_frame(1.0);
        assert_eq!(rt.shell_route(), 1);
        assert_eq!(rt.utf16_len(), 0);
        assert!(rt.doc_document_bounds().is_none());

        // Search tab, then the field: one keyboard request, and IME text reaches the query.
        let _ = rt.take_software_keyboard_request();
        let _ = tap(&mut rt, 2, "mobile.home.quick_search");
        assert_eq!(rt.shell_route(), 4);
        let _ = tap(&mut rt, 3, "mobile.search.input");
        assert!(rt.take_software_keyboard_request() && rt.wants_software_keyboard());
        assert!(!rt.is_surface_readonly());
        assert_eq!(rt.utf16_len(), 0, "Search launches with an empty query");
        rt.set_marked_text(
            &"tong".encode_utf16().collect::<Vec<u16>>(),
            AffineUtf16Range {
                location: 4,
                length: 0,
            },
        );
        assert_eq!(rt.marked_range().length, 4);
        let marked = rt.marked_range();
        rt.replace_range(marked, &"同步".encode_utf16().collect::<Vec<u16>>());
        rt.unmark_text();
        assert_eq!(String::from_utf16_lossy(&rt.utf16_text()), "同步");

        // Back steps through the history to Home, then yields to the platform.
        let mut steps = 0;
        while rt.handle_back() {
            steps += 1;
            assert!(steps < 8, "back must reach the root route");
        }
        assert_eq!(rt.shell_route(), 1);
        assert!(!rt.handle_back());

        // The Home workspace button opens a modal sheet and Back dismisses it.
        tap(&mut rt, 4, "mobile.home.workspace_btn");
        assert_eq!(active_sheet(&rt), Some(MobileSheet::WorkspaceSelector));
        assert!(rt.shell_blocks_text_input());
        assert!(rt.handle_back());
        let _ = rt.render_frame(0.85);
        assert_eq!(active_sheet(&rt), Some(MobileSheet::None));
        assert!(!rt.shell_search_focused() && !rt.shell_blocks_text_input());
        assert_eq!(rt.shell_route(), 1);

        // The sign-in sheet focuses its field, so the keyboard text reaches the email field.
        open_sheet(&mut rt, MobileSheet::SignIn);
        assert!(rt.shell_search_focused() && !rt.shell_blocks_text_input());
        rt.insert_text(&"lin@example.com".encode_utf16().collect::<Vec<u16>>());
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
    fn first_workspace_is_read_only_until_mount_and_keeps_two_documents_on_reopen() {
        use affine_mobile::host_sync_bridge::FIRST_WORKSPACE_NAME;
        let base = std::env::temp_dir().join(format!("affine-ios-first-{}", uuid::Uuid::new_v4()));
        let id = "67e35dd7-ee96-4c93-b844-0ba9da349d7e";
        let open = || {
            IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch()).unwrap()
        };
        let mut writer = open();
        assert!(mount(&mut writer, &base, &[], 10));
        let _ = writer.render_frame(0.1);
        if let Some((_, x, y)) = node_center(&writer, "mobile.tab.new_page") {
            writer.dispatch_touch(1, 0, x, y);
            writer.dispatch_touch(1, 2, x, y);
        }
        assert_eq!(writer.shell_route(), 1);
        assert!(node_center(&writer, "mobile.home.doc.").is_none());
        assert_eq!(writer.flush_shell_workspace(), -1);
        let entry_page = crate::first_workspace::prepare_first_workspace(&base, id, 20).unwrap();
        assert_eq!(
            crate::first_workspace::prepare_first_workspace(&base, id, 21).unwrap(),
            entry_page,
        );
        assert!(mount(&mut writer, &base, &[id], 22));
        assert_eq!(writer.mounted_local_workspace_id(), Some(id));
        assert_eq!(
            with_shell(&mut writer, |s| s
                .state
                .active_workspace()
                .summary
                .name
                .clone()),
            FIRST_WORKSPACE_NAME
        );
        assert!(read_first_page(&mut writer, 1).contains("Welcome to AFFiNE"));
        let initial_docs: Vec<String> = with_shell(&mut writer, |s| {
            s.state
                .active_workspace()
                .docs()
                .iter()
                .map(|doc| doc.id.clone())
                .collect()
        });
        assert_eq!(initial_docs.len(), 2);
        assert!(initial_docs.iter().any(|id| id == &entry_page));
        write_page(&mut writer, 2, "First persisted body");
        write_page(&mut writer, 3, "Second persisted body");
        commit_pages(&mut writer);
        drop(writer);

        let mut reader = open();
        assert!(mount(&mut reader, &base, &[id], 30));
        assert_eq!(reader.mounted_local_workspace_id(), Some(id));
        let docs = with_shell(&mut reader, |s| {
            s.state
                .active_workspace()
                .docs()
                .iter()
                .map(|doc| doc.id.clone())
                .filter(|id| !initial_docs.iter().any(|init| init == id))
                .collect::<Vec<_>>()
        });
        assert_eq!(docs.len(), 2);
        let mut bodies = Vec::new();
        for id in docs {
            with_shell(&mut reader, |s| {
                s.state.open_doc(&id, Origin::Direct(DirectKind::Link))
            });
            focus_page_text(&mut reader);
            bodies.push(String::from_utf16_lossy(&reader.utf16_text()));
            back_to_home(&mut reader);
        }
        bodies.sort();
        assert_eq!(bodies, ["First persisted body", "Second persisted body"]);
        drop(reader);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn shell_appends_a_workspace_without_reopening_the_editor_and_restores_the_last_store() {
        let base =
            std::env::temp_dir().join(format!("affine-ios-shell-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        seed_empty_locals(&base, &["ws-a"]);
        let mut writer =
            IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
                .expect("shell runtime");
        assert!(mount(&mut writer, &base, &[], 10));
        assert!(mount(&mut writer, &base, &["ws-a"], 11));
        let _ = writer.render_frame(0.1);
        assert_eq!(mounted_id(&writer).as_deref(), Some("ws-a"));
        assert!(
            node_center(&writer, "mobile.home.doc.").is_none(),
            "no showcase rows"
        );
        write_page(&mut writer, 1, "Durable A");
        tap(&mut writer, 2, "mobile.home.doc.");
        focus_page_text(&mut writer);
        let editor = writer.app.update(|cx| writer.root.editor(cx)).unwrap();
        let text = writer.utf16_text();
        assert_eq!(String::from_utf16_lossy(&text), "Durable A");

        seed_empty_locals(&base, &["ws-b"]);
        assert!(mount(&mut writer, &base, &["ws-a", "ws-b"], 12));
        assert!(!mount(&mut writer, &base, &["ws-a", "ws-b"], 13));
        assert_eq!(mounted_id(&writer).as_deref(), Some("ws-a"));
        let current = writer.app.update(|cx| writer.root.editor(cx)).unwrap();
        assert_eq!(editor.entity_id(), current.entity_id());
        assert_eq!(writer.utf16_text(), text);
        let listed = with_shell(&mut writer, |s| {
            s.state
                .workspace_store
                .iter()
                .map(|workspace| workspace.scope.workspace_id.clone())
                .collect::<Vec<_>>()
        });
        assert_eq!(listed, ["ws-a", "ws-b"]);
        back_to_home(&mut writer);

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
            IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
                .expect("reader shell");
        assert!(mount(&mut reader, &base, &["ws-a", "ws-b"], 20));
        let _ = reader.render_frame(0.1);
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
    fn shell_share_inbox_writes_through_the_mounted_workspace_and_keeps_the_open_page_edit() {
        use affine_store::share_ingest::SharePayloadKind;
        let base =
            std::env::temp_dir().join(format!("affine-ios-shell-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        seed_empty_locals(&base, &["ws-share"]);
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
            .expect("shell runtime");
        assert!(mount(&mut rt, &base, &["ws-share"], 10));
        let _ = rt.render_frame(0.1);
        // An edit in the open page that no tick or flush committed yet.
        let _ = tap(&mut rt, 1, "mobile.tab.new_page");
        focus_page_text(&mut rt);
        rt.insert_text(&"In flight".encode_utf16().collect::<Vec<u16>>());
        // The share inbox writes a page while the shell's store is detached, then the shell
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
        let outcome = rt.ingest_share_into_shell("ws-share", &request, &[]);
        assert!(outcome.is_some_and(|written| written.is_ok()));
        assert!(
            rt.ingest_share_into_shell("ws-other", &request, &[])
                .is_none(),
            "an unlisted workspace cannot take writes"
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
            std::env::temp_dir().join(format!("affine-ios-shell-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        seed_empty_locals(&base, &["ws-link"]);
        let mut writer =
            IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
                .expect("writer shell");
        assert!(mount(&mut writer, &base, &["ws-link"], 10));
        let _ = writer.render_frame(0.1);
        write_page(&mut writer, 1, "Linked page");
        commit_pages(&mut writer);
        let doc_id = with_shell(&mut writer, |s| {
            s.state.active_workspace().docs()[0].id.clone()
        });
        drop(writer);

        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
            .expect("shell runtime");
        let _ = rt.render_frame(0.1);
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
        assert!(mount(&mut rt, &base, &["ws-link"], 20));
        let _ = rt.render_frame(0.2);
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
    fn scrolled_search_field_maps_caret_rects_and_touches_to_the_same_offsets() {
        const QUERY: &str =
            "local drafts and offline-first collaborative workspace synchronization notes";
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
            .expect("shell runtime");
        let _ = rt.render_frame(0.1);
        tap(&mut rt, 1, "mobile.home.quick_search");
        assert_eq!(rt.shell_route(), 4);
        tap(&mut rt, 2, "mobile.search.input");
        assert!(rt.shell_search_focused());
        rt.insert_text(&QUERY.encode_utf16().collect::<Vec<u16>>());
        for frame in 0..3 {
            let _ = rt.render_frame(3.0 + f64::from(frame));
        }
        let shell = rt.root.shell().expect("mobile shell");
        let scroll = rt
            .app
            .update(|cx| shell.read_with(cx, |s, _| s.state.search_scroll.offset));
        assert!(scroll.expect("search scroll offset") > 0.0);
        let len = QUERY.encode_utf16().count() as u32;
        // The caret rect of each offset, given back as a touch, lands on the same offset: the
        // end of the line, the start of `notes`, and the start of `synchronization`.
        for offset in [len, len - 5, len - 21] {
            let rect = rt.caret_rect(offset).expect("caret rect");
            let touched = rt.closest_offset(AffinePoint {
                x: rect.x + rect.width / 2.0,
                y: rect.y + rect.height / 2.0,
            });
            assert_eq!(touched, Some(offset), "{rect:?}");
        }
        let end = rt.caret_rect(len).expect("caret rect");
        let location = rt
            .closest_offset(AffinePoint {
                x: end.x + end.width / 2.0,
                y: end.y + end.height / 2.0,
            })
            .expect("offset");
        rt.set_selected_range(AffineUtf16Range {
            location,
            length: 0,
        });
        rt.insert_text(&"!".encode_utf16().collect::<Vec<u16>>());
        assert_eq!(
            String::from_utf16_lossy(&rt.utf16_text()),
            format!("{QUERY}!")
        );
    }

    fn sign_in_and_list_cloud_notebook(rt: &mut IosEditorRuntime) {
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
    fn shell_mounts_a_cloud_workspace_offline_and_restores_it_once_the_catalog_lists_it() {
        // No cloud runtime runs while this test does.
        let _guard = crate::cloud::active_cloud_test_guard();
        let base =
            std::env::temp_dir().join(format!("affine-ios-shell-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        seed_empty_locals(&base, &["ws-local"]);
        // A cloud workspace that the catalog lists mounts through the production binder without
        // a running cloud runtime and keeps its edits.
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
            .expect("shell runtime");
        assert!(mount(&mut rt, &base, &["ws-local"], 10));
        sign_in_and_list_cloud_notebook(&mut rt);
        with_shell(&mut rt, |s| s.state.select_workspace(1, 20.0));
        rt.sync_shell_workspace();
        assert_eq!(mounted_id(&rt).as_deref(), Some("cloud-notebook"));
        write_page(&mut rt, 1, "Cloud page");
        commit_pages(&mut rt);
        drop(rt);
        // Two restarts before the catalog arrives show the local workspace and keep the choice.
        for now_ms in [30, 40] {
            let mut rt =
                IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
                    .expect("shell runtime");
            assert!(mount(&mut rt, &base, &["ws-local"], now_ms));
            assert_eq!(mounted_id(&rt).as_deref(), Some("ws-local"));
            drop(rt);
        }
        // Once the catalog lists it, the cloud workspace mounts again and decodes no page.
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
            .expect("shell runtime");
        assert!(mount(&mut rt, &base, &[], 50));
        assert!(!mount(&mut rt, &base, &["missing-local"], 50));
        assert_eq!(mounted_id(&rt), None);
        assert!(rt.open_shell_url("affine://workspace/cloud-notebook/unknown"));
        sign_in_and_list_cloud_notebook(&mut rt);
        rt.sync_shell_workspace();
        assert_eq!(mounted_id(&rt).as_deref(), Some("cloud-notebook"));
        assert_eq!(loaded_pages(&rt), 0, "a restored mount decodes no page");
        assert_eq!(read_first_page(&mut rt, 2), "Cloud page");
        assert!(mount(&mut rt, &base, &["ws-local"], 51));
        assert_eq!(mounted_id(&rt).as_deref(), Some("cloud-notebook"));
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shell_workspace_links_open_their_page_in_the_view_mode_of_the_link() {
        use affine_mobile::state::DocMode;
        let base =
            std::env::temp_dir().join(format!("affine-ios-shell-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        seed_empty_locals(&base, &["ws-link"]);
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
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
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
            .expect("shell runtime");
        let _ = rt.render_frame(0.1);
        assert_eq!(rt.shell_route(), 1);

        // Start CloudRuntime AFTER new_shell to exercise real late-binding through active_slot().
        let cloud = CloudRuntime::start(CloudConfig {
            installation_id: "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d".into(),
            device_name: Some("iPhone".into()),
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
    }

    #[test]
    fn shell_export_sheet_offers_png_beside_markdown_and_pdf() {
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
            .expect("shell runtime");
        show_test_pages(&mut rt);
        let _ = rt.render_frame(0.1);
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
        let rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch())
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
    fn contributed_overlays_route_text_and_restore_the_editor() {
        use std::{
            cell::{Cell, RefCell},
            ops::Range,
            rc::Rc,
        };

        use affine_mobile::contributions::{
            ContributedPresentation, ContributedSheet, HeaderAction, HeaderActionSurface,
            SheetHandle, WindowContributions,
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
                                CHILD_BOUNDS.with(|cell| cell.set(Some(bounds)));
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
            static CHILD_BOUNDS: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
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
            let sheets = slots.sheets();
            let home_sheets = sheets.clone();
            slots.add_header_action(HeaderAction {
                id: "contrib.open.full",
                label: "Open composer",
                label_in: None,
                surface: HeaderActionSurface::Home,
                icon: ui_tokens::icons::INFORMATION,
                visible: None,
                run: Rc::new(move |_, cx| {
                    home_sheets.open_bottom_sheet("contrib.text.full", cx);
                }),
            });
            SHEETS.with(|c| *c.borrow_mut() = Some(sheets));
        }

        let mut launch = launch();
        launch.configure = Some(configure);
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch)
            .expect("shell runtime");
        let _ = rt.render_frame(0.1);
        let sheets = SHEETS.with(|c| c.borrow().clone()).expect("sheet handle");
        assert!(
            !rt.wants_software_keyboard(),
            "Home starts with the keyboard down"
        );
        let (_, x, y) = node_center(&rt, "contrib.open.full").expect("Home action bounds");
        rt.dispatch_touch(9, 0, x, y);
        rt.dispatch_touch(9, 2, x, y);
        assert_eq!(active_sheet(&rt), Some(MobileSheet::Contributed));
        assert!(
            !rt.wants_software_keyboard() && !rt.take_software_keyboard_request(),
            "overlay focus does not summon the keyboard before a field takes input"
        );

        let center = CHILD_BOUNDS
            .with(|cell| cell.get())
            .expect("input bounds")
            .center();
        let (x, y) = (center.x.into(), center.y.into());
        assert!(rt.should_forward_touch_immediately(x, y));
        rt.dispatch_touch(10, 0, x, y);
        assert!(
            !rt.take_software_keyboard_request(),
            "touch down does not summon the keyboard"
        );
        rt.dispatch_touch(10, 2, x, y);
        assert!(
            rt.take_software_keyboard_request(),
            "the first tap requests the keyboard"
        );
        assert!(rt.wants_software_keyboard() && !rt.is_surface_readonly());
        assert!(rt.app.update(|cx| sheets.close_bottom_sheet(cx)));
        let _ = rt.render_frame(0.3);

        show_test_pages(&mut rt);
        tap(&mut rt, 1, "mobile.home.doc.");
        assert_eq!(rt.shell_route(), 5);
        focus_page_text(&mut rt);
        let page_before = rt.utf16_text();
        let selection_before = rt
            .current_selection_doc_positions()
            .expect("document selection");

        for (step, sheet_id) in [
            "contrib.text.sheet",
            "contrib.text.full",
            "contrib.text.dock",
        ]
        .into_iter()
        .enumerate()
        {
            CHILD_TEXT.with(|c| c.borrow().borrow_mut().clear());
            CHILD_KEYS.with(|c| c.borrow().borrow_mut().clear());
            assert!(rt.app.update(|cx| sheets.open_bottom_sheet(sheet_id, cx)));
            let _ = rt.render_frame(1.0 + step as f64);
            assert!(
                !rt.document_selection_geometry().has_selection,
                "{sheet_id}"
            );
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
            let _ = rt.render_frame(1.5 + step as f64);
            assert!(!rt.shell_blocks_text_input(), "{sheet_id}");
            assert!(rt.shell_search_focused(), "{sheet_id}");
            assert!(rt.wants_software_keyboard(), "{sheet_id}");
            assert!(!rt.is_surface_readonly(), "{sheet_id}");

            rt.insert_text(&"hi".encode_utf16().collect::<Vec<u16>>());
            rt.set_marked_text(
                &"ni".encode_utf16().collect::<Vec<u16>>(),
                AffineUtf16Range {
                    location: 2,
                    length: 0,
                },
            );
            assert_eq!(rt.marked_range().length, 2, "{sheet_id}");
            let marked = rt.marked_range();
            rt.replace_range(marked, &"好!".encode_utf16().collect::<Vec<u16>>());
            rt.delete_backward();
            rt.dispatch_key_down("enter", None, false, false, false, false);
            assert_eq!(
                CHILD_TEXT.with(|c| c.borrow().borrow().clone()),
                "hi好",
                "{sheet_id}"
            );
            assert_eq!(
                CHILD_KEYS.with(|c| c.borrow().borrow().clone()),
                vec!["backspace".to_string(), "enter".to_string()],
                "{sheet_id}"
            );

            // Blurring the child input blocks text and hides the keyboard while the sheet is open.
            let _ = rt
                .app
                .update(|cx| shell.update(cx, |_, window, cx| window.blur(cx)));
            let _ = rt.render_frame(1.7 + step as f64);
            assert!(rt.shell_blocks_text_input(), "{sheet_id} blurred");
            assert!(!rt.wants_software_keyboard(), "{sheet_id} blurred");
            rt.insert_text(&"LEAK".encode_utf16().collect::<Vec<u16>>());
            assert_eq!(
                CHILD_TEXT.with(|c| c.borrow().borrow().clone()),
                "hi好",
                "{sheet_id} blurred drops text"
            );

            assert!(rt.app.update(|cx| sheets.close_bottom_sheet(cx)));
            let _ = rt.render_frame(2.0 + step as f64);
            assert_eq!(
                rt.current_selection_doc_positions(),
                Some(selection_before),
                "{sheet_id}"
            );
        }

        let shell = rt.root.shell().expect("shell");
        for (step, sheet_id) in [
            "contrib.text.sheet",
            "contrib.text.full",
            "contrib.text.dock",
        ]
        .into_iter()
        .enumerate()
        {
            let frame = 4.0 + step as f64;
            assert!(rt.app.update(|cx| sheets.open_bottom_sheet(sheet_id, cx)));
            let _ = rt.render_frame(frame);
            rt.dispatcher
                .advance_test_clock(std::time::Duration::from_secs(1));
            let child_focus = CHILD_FOCUS
                .with(|c| c.borrow().clone())
                .expect("child focus");
            rt.app
                .update(|cx| shell.update(cx, |_, window, cx| window.focus(&child_focus, cx)))
                .expect("focus field");
            let _ = rt.render_frame(frame + 0.2);
            assert!(rt.shell_search_focused(), "{sheet_id}");
            rt.set_marked_text(
                &"ni".encode_utf16().collect::<Vec<u16>>(),
                AffineUtf16Range {
                    location: 0,
                    length: 0,
                },
            );
            assert_eq!(rt.marked_range().length, 2, "{sheet_id}");
            rt.window
                .state
                .borrow_mut()
                .pending_text_input_changes
                .clear();
            assert!(rt.app.update(|cx| sheets.close_bottom_sheet(cx)));
            let _ = rt.render_frame(frame + 0.4);
            assert!(
                !rt.shell_blocks_text_input() && rt.wants_software_keyboard(),
                "{sheet_id}",
            );
            assert_eq!(rt.marked_range().length, 0, "{sheet_id}");
            rt.unmark_text();
            assert_eq!(rt.utf16_text(), page_before, "{sheet_id}");
            let changes =
                std::mem::take(&mut rt.window.state.borrow_mut().pending_text_input_changes);
            assert!(
                changes.contains(&ui::TextInputStateChange::ContentChanged)
                    && !changes.contains(&ui::TextInputStateChange::FocusLost),
                "{sheet_id}: {changes:?}"
            );
        }

        // Ordinary contributed sheets without text input still block text input.
        assert!(
            rt.app
                .update(|cx| sheets.open_bottom_sheet("contrib.plain", cx))
        );
        let _ = rt.render_frame(7.0);
        assert!(rt.shell_blocks_text_input());
        assert!(!rt.wants_software_keyboard());
        rt.insert_text(&"LEAK".encode_utf16().collect::<Vec<u16>>());
        assert!(rt.app.update(|cx| sheets.close_bottom_sheet(cx)));
        let _ = rt.render_frame(7.5);

        // Underlying page prose stayed untouched across every overlay.
        focus_page_text(&mut rt);
        assert_eq!(rt.utf16_text(), page_before);

        assert!(
            rt.app
                .update(|cx| sheets.open_bottom_sheet("contrib.text.dock", cx))
        );
        let _ = rt.render_frame(8.0);
        let child_focus = CHILD_FOCUS
            .with(|c| c.borrow().clone())
            .expect("child focus");
        rt.app
            .update(|cx| shell.update(cx, |_, window, cx| window.focus(&child_focus, cx)))
            .expect("focus field");
        let _ = rt.render_frame(8.2);
        assert!(rt.shell_search_focused());
        let passive = ContributedPresentation::BottomDock {
            captures_input: false,
        };
        assert!(rt.app.update(|cx| sheets.set_presentation(passive, cx)));
        let _ = rt.render_frame(8.4);
        assert_eq!(
            rt.app.update(|cx| sheets.active_presentation(cx)),
            Some(passive)
        );
        assert!(!rt.shell_search_focused() && !rt.shell_blocks_text_input());
        assert!(rt.wants_software_keyboard() && !rt.is_surface_readonly());
        assert_eq!(rt.utf16_text(), page_before);
        let selection = rt.selected_range();
        rt.insert_text(&"PAGE".encode_utf16().collect::<Vec<u16>>());
        let mut expected = page_before;
        let start = selection.location as usize;
        expected.splice(
            start..start + selection.length as usize,
            "PAGE".encode_utf16(),
        );
        assert_eq!(rt.utf16_text(), expected);
        assert_eq!(active_sheet(&rt), Some(MobileSheet::None));
    }

    #[test]
    fn text_tap_restores_dismissed_keyboard_except_when_read_only_or_under_passive_dock() {
        use std::{cell::RefCell, rc::Rc};

        use affine_mobile::contributions::{
            ContributedPresentation, ContributedSheet, SheetHandle, WindowContributions,
        };
        use ui::{Context, IntoElement, Render, Window, div};

        struct DockView;
        impl Render for DockView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        thread_local! {
            static SHEETS: RefCell<Option<SheetHandle>> = const { RefCell::new(None) };
        }

        fn configure(slots: &mut WindowContributions<'_>) {
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.passive.dock",
                title: "Preview",
                title_in: None,
                takes_text: false,
                presentation: ContributedPresentation::BottomDock {
                    captures_input: false,
                },
                visible: None,
                build: Rc::new(|_, _, cx| cx.new(|_| DockView).into()),
            });
            SHEETS.with(|c| *c.borrow_mut() = Some(slots.sheets()));
        }

        let mut launch = launch();
        launch.configure = Some(configure);
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch)
            .expect("shell runtime");
        show_test_pages(&mut rt);
        let _ = rt.render_frame(0.1);
        tap(&mut rt, 1, "mobile.home.doc.");
        focus_page_text(&mut rt);
        let sheets = SHEETS.with(|c| c.borrow().clone()).expect("sheet handle");
        assert!(
            !rt.restore_software_keyboard_after_text_tap(),
            "a keyboard that is up needs no restore"
        );

        for (step, (label, readonly, dock, restored)) in [
            ("editable page", false, false, true),
            ("read-only page", true, false, false),
            ("open passive dock", false, true, false),
            ("closed passive dock", false, false, true),
        ]
        .into_iter()
        .enumerate()
        {
            let frame = 2.0 + step as f64;
            rt.set_page_readonly(readonly);
            if dock {
                assert!(
                    rt.app
                        .update(|cx| sheets.open_bottom_sheet("contrib.passive.dock", cx))
                );
            } else {
                rt.app.update(|cx| sheets.close_bottom_sheet(cx));
            }
            let _ = rt.app.update(|cx| {
                rt.view()
                    .update(cx, |v, _, cx| v.set_software_keyboard_visible(false, cx))
            });
            let _ = rt.render_frame(frame);
            assert!(!rt.wants_software_keyboard(), "{label}");
            assert_eq!(
                rt.restore_software_keyboard_after_text_tap(),
                restored,
                "{label}"
            );
            assert_eq!(rt.wants_software_keyboard(), restored, "{label}");
        }
    }

    #[test]
    fn ios_touch_forwarding_bypasses_text_interaction_on_floating_keyboard_toolbar_action() {
        use std::{
            rc::Rc,
            sync::atomic::{AtomicUsize, Ordering},
        };

        use affine_mobile::contributions::{KeyboardToolbarAction, WindowContributions};

        static TAPS: AtomicUsize = AtomicUsize::new(0);
        fn configure(slots: &mut WindowContributions<'_>) {
            slots.add_keyboard_toolbar_action(KeyboardToolbarAction {
                id: "contrib.kb.float_btn",
                label: "Action",
                label_in: None,
                icon: ui_tokens::icons::INFORMATION,
                visible: None,
                run: Rc::new(|_, _| {
                    TAPS.fetch_add(1, Ordering::SeqCst);
                }),
            });
        }
        TAPS.store(0, Ordering::SeqCst);

        let mut launch = launch();
        launch.configure = Some(configure);
        let mut rt = IosEditorRuntime::new_shell(390.0, 844.0, 3.0, FormFactor::Phone, &launch)
            .expect("shell runtime");
        show_test_pages(&mut rt);
        let _ = rt.render_frame(0.1);
        tap(&mut rt, 1, "mobile.home.doc.");
        assert_eq!(rt.shell_route(), 5);
        focus_page_text(&mut rt);
        // Seed enough prose lines so body text sits directly behind the floating keyboard button.
        let prose = "Line of editable document body text.\n".repeat(16);
        rt.insert_text(&prose.encode_utf16().collect::<Vec<u16>>());
        rt.set_insets(crate::AffineWindowInsets {
            safe_top: 0.0,
            safe_right: 0.0,
            safe_bottom: 0.0,
            safe_left: 0.0,
            ime_bottom: 280.0,
        });
        let _ = rt.render_frame(1.0);
        let _ = rt.render_frame(1.1);

        let shell = rt.root.shell().expect("shell");
        let rect = rt
            .app
            .update(|cx| {
                shell.read_with(cx, |s, _| {
                    s.published_a11y_tree()
                        .nodes
                        .get("contrib.kb.float_btn")
                        .map(|n| n.bounds)
                })
            })
            .ok()
            .flatten();
        // Query measured floating bar geometry via `hit_tests_floating_overlay` scan around the
        // bottom-end corner above the keyboard toolbar.
        let btn_center = rect
            .filter(|b| b.width > 0.0 && b.height > 0.0)
            .map(|b| (b.x + b.width * 0.5, b.y + b.height * 0.5))
            .unwrap_or_else(|| {
                let y = 844.0 - 280.0 - playground::overlays::KEYBOARD_TOOLBAR_HEIGHT - 4.0 - 22.0;
                (390.0 - 8.0 - 22.0, y)
            });
        let (btn_x, btn_y) = btn_center;

        let hits_floating = rt
            .app
            .update(|cx| shell.read_with(cx, |s, _| s.hit_tests_floating_overlay(btn_x, btn_y)))
            .expect("read shell");
        assert!(
            hits_floating,
            "floating button at ({btn_x}, {btn_y}) must register as a floating shell overlay"
        );
        // Prose in the same horizontal band outside the floating bar still yields to UITextInteraction.
        let prose_x = 120.0;
        assert!(
            !rt.should_forward_touch_immediately(prose_x, btn_y),
            "prose at ({prose_x}, {btn_y}) must stay owned by UITextInteraction"
        );
        // Touch on the floating shell button bypasses UITextInteraction immediately and triggers run().
        assert!(
            rt.should_forward_touch_immediately(btn_x, btn_y),
            "floating shell button at ({btn_x}, {btn_y}) must bypass UITextInteraction"
        );
        rt.dispatch_touch(10, 0, btn_x, btn_y);
        rt.dispatch_touch(10, 2, btn_x, btn_y);
        let _ = rt.render_frame(1.5);
        assert_eq!(TAPS.load(Ordering::SeqCst), 1);

        // Once the floating bar hides (page switched to read-only), hit-testing clears on the next frame.
        with_shell(&mut rt, |s| s.state.toggle_page_readonly());
        let _ = rt.render_frame(2.0);
        let hits_after = rt
            .app
            .update(|cx| shell.read_with(cx, |s, _| s.hit_tests_floating_overlay(btn_x, btn_y)))
            .expect("read shell");
        assert!(!hits_after);
    }
}
