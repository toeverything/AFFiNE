//! What an app root adds to the shell of each window: right sidebar tabs and editor actions.
//! A public build adds none, so the shell is the same as without this module.

mod editor_actions;
mod editor_handle;
#[cfg(test)]
mod editor_tests;
#[cfg(test)]
mod tab_cache_tests;

use std::{collections::BTreeMap, rc::Rc};

use affine_client::{AccountAccess, remote::OpaqueEventHub};
use affine_store::AccountScope;
use ui::{AnyView, App, AppContext as _, Context, Entity, EntityId, WeakEntity};
use ui_tokens::{ThemeMode, icons::IconDef};

use editor_actions::AnchoredPanel;
pub(crate) use editor_actions::render_anchored_panel;
pub use editor_actions::{EditorAction, EditorActionEvent, PanelHandle};
pub(crate) use editor_handle::LivePanes;
pub use editor_handle::{EditorError, EditorHandle, ShellEditors};
pub use playground::{EditRejected, EditorSelection, HostAction, HostActionSurface, PageEdit};

use crate::{
    DesktopShellView, DocInspectorTab, cloud::StreamPorts, i18n::Locale, split_view::PaneId,
};

/// The start of every contributed ID, so that it never names a built-in element.
pub const CONTRIBUTED_ID_PREFIX: &str = "contrib.";

/// How many documents each contributed tab keeps a view for. The least recently shown view
/// goes first.
pub const TAB_VIEWS_PER_TAB: usize = 8;

/// The document that a contributed tab works on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocScope {
    /// The signed-in account of a cloud workspace, or `None` for a local workspace.
    pub account: Option<AccountScope>,
    /// The server ID of a cloud workspace, or the ID of a local workspace.
    pub workspace_id: String,
    pub doc_id: String,
}

/// Where a contributed tab goes in the tab switcher of the right sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarTabPlacement {
    BeforeBuiltIn,
    #[default]
    AfterBuiltIn,
}

/// A right sidebar tab of a document route. The shell builds its view when the tab shows a
/// document for the first time and keeps the views of the last [`TAB_VIEWS_PER_TAB`] documents
/// that the tab showed. It drops the view of a document that is deleted or in the trash, and
/// the views of an account when it signs out or signs in again.
#[derive(Clone)]
pub struct SidebarTab {
    /// Starts with [`CONTRIBUTED_ID_PREFIX`] and is unique among contributed tabs. A remembered
    /// tab ID that no shown tab has shows the first built-in tab of the route.
    pub id: &'static str,
    pub label: &'static str,
    /// The label in a shell language. `None` shows `label` in every language.
    pub label_in: Option<fn(Locale) -> &'static str>,
    pub icon: IconDef,
    pub placement: SidebarTabPlacement,
    /// Whether the tab shows for a document. `None` shows it for every document.
    pub visible: Option<Rc<dyn Fn(&DocScope, &App) -> bool>>,
    /// Runs while the shell renders, so it must not update the shell.
    pub build: Rc<dyn Fn(&DocScope, &mut App) -> AnyView>,
}

impl SidebarTab {
    pub(crate) fn label(&self, locale: Locale) -> &'static str {
        self.label_in.map_or(self.label, |label| label(locale))
    }
}

/// The theme of the shell. A contributed view that reads it while it renders renders again when
/// the theme changes, and the shell does not build the view again.
#[derive(Clone)]
pub struct ShellTheme(Entity<ThemeMode>);

impl ShellTheme {
    pub fn get(&self, cx: &App) -> ThemeMode {
        *self.0.read(cx)
    }
}

/// The display language of the shell. A contributed view that reads it while it renders
/// renders again when the language changes, and the shell does not build the view again.
#[derive(Clone)]
pub struct ShellLocale(Entity<Locale>);

impl ShellLocale {
    pub fn get(&self, cx: &App) -> Locale {
        *self.0.read(cx)
    }
}

/// The registration surface that [`ShellConfigure`] gets for one window. It has no access to
/// the shell view.
pub struct WindowContributions<'a> {
    shell: &'a mut DesktopShellView,
}

impl WindowContributions<'_> {
    /// Add a tab. A tab with the same ID replaces it. A tab whose ID does not start with
    /// [`CONTRIBUTED_ID_PREFIX`] is not added.
    pub fn add_sidebar_tab(&mut self, tab: SidebarTab) {
        if !tab.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let tabs = &mut self.shell.contributions.tabs;
        tabs.retain(|(known, _)| known.id != tab.id);
        tabs.push((tab, Vec::new()));
    }

    /// Add an editor action. An action with the same ID replaces it. An action whose ID does
    /// not start with [`CONTRIBUTED_ID_PREFIX`] is not added.
    pub fn add_editor_action(&mut self, action: EditorAction) {
        if !action.action.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let contributions = &mut self.shell.contributions;
        contributions
            .actions
            .retain(|known| known.action.id != action.action.id);
        contributions.actions.push(action);
        contributions.actions_revision += 1;
    }

    /// The maker of streamed-response ports of the signed-in accounts, or `None` when the host
    /// attached none. A tab keeps it and makes a port when it opens a stream.
    pub fn stream_ports(&self) -> Option<StreamPorts> {
        self.shell.collab_runtime.stream_ports.clone()
    }

    /// The custom events of the workspace connections of the signed-in accounts, or `None`
    /// when the host attached none. A tab subscribes for its account, answers events, and
    /// sends events on the connection of its workspace.
    pub fn opaque_events(&self) -> Option<OpaqueEventHub> {
        self.shell.collab_runtime.opaque_events.clone()
    }

    /// The theme of this shell, for the views of contributions.
    pub fn theme(&self) -> ShellTheme {
        self.shell.contributions.theme.clone()
    }

    /// The display language of this shell, for the views of contributions.
    pub fn locale(&self) -> ShellLocale {
        self.shell.contributions.locale.clone()
    }

    /// The document editors of this shell.
    pub fn editors(&self) -> ShellEditors {
        let contributions = &self.shell.contributions;
        ShellEditors::new(contributions.shell.clone(), contributions.live.clone())
    }
}

/// Extra composition that an app root runs on the shell of each new window after the host
/// attaches its services.
pub type ShellConfigure = fn(&mut WindowContributions<'_>);

/// A view of a contributed tab for one document.
struct TabView {
    scope: DocScope,
    /// The sign-in of the account of `scope` when the view was built.
    epoch: Option<u64>,
    view: AnyView,
}

pub(crate) struct Contributions {
    /// Each tab with its views, the most recently shown view last.
    tabs: Vec<(SidebarTab, Vec<TabView>)>,
    theme: ShellTheme,
    locale: ShellLocale,
    actions: Vec<EditorAction>,
    actions_revision: u64,
    live: Rc<std::cell::RefCell<LivePanes>>,
    /// The editor, action revision, and visibility mask that each pane editor got.
    bound: BTreeMap<PaneId, (EntityId, u64, Vec<bool>)>,
    panel: Option<AnchoredPanel>,
    panel_ids: u64,
    /// The pane whose editor takes the focus again at the next render.
    refocus: Option<PaneId>,
    shell: WeakEntity<DesktopShellView>,
}

impl Contributions {
    pub(crate) fn new(
        theme: ThemeMode,
        locale: Locale,
        shell: WeakEntity<DesktopShellView>,
        cx: &mut App,
    ) -> Self {
        Self {
            tabs: Vec::new(),
            theme: ShellTheme(cx.new(|_| theme)),
            locale: ShellLocale(cx.new(|_| locale)),
            actions: Vec::new(),
            actions_revision: 0,
            live: Default::default(),
            bound: BTreeMap::new(),
            panel: None,
            panel_ids: 0,
            refocus: None,
            shell,
        }
    }

    /// The tabs that show for `scope` at `placement`.
    pub(crate) fn shown_tabs<'a>(
        &'a self,
        scope: &'a DocScope,
        placement: SidebarTabPlacement,
        cx: &'a App,
    ) -> impl Iterator<Item = &'a SidebarTab> {
        self.tabs
            .iter()
            .map(|(tab, _)| tab)
            .filter(move |tab| tab.placement == placement && shows(tab, scope, cx))
    }

    pub(crate) fn tab(&self, id: &str) -> Option<&SidebarTab> {
        self.tabs
            .iter()
            .map(|(tab, _)| tab)
            .find(|tab| tab.id == id)
    }

    /// The view of the contributed tab `tab` for `scope`, or `None` when the tab does not show
    /// for `scope`. A kept view of `scope` built in the sign-in generation `epoch` comes back
    /// without a new build.
    pub(crate) fn sidebar_view(
        &mut self,
        tab: DocInspectorTab,
        scope: Option<DocScope>,
        epoch: Option<u64>,
        cx: &mut App,
    ) -> Option<AnyView> {
        let (DocInspectorTab::Contributed(id), Some(scope)) = (tab, scope) else {
            return None;
        };
        let (tab, views) = self.tabs.iter_mut().find(|(tab, _)| tab.id == id)?;
        if !shows(tab, &scope, cx) {
            return None;
        }
        let kept = views
            .iter()
            .position(|kept| kept.scope == scope && kept.epoch == epoch);
        let shown = match kept {
            Some(index) => views.remove(index),
            None => TabView {
                view: (tab.build)(&scope, cx),
                scope,
                epoch,
            },
        };
        let view = shown.view.clone();
        views.push(shown);
        if views.len() > TAB_VIEWS_PER_TAB {
            views.remove(0);
        }
        Some(view)
    }

    /// Set the theme and the language that contributed views read, and render them again when
    /// one changes.
    fn set_shell_inputs(&self, theme: ThemeMode, locale: Locale, cx: &mut App) {
        if self.theme.get(cx) != theme {
            self.theme.0.update(cx, |shown, cx| {
                *shown = theme;
                cx.notify();
            });
        }
        if self.locale.get(cx) != locale {
            self.locale.0.update(cx, |shown, cx| {
                *shown = locale;
                cx.notify();
            });
        }
    }
}

fn shows(tab: &SidebarTab, scope: &DocScope, cx: &App) -> bool {
    tab.visible
        .as_ref()
        .is_none_or(|visible| visible(scope, cx))
}

impl DesktopShellView {
    /// Run `configure` on this window.
    pub fn configure(&mut self, configure: ShellConfigure) {
        configure(&mut WindowContributions { shell: self });
    }

    /// The scope of `doc_id` in the active workspace.
    pub(crate) fn doc_scope(&self, doc_id: &str) -> DocScope {
        let (account, workspace_id) = match self.active_cloud_workspace() {
            Some((account, workspace_id, ..)) => (Some(account), workspace_id),
            None => (None, self.state.store.active_workspace().id.clone()),
        };
        DocScope {
            account,
            workspace_id,
            doc_id: doc_id.to_owned(),
        }
    }

    /// The sign-in of the account of `scope`: the same across refreshes of its credential.
    /// `None` for a local workspace or an account that is not signed in.
    pub(crate) fn scope_epoch(&self, scope: &DocScope) -> Option<u64> {
        let account = scope.account.as_ref()?;
        self.cloud.session_epochs.get(account).copied()
    }

    pub(crate) fn shell_locale(&self) -> Locale {
        Locale::parse(&self.state.display_language)
    }

    /// Whether a contributed view of `scope`, built in the sign-in `epoch`, may stay: its
    /// account keeps the same sign-in and its access, its workspace still exists, and a
    /// document of the active workspace is neither deleted nor in the trash.
    fn keeps_tab_view(&self, scope: &DocScope, epoch: Option<u64>, active: &DocScope) -> bool {
        let workspace_exists = match &scope.account {
            None => (self.state.store.workspaces.iter()).any(|ws| ws.id == scope.workspace_id),
            Some(account) => {
                let workspace = (account.clone(), scope.workspace_id.clone());
                !matches!(
                    self.cloud.access(account),
                    AccountAccess::Sealed | AccountAccess::SignedOut
                ) && self.cloud.workspace_access.get(&workspace) != Some(&AccountAccess::Sealed)
                    && (self.cloud.accounts.get(account)).is_some_and(|known| {
                        known
                            .workspaces
                            .iter()
                            .any(|ws| ws.id == scope.workspace_id)
                    })
            }
        };
        let other_workspace =
            scope.account != active.account || scope.workspace_id != active.workspace_id;
        self.scope_epoch(scope) == epoch
            && workspace_exists
            && (other_workspace
                || (self.state.store.get_doc(&scope.doc_id)).is_some_and(|doc| !doc.meta.trashed))
    }

    /// Bring the contributions in line with the shell before it renders: the theme and the
    /// language, the kept tab views, the shown editors, and the anchored panel.
    pub(crate) fn sync_contributions(&mut self, cx: &mut Context<Self>) {
        let locale = self.shell_locale();
        self.contributions
            .set_shell_inputs(self.state.theme, locale, cx);
        if !self.contributions.tabs.is_empty() {
            let active = self.doc_scope("");
            let mut tabs = std::mem::take(&mut self.contributions.tabs);
            for (_, views) in &mut tabs {
                views.retain(|view| self.keeps_tab_view(&view.scope, view.epoch, &active));
            }
            self.contributions.tabs = tabs;
        }
        if self.contributions.tabs.is_empty()
            && self.contributions.actions.is_empty()
            && self.contributions.panel.is_none()
        {
            self.contributions.bound.clear();
            let mut live = self.contributions.live.borrow_mut();
            if !live.panes.is_empty() {
                live.panes.clear();
            }
            live.active = None;
            return;
        }
        self.sync_live_panes();
        self.close_stale_panel(cx);
        if !self.contributions.actions.is_empty() {
            let panes: Vec<PaneId> = self
                .contributions
                .live
                .borrow()
                .panes
                .keys()
                .copied()
                .collect();
            for pane_id in panes {
                self.sync_pane_editor_actions(pane_id, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use ui::{Context, IntoElement, Render, Styled, Window};
    use ui_tokens::{ThemeMode, icons};

    use super::*;
    use crate::{DesktopAppState, ThemePreference, editor_host::tests::open_test_shell};

    thread_local! {
        /// The scopes that the sample tab built a view for.
        static BUILT: RefCell<Vec<DocScope>> = const { RefCell::new(Vec::new()) };
        static SAMPLE_VISIBLE: Cell<bool> = const { Cell::new(true) };
    }

    /// The sample panel fills its tab with this color, so a frame shows it also where the
    /// shell draws the clean panel again from the last frame.
    const PANEL_RGB: [u8; 3] = [0xff, 0x00, 0xff];

    struct Panel;

    impl Render for Panel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            ui::div().size_full().bg(ui::rgb(0xff00ff))
        }
    }

    fn tab(id: &'static str, placement: SidebarTabPlacement) -> SidebarTab {
        SidebarTab {
            id,
            label: id,
            label_in: None,
            icon: icons::INFORMATION,
            placement,
            visible: None,
            build: Rc::new(|_, cx| cx.new(|_| Panel).into()),
        }
    }

    fn configure(slots: &mut WindowContributions<'_>) {
        slots.add_sidebar_tab(tab("contrib.first", SidebarTabPlacement::BeforeBuiltIn));
        slots.add_sidebar_tab(tab("unprefixed.tab", SidebarTabPlacement::AfterBuiltIn));
        slots.add_sidebar_tab(SidebarTab {
            visible: Some(Rc::new(|_, _| SAMPLE_VISIBLE.with(Cell::get))),
            build: Rc::new(|scope, cx| {
                BUILT.with(|built| built.borrow_mut().push(scope.clone()));
                cx.new(|_| Panel).into()
            }),
            ..tab("contrib.sample", SidebarTabPlacement::AfterBuiltIn)
        });
    }

    #[test]
    fn contributed_tabs_take_their_place_build_once_per_document_and_fall_back_to_a_built_in_tab() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let (first, second, workspace) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    // A second registration of the same IDs replaces the first.
                    shell.configure(configure);
                    shell.configure(configure);
                    let first = shell.state.split.active().active_route().doc_id();
                    let first = first.unwrap().to_owned();
                    let second = (shell.state.store.docs.values())
                        .find(|doc| doc.meta.id != first && !doc.meta.trashed)
                        .map(|doc| doc.meta.id.clone())
                        .unwrap();
                    (
                        first,
                        second,
                        shell.state.store.active_workspace().id.clone(),
                    )
                })
                .unwrap()
        });
        let sample = DocInspectorTab::Contributed("contrib.sample");
        let missing = DocInspectorTab::Contributed("contrib.missing");
        // The open document, the tab, and whether the sample tab shows, then (builds so far,
        // the sample panel shows, the sample tab is in the switcher).
        let steps = [
            (&first, sample, true, (1, true, true)),
            (&first, sample, true, (1, true, true)),
            (&first, missing, true, (1, false, true)),
            (&second, sample, true, (2, true, true)),
            (&first, sample, true, (2, true, true)),
            (&first, sample, false, (2, false, false)),
        ];
        for (index, (doc, tab, visible, expected)) in steps.into_iter().enumerate() {
            SAMPLE_VISIBLE.with(|shown| shown.set(visible));
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        shell.state.open_doc_in_active_pane(doc);
                        shell.state.inspector_tab = Some(tab);
                        cx.notify();
                    })
                    .unwrap()
            });
            window.request_frame();
            platform.run_until_parked();
            let (elements, painted) = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let elements = window.frame_snapshot().elements.clone();
                        let inspector = elements["desktop.inspector"].bounds;
                        let frame = window.render_to_image().expect("render inspector");
                        let painted = frame.enumerate_pixels().any(|(x, y, pixel)| {
                            (x as f32) >= inspector.x
                                && (x as f32) < inspector.x + inspector.width
                                && (y as f32) >= inspector.y
                                && (y as f32) < inspector.y + inspector.height
                                && pixel.0[..3] == PANEL_RGB
                        });
                        (elements, painted)
                    })
                    .unwrap()
            });
            let shown = (
                BUILT.with(|built| built.borrow().len()),
                painted,
                elements.contains_key("contrib.sample"),
            );
            assert_eq!(shown, expected, "step {index}");
            let x = |id: &str| elements[id].bounds.x;
            assert!(
                x("contrib.first") < x("desktop.inspector.tab.info"),
                "step {index}"
            );
            assert!(!elements.contains_key("unprefixed.tab"), "step {index}");
            assert!(
                !elements.contains_key("desktop.inspector.empty"),
                "step {index}"
            );
        }
        let last = BUILT.with(|built| built.borrow().last().cloned()).unwrap();
        let expected = DocScope {
            account: None,
            workspace_id: workspace,
            doc_id: second,
        };
        assert_eq!(last, expected);
    }

    thread_local! {
        static THEMED_BUILDS: Cell<usize> = const { Cell::new(0) };
        static SHELL_THEME: RefCell<Option<ShellTheme>> = const { RefCell::new(None) };
    }

    /// Fills its tab with a color of the theme that it reads while it renders.
    struct ThemedPanel(ShellTheme);

    impl Render for ThemedPanel {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let color = match self.0.get(cx) {
                ThemeMode::Light => 0xff00ff,
                ThemeMode::Dark => 0x00ffff,
            };
            ui::div().size_full().bg(ui::rgb(color))
        }
    }

    fn configure_themed(slots: &mut WindowContributions<'_>) {
        SHELL_THEME.with(|kept| *kept.borrow_mut() = Some(slots.theme()));
        slots.add_sidebar_tab(SidebarTab {
            build: Rc::new(|_, cx| {
                THEMED_BUILDS.with(|built| built.set(built.get() + 1));
                let theme = SHELL_THEME.with(|kept| kept.borrow().clone()).unwrap();
                cx.new(|_| ThemedPanel(theme)).into()
            }),
            ..tab("contrib.themed", SidebarTabPlacement::AfterBuiltIn)
        });
    }

    #[test]
    fn contributed_tab_views_follow_the_shell_theme_without_a_new_build() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        // The preference, then (the theme that the view reads, the color of its tab).
        let steps = [
            (
                ThemePreference::Light,
                (ThemeMode::Light, [0xff, 0x00, 0xff]),
            ),
            (ThemePreference::Dark, (ThemeMode::Dark, [0x00, 0xff, 0xff])),
            (
                ThemePreference::Light,
                (ThemeMode::Light, [0xff, 0x00, 0xff]),
            ),
        ];
        for (index, (preference, (theme, rgb))) in steps.into_iter().enumerate() {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        if index == 0 {
                            shell.configure(configure_themed);
                            shell.state.inspector_tab =
                                Some(DocInspectorTab::Contributed("contrib.themed"));
                        }
                        shell.state.set_theme_preference(preference);
                        cx.notify();
                    })
                    .unwrap()
            });
            window.request_frame();
            platform.run_until_parked();
            let (read, painted) = app.update(|cx| {
                handle
                    .update(cx, |_, window, cx| {
                        let inspector =
                            window.frame_snapshot().elements["desktop.inspector"].bounds;
                        let frame = window.render_to_image().expect("render inspector");
                        let painted = frame.enumerate_pixels().any(|(x, y, pixel)| {
                            (x as f32) >= inspector.x
                                && (x as f32) < inspector.x + inspector.width
                                && (y as f32) >= inspector.y
                                && (y as f32) < inspector.y + inspector.height
                                && pixel.0[..3] == rgb
                        });
                        let read =
                            SHELL_THEME.with(|kept| kept.borrow().as_ref().map(|t| t.get(cx)));
                        (read, painted)
                    })
                    .unwrap()
            });
            let builds = THEMED_BUILDS.with(Cell::get);
            assert_eq!(
                (read, painted, builds),
                (Some(theme), true, 1),
                "step {index}"
            );
        }
    }

    thread_local! {
        static STREAM_PORTS: RefCell<Option<StreamPorts>> = const { RefCell::new(None) };
        static MADE_PORTS: Cell<usize> = const { Cell::new(0) };
    }

    struct NoStreams;

    impl affine_client::remote::ByteStreamPort for NoStreams {
        fn open_stream<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: affine_client::remote::StreamRequest,
        ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::ByteStream> {
            Box::pin(async { Err(affine_client::remote::RemoteError::ReadOnly) })
        }
    }

    fn keep_stream_ports(slots: &mut WindowContributions<'_>) {
        STREAM_PORTS.with(|kept| *kept.borrow_mut() = slots.stream_ports());
    }

    #[test]
    fn window_contributions_give_the_stream_ports_that_the_host_attached() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let configured = || {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| shell.configure(keep_stream_ports))
                    .unwrap()
            });
            STREAM_PORTS.with(|kept| kept.borrow_mut().take())
        };
        assert!(configured().is_none());
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let ports: StreamPorts = Rc::new(|| {
                        MADE_PORTS.with(|made| made.set(made.get() + 1));
                        Box::new(NoStreams)
                    });
                    shell.attach_collab_ports(
                        crate::cloud::DesktopCollabPorts {
                            stream_ports: Some(ports),
                            ..Default::default()
                        },
                        cx,
                    );
                })
                .unwrap()
        });
        let ports = configured().expect("stream ports");
        let scope = AccountScope {
            origin: affine_store::CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice".into(),
        };
        let request = affine_client::remote::StreamRequest {
            method: affine_client::remote::StreamMethod::Get,
            path: "/".into(),
            headers: Vec::new(),
            body: None,
        };
        // Each call makes a port of its own, which opens through the port of the host.
        for made in 1..=2 {
            let mut port = ports();
            let mut opened = port.open_stream(&scope, request.clone());
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            let std::task::Poll::Ready(opened) = opened.as_mut().poll(&mut cx) else {
                panic!("the port answers at once");
            };
            assert_eq!(
                opened.err(),
                Some(affine_client::remote::RemoteError::ReadOnly)
            );
            assert_eq!(MADE_PORTS.with(Cell::get), made);
        }
    }

    #[test]
    fn window_contributions_give_the_opaque_events_that_the_host_attached() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let read = || {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        WindowContributions { shell }.opaque_events()
                    })
                    .unwrap()
            })
        };
        assert!(read().is_none());
        let hub = OpaqueEventHub::new(|name| name.starts_with("kept:"));
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.attach_collab_ports(
                        crate::cloud::DesktopCollabPorts {
                            opaque_events: Some(hub.clone()),
                            ..Default::default()
                        },
                        cx,
                    );
                })
                .unwrap()
        });
        // The window gets the hub of the host, so a subscription there takes host events.
        let events = read().expect("opaque events");
        let scope = AccountScope {
            origin: affine_store::CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice".into(),
        };
        let subscription = events.subscribe(&scope, "ws", "custom").unwrap();
        assert_eq!(hub.subscriber_count(), 1);
        let payload = serde_json::json!({ "n": 1 });
        let link = hub.link(&scope, "ws");
        link.set_ready(1);
        assert!(link.deliver(1, "custom", payload.clone(), None));
        assert_eq!(
            subscription.try_next().map(|message| message.payload),
            Some(payload)
        );
        drop(subscription);
        assert_eq!(hub.subscriber_count(), 0);
    }
}
