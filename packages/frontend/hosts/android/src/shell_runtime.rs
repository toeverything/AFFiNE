//! Mobile product shell mounted as the root view of [`AndroidEditorRuntime`].
//!
//! The shell owns routes, sheets, Search input, and the embedded page editor. The runtime
//! routes text input to whichever of them has focus, runs the platform back action through
//! `MobileBackCoordinator`, and keeps one local SQLite workspace in step with the shell: it
//! loads each page when the shell opens it and commits edits every second.

use std::{
    path::Path,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use affine_mobile::{
    BackOutcome, MobileBackCoordinator, MobileRoute, MobileSheet, MobileShellView, MobileTab,
    NativeSelectionUi, ThemePreference,
};
use playground::{FormFactor, PlaygroundTheme};
use ui::AppContext;

use super::{
    editor_runtime::AndroidEditorRuntime,
    runtime_root::{MountedWorkspace, RuntimeRoot, ShellHost},
    shell_workspace::{ShellLaunch, ShellWorkspace},
};

/// Interval between commits of the shell's edits to its SQLite workspace.
const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(1);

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
    /// Mount the mobile shell with the showcase workspaces until a local workspace is mounted.
    pub(crate) fn new_shell(
        width_dp: f32,
        height_dp: f32,
        density: f32,
        form_factor: FormFactor,
        launch: &ShellLaunch,
    ) -> Option<Self> {
        let state = launch.showcase_state();
        let host = ShellHost {
            a11y: affine_mobile::InMemoryPlatformAccessibility::new(),
            workspace: None,
        };
        let sink = host.a11y.clone();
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
                    shell.set_cloud_host(super::cloud::active_mobile_cloud_host());
                    shell.set_public_reader(super::cloud::active_public_doc_reader());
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

    /// Close a sheet, the drawer, or the page, or step back through the route history.
    /// Returns `false` at the root route, where the platform handles back.
    pub(crate) fn shell_back(&mut self) -> bool {
        let Some(shell) = self.root.shell() else {
            return false;
        };
        let handled = self.app.update(|cx| {
            shell.update(cx, |s, _, cx| {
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

    /// Whether a shell text field holds keyboard focus: Search with no sheet above it, or the
    /// drawer filter.
    pub(crate) fn shell_search_focused(&self) -> bool {
        self.shell_text_focus() == Some(true)
    }

    /// Whether a sheet covers the shell while no shell text field has focus. Text and
    /// composition edits are then dropped instead of reaching the page editor under the sheet.
    pub(crate) fn shell_blocks_text_input(&self) -> bool {
        self.shell_text_focus() == Some(false)
    }

    /// `Some(true)` when a shell text field has focus, `Some(false)` when a sheet covers the
    /// shell without one, and `None` when the shell takes no part in text input.
    fn shell_text_focus(&self) -> Option<bool> {
        let shell = self.root.shell()?;
        self.app
            .update(|cx| {
                shell.update(cx, |s, window, _| {
                    let focused = s.search_focus.is_focused(window);
                    match s.state.active_sheet {
                        MobileSheet::None => {
                            (s.state.route == MobileRoute::Search && focused).then_some(true)
                        }
                        MobileSheet::WorkspaceDrawer => Some(focused),
                        _ => Some(false),
                    }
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

    fn mounted_workspace(&self) -> Option<Rc<ShellWorkspace>> {
        let mounted = self.shell.as_ref()?.workspace.as_ref()?;
        Some(Rc::clone(&mounted.store))
    }

    /// Replace the showcase with the local workspace
    /// `<base_dir>/workspaces/<space_type>/<peer>/<space_id>.db`. Only the root document and
    /// `db$*` tables load now; pages load when the shell opens them.
    pub(crate) fn mount_shell_workspace(
        &mut self,
        base_dir: &Path,
        space_type: &str,
        peer: &str,
        space_id: &str,
        name: &str,
        now_ms: i64,
    ) -> bool {
        let Some(shell) = self.root.shell() else {
            return false;
        };
        if self.shell.as_ref().is_none_or(|h| h.workspace.is_some()) {
            return false;
        }
        let now = self.app.update(|cx| cx.background_executor().now());
        let Ok((workspace, bridge)) =
            ShellWorkspace::open(base_dir, space_type, peer, space_id, now_ms, now)
        else {
            return false;
        };
        let store = Rc::new(workspace);
        let autosave_store = Rc::clone(&store);
        let mounted = self.app.update(|cx| {
            let attached = shell.update(cx, |s, _, cx| {
                let launch = ShellLaunch {
                    locale: s.state.locale(),
                    today: s.state.today_date.clone(),
                    dark: s.state.system_dark,
                };
                *s.state_mut() = launch.local_workspace_state(space_id, name);
                let attached = s.attach_workspace_bridge(bridge, now_ms).is_ok();
                cx.notify();
                attached
            });
            // The task awaits the scheduler timer directly, so the drain that fires the timer
            // also runs the commit on the main thread. No background task sits in between.
            let clock = cx.background_executor().scheduler_executor();
            let autosave = cx.spawn(async move |cx| {
                loop {
                    clock.timer(AUTOSAVE_INTERVAL).await;
                    let now_ms = autosave_store.now_ms(clock.now());
                    let committed = shell.update(cx, |s, _, _| {
                        // A failed commit keeps the changes pending for the next tick.
                        let _ = autosave_store.commit(s, now_ms);
                    });
                    if committed.is_err() {
                        break;
                    }
                }
            });
            (matches!(attached, Ok(true)), autosave)
        });
        let (true, autosave) = mounted else {
            return false;
        };
        if let Some(host) = self.shell.as_mut() {
            host.workspace = Some(MountedWorkspace {
                store,
                _autosave: autosave,
            });
        }
        self.window.request_frame_now();
        true
    }

    /// Load the page that the shell shows from SQLite before it renders. A page loads once; a
    /// page whose load failed loads again when the shell shows it the next time.
    pub(crate) fn hydrate_shown_page(&mut self) {
        let (Some(shell), Some(store)) = (self.root.shell(), self.mounted_workspace()) else {
            return;
        };
        let _ = self.app.update(|cx| {
            let now_ms = store.now_ms(cx.background_executor().now());
            shell.update(cx, |s, _, cx| {
                let shown = match &s.state.route {
                    MobileRoute::Page(doc_id) => Some(doc_id.clone()),
                    _ => None,
                };
                if !store.needs_load(shown.as_deref()) {
                    return;
                }
                let Some(doc_id) = shown else {
                    return;
                };
                let Some(Ok(mut bridge)) = s.take_workspace_bridge(now_ms) else {
                    return;
                };
                let loaded = store.hydrate(&mut bridge, &doc_id, now_ms);
                if s.attach_workspace_bridge(bridge, now_ms).is_ok() && loaded {
                    cx.notify();
                }
            })
        });
    }

    /// Commit the shell's local changes to the mounted SQLite workspace now.
    /// Returns the number of written rows, or `-1` when nothing is mounted or the commit fails.
    pub(crate) fn flush_shell_workspace(&mut self) -> i64 {
        let (Some(shell), Some(store)) = (self.root.shell(), self.mounted_workspace()) else {
            return -1;
        };
        self.app
            .update(|cx| {
                let now_ms = store.now_ms(cx.background_executor().now());
                shell.read_with(cx, |s, _| store.commit(s, now_ms))
            })
            .ok()
            .and_then(Result::ok)
            .map_or(-1, |n| n.min(i64::MAX as usize) as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node_center(rt: &AndroidEditorRuntime, prefix: &str) -> Option<(f32, f32)> {
        let json = rt.shell_accessibility_json()?;
        let tree: affine_client::AccessibilityTree = serde_json::from_str(&json).ok()?;
        tree.nodes
            .values()
            .filter(|n| n.id.starts_with(prefix) && n.bounds.width > 0.0 && n.bounds.height > 0.0)
            .min_by(|a, b| a.bounds.y.total_cmp(&b.bounds.y))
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

    /// Load page `doc_id` the way `hydrate_shown_page` does, without showing it.
    fn load_page(rt: &mut AndroidEditorRuntime, doc_id: &str) -> bool {
        let (Some(shell), Some(store)) = (rt.root.shell(), rt.mounted_workspace()) else {
            return false;
        };
        rt.app
            .update(|cx| {
                shell.update(cx, |s, _, _| {
                    let Some(Ok(mut bridge)) = s.take_workspace_bridge(10) else {
                        return false;
                    };
                    let loaded = store.hydrate(&mut bridge, doc_id, 10);
                    s.attach_workspace_bridge(bridge, 10).is_ok() && loaded
                })
            })
            .unwrap_or(false)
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

        // A sheet or the drawer above the page owns touches and back: system back closes it
        // before the page editor sees back, and the page editor exposes no caret meanwhile.
        let page_text = rt.utf16_text();
        // An overlay sheet takes the focus from the editor, so the keyboard has no text; the
        // drawer leaves the focus where it is. `(sheet, the editor keeps the focus)`
        for (sheet, editor_focus) in [
            (MobileSheet::DocActions, false),
            (MobileSheet::WorkspaceDrawer, true),
        ] {
            open_sheet(&mut rt, sheet);
            // Text and composition edits under the sheet are dropped.
            rt.set_composing_text_utf16(&units("ni"), 1);
            rt.commit_text_utf16(&units("LEAK"), 1);
            let _ = rt.render_frame();
            let shown = if editor_focus {
                page_text.clone()
            } else {
                Vec::new()
            };
            assert_eq!(rt.utf16_text(), shown, "{sheet:?} input text");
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

        // The drawer filter, once it holds focus, takes text: the runtime stops dropping edits
        // and asks for the keyboard.
        open_sheet(&mut rt, MobileSheet::WorkspaceDrawer);
        if let Some(shell) = rt.root.shell() {
            let _ = rt
                .app
                .update(|cx| shell.update(cx, |s, window, cx| window.focus(&s.search_focus, cx)));
        }
        assert!(rt.shell_search_focused() && !rt.shell_blocks_text_input());
        rt.commit_text_utf16(&units("filter"), 1);
        assert!(rt.handle_back(), "back closes the drawer");
        let _ = rt.render_frame();
        assert!(!rt.shell_search_focused() && !rt.shell_blocks_text_input());
        assert_eq!(rt.shell_route(), 1);
    }

    #[test]
    fn shell_local_workspace_loads_pages_on_open_and_autosaves_every_second() {
        let base = std::env::temp_dir().join(format!(
            "affine-android-shell-workspace-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let texts = ["Durable 本地", "Second page"];
        let mut writer =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("shell runtime");
        assert!(writer.mount_shell_workspace(&base, "workspace", "local", "ws-local", "本地", 10));
        let _ = writer.render_frame();
        assert!(
            node_center(&writer, "mobile.home.doc.").is_none(),
            "no showcase rows"
        );
        for (id, text) in (1..).zip(texts) {
            tap(&mut writer, id, "mobile.tab.new_page");
            assert_eq!(writer.shell_route(), 5);
            focus_page_text(&mut writer);
            writer.commit_text_utf16(&units(text), 1);
            // A commit while a sheet covers the page never reaches the stored page.
            open_sheet(&mut writer, MobileSheet::DocActions);
            writer.commit_text_utf16(&units("LEAK"), 1);
            assert!(writer.handle_back(), "back closes the sheet");
            let _ = writer.render_frame();
            back_to_home(&mut writer);
        }

        // A page whose load fails is not retried while it stays shown, and is tried again once
        // the shell shows it again.
        let mut early =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("early shell");
        assert!(early.mount_shell_workspace(&base, "workspace", "local", "ws-local", "Local", 15));
        let early_store = early.mounted_workspace().expect("early workspace");
        for attempt in 0..2 {
            assert!(
                early_store.needs_load(Some("missing-page")),
                "attempt {attempt}"
            );
            assert!(
                !load_page(&mut early, "missing-page"),
                "a missing page fails to load"
            );
            assert!(
                !early_store.needs_load(Some("missing-page")),
                "no retry while shown"
            );
            assert!(!early_store.needs_load(None), "no page shows");
        }
        drop(early);

        // One second of scheduler time commits both pages without an explicit flush. The drain
        // fires the due timer and runs the autosave task in the same call; the task then arms
        // the next tick, so the drain reports a pending timer.
        writer
            .dispatcher
            .advance_test_clock(std::time::Duration::from_millis(1_100));
        assert!(
            writer.drain_tasks().is_some(),
            "one drain commits and arms the next tick"
        );

        // A second runtime on the same database loads no page at mount and one page on open.
        let mut reader =
            AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch())
                .expect("reader shell");
        assert!(reader.mount_shell_workspace(&base, "workspace", "local", "ws-local", "本地", 20));
        let _ = reader.render_frame();
        assert_eq!(loaded_pages(&reader), 0, "mount decodes no page");
        tap(&mut reader, 30, "mobile.home.doc.");
        assert_eq!(reader.shell_route(), 5);
        assert_eq!(
            loaded_pages(&reader),
            1,
            "opening a page loads only that page"
        );
        focus_page_text(&mut reader);
        let shown = String::from_utf16_lossy(&reader.utf16_text());
        assert!(texts.contains(&shown.as_str()), "reader shows {shown:?}");

        assert_eq!(
            writer.flush_shell_workspace(),
            0,
            "autosave left no pending change"
        );
        drop((writer, reader));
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
}
