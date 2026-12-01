//! What an app root adds to the shell of each window: right sidebar tabs, left sidebar
//! navigation entries, and editor actions. A public build adds none, so the shell is the same
//! as without this module.

mod confirm_modal;
#[cfg(test)]
mod confirm_modal_tests;
mod doc_directory;
mod editor_actions;
mod editor_handle;
#[cfg(test)]
mod editor_tests;
#[cfg(test)]
mod nav_and_directory_tests;
mod navigation;
mod preferences_store;
mod server_features;
pub use server_features::ShellServerFeatures;
#[cfg(test)]
mod tab_cache_tests;
mod text_catalogs;

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use affine_client::{AccountAccess, remote::OpaqueEventHub};
use affine_store::AccountScope;
use ui::{AnyView, App, AppContext as _, Context, Entity, WeakEntity};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons::IconDef};

pub use confirm_modal::{ConfirmDialogSpec, ShellConfirmModal};
use doc_directory::LiveDirectory;
pub use doc_directory::{
    CollectionDirectoryEntry, DocDirectoryEntry, DocSyncStatus, ShellDocDirectory,
    TagDirectoryEntry,
};
use editor_actions::AnchoredPanel;
pub use editor_actions::{BeforeDismissCallback, EditorAction, EditorActionEvent, PanelHandle};
pub(crate) use editor_actions::{pane_visit_and_mode, render_anchored_panel, run_editor_action};
pub(crate) use editor_handle::{BoundPaneActions, EditorViewState, LivePanes};
pub use editor_handle::{EditorError, EditorHandle, ShellEditors};
pub(crate) use navigation::render_corner_widget;
pub use navigation::{CornerState, CornerWidget, ShellNavigation};
pub use playground::{EditRejected, EditorSelection, HostAction, HostActionSurface, PageEdit};
pub use preferences_store::ShellPreferencesStore;
pub use text_catalogs::{TextCatalog, register_text_catalog};
#[cfg(target_arch = "wasm32")]
pub(crate) use text_catalogs::{install_pool_key, missing_pool_keys};

use crate::{
    DesktopShellView, DocInspectorTab,
    cloud::StreamPorts,
    split_view::{DesktopRoute, PaneId},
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

/// A left sidebar navigation entry placed between `Notifications` and `Settings`.
/// Clicking it opens its contributed full-pane view in the active workbench pane. The shell
/// builds its view on first open for the active workspace and drops cached views when the
/// workspace or account changes, or when the account is sealed, signs out, or signs in again.
#[derive(Clone)]
pub struct SidebarNavItem {
    /// Starts with [`CONTRIBUTED_ID_PREFIX`] and is unique among contributed nav items.
    pub id: &'static str,
    pub label: &'static str,
    /// The label in a shell language. `None` shows `label` in every language.
    pub label_in: Option<fn(Locale) -> &'static str>,
    pub icon: IconDef,
    /// Whether the entry shows for the active workspace scope (`doc_id` is empty). `None` shows
    /// it for every workspace.
    pub visible: Option<Rc<dyn Fn(&DocScope, &App) -> bool>>,
    /// Runs while the shell renders, so it must not update the shell.
    pub build: Rc<dyn Fn(&DocScope, &mut App) -> AnyView>,
}

impl SidebarNavItem {
    pub(crate) fn label(&self, locale: Locale) -> &'static str {
        self.label_in.map_or(self.label, |label| label(locale))
    }
}

/// A neutral badge contributed to the empty-page `StarterBar`, placed before `[Template]`.
///
/// Clicking it delegates to the registered [`EditorAction`] named by `editor_action_id`, reusing
/// its visibility check, `run` callback, and [`PanelHandle`] lifecycle.
#[derive(Clone)]
pub struct StarterBarAction {
    /// Starts with [`CONTRIBUTED_ID_PREFIX`] and is unique among starter bar actions.
    pub id: &'static str,
    /// ID of a registered [`EditorAction`] (also starting with [`CONTRIBUTED_ID_PREFIX`]).
    pub editor_action_id: &'static str,
    pub label: &'static str,
    /// The label in a shell language. `None` shows `label` in every language.
    pub label_in: Option<fn(Locale) -> &'static str>,
    pub icon: IconDef,
    /// Whether the badge icon uses the theme's activated icon color (`icon.activated`)
    /// instead of `text_primary`.
    pub accent_icon: bool,
}

impl StarterBarAction {
    pub fn with_accent_icon(mut self, accent_icon: bool) -> Self {
        self.accent_icon = accent_icon;
        self
    }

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

    /// Add a left sidebar navigation entry between `Notifications` and `Settings`. An entry with
    /// the same ID replaces it. An entry whose ID does not start with [`CONTRIBUTED_ID_PREFIX`]
    /// is not added.
    pub fn add_sidebar_nav_item(&mut self, item: SidebarNavItem) {
        if !item.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let items = &mut self.shell.contributions.nav_items;
        items.retain(|(known, _)| known.id != item.id);
        items.push((item, Vec::new()));
    }

    /// Add a page to the server administration dialog, after its built-in pages. It shows only
    /// while an administrator account has the dialog open. A page with the same ID replaces it,
    /// and a page whose ID does not start with [`crate::ADMIN_PAGE_ID_PREFIX`] is not added.
    pub fn add_admin_page(&mut self, page: crate::AdminPage) {
        self.shell.admin.add_page(page);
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

    /// Add a badge to the empty-page `StarterBar` before `[Template]`. An action with the same
    /// ID replaces it. An action whose `id` or `editor_action_id` does not start with
    /// [`CONTRIBUTED_ID_PREFIX`] is not added.
    pub fn add_starter_bar_action(&mut self, action: StarterBarAction) {
        if !action.id.starts_with(CONTRIBUTED_ID_PREFIX)
            || !action.editor_action_id.starts_with(CONTRIBUTED_ID_PREFIX)
        {
            return;
        }
        let actions = &mut self.shell.contributions.starter_bar_actions;
        actions.retain(|known| known.id != action.id);
        actions.push(action);
    }

    /// Mount a single floating widget at the bottom-right corner of the main workbench content
    /// area, below shell modals. Replacing it drops any previous widget view. A widget whose ID
    /// does not start with [`CONTRIBUTED_ID_PREFIX`] is ignored.
    pub fn add_corner_widget(&mut self, widget: CornerWidget) {
        if !widget.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        self.shell.contributions.corner_widget = Some((widget, None));
    }

    /// Read-only document directory handle for the active workspace.
    pub fn doc_directory(&self) -> ShellDocDirectory {
        let contributions = &self.shell.contributions;
        let first_use = !contributions.directory_used.replace(true);
        if first_use {
            self.shell.sync_live_directory();
        }
        ShellDocDirectory::new(
            contributions.shell.clone(),
            contributions.live.clone(),
            contributions.live_directory.clone(),
        )
    }

    /// Restricted navigation handle targeting the active workbench pane.
    pub fn navigation(&self) -> ShellNavigation {
        let contributions = &self.shell.contributions;
        ShellNavigation::new(contributions.shell.clone(), contributions.live.clone())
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

    /// Add a text catalog whose pools the Web host loads (see [`register_text_catalog`]).
    pub fn add_text_catalog(&mut self, catalog: TextCatalog) -> bool {
        register_text_catalog(catalog)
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

/// A view of a contributed left-sidebar nav item for one pane and workspace.
struct NavView {
    pane_id: PaneId,
    scope: DocScope,
    epoch: Option<u64>,
    view: AnyView,
}

pub(crate) struct Contributions {
    /// Each tab with its views, the most recently shown view last.
    tabs: Vec<(SidebarTab, Vec<TabView>)>,
    /// Each left-sidebar navigation item with its per-pane cached workspace views.
    nav_items: Vec<(SidebarNavItem, Vec<NavView>)>,
    /// Optional floating bottom-right workbench widget with its cached workspace view.
    corner_widget: Option<(CornerWidget, Option<TabView>)>,
    theme: ShellTheme,
    locale: ShellLocale,
    server_features: ShellServerFeatures,
    server_features_used: Rc<Cell<bool>>,
    pub(crate) actions: Vec<EditorAction>,
    pub(crate) starter_bar_actions: Vec<StarterBarAction>,
    actions_revision: u64,
    live: Rc<RefCell<LivePanes>>,
    live_directory: Rc<RefCell<LiveDirectory>>,
    directory_used: Cell<bool>,
    /// The editor, action revision, scope revision, sync epoch, and visibility mask that each
    /// pane editor got.
    bound: BTreeMap<PaneId, BoundPaneActions>,
    /// Reusable visibility scratch buffer for `sync_pane_editor_actions`.
    visible_buf: Vec<bool>,
    /// Incremented on each `sync_contributions` frame pass to deduplicate same-frame
    /// `connect_editor_actions` evaluation when the pane editor and state are unchanged.
    sync_epoch: u64,
    panel: Option<AnchoredPanel>,
    panel_ids: u64,
    pub(crate) confirm: confirm_modal::ConfirmModalState,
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
            nav_items: Vec::new(),
            corner_widget: None,
            theme: ShellTheme(cx.new(|_| theme)),
            locale: ShellLocale(cx.new(|_| locale)),
            server_features: ShellServerFeatures::new(cx),
            server_features_used: Rc::default(),
            actions: Vec::new(),
            starter_bar_actions: Vec::new(),
            actions_revision: 0,
            live: Default::default(),
            live_directory: Default::default(),
            directory_used: Cell::new(false),
            bound: BTreeMap::new(),
            visible_buf: Vec::new(),
            sync_epoch: 0,
            panel: None,
            panel_ids: 0,
            confirm: Default::default(),
            refocus: None,
            shell,
        }
    }

    /// Whether no contribution surface, directory handle, or active anchored panel is present.
    pub(crate) fn is_empty(&self) -> bool {
        self.tabs.is_empty()
            && self.nav_items.is_empty()
            && self.actions.is_empty()
            && self.starter_bar_actions.is_empty()
            && self.corner_widget.is_none()
            && self.panel.is_none()
            && self.confirm.active.is_none()
            && !self.directory_used.get()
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

    /// Left sidebar navigation entries that show for the workspace `scope`.
    pub(crate) fn shown_nav_items<'a>(
        &'a self,
        scope: &'a DocScope,
        cx: &'a App,
    ) -> impl Iterator<Item = &'a SidebarNavItem> {
        self.nav_items
            .iter()
            .map(|(item, _)| item)
            .filter(move |item| nav_item_shows(item, scope, cx))
    }

    pub(crate) fn nav_item(&self, id: &str) -> Option<&SidebarNavItem> {
        self.nav_items
            .iter()
            .map(|(item, _)| item)
            .find(|item| item.id == id)
    }

    /// The view of the left sidebar navigation entry `id` for `pane_id` in workspace `scope`, or
    /// `None` when `id` is not registered or not visible for `scope`.
    pub(crate) fn nav_view(
        &mut self,
        pane_id: PaneId,
        id: &str,
        scope: DocScope,
        epoch: Option<u64>,
        cx: &mut App,
    ) -> Option<AnyView> {
        let (item, views) = self.nav_items.iter_mut().find(|(item, _)| item.id == id)?;
        if !nav_item_shows(item, &scope, cx) {
            return None;
        }
        let kept = views
            .iter()
            .position(|kept| kept.pane_id == pane_id && kept.scope == scope && kept.epoch == epoch);
        let shown = match kept {
            Some(index) => views.remove(index),
            None => NavView {
                pane_id,
                view: (item.build)(&scope, cx),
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

    /// The view of the registered corner widget for `state`, or `None` when none is registered
    /// or it is hidden for `state`.
    pub(crate) fn corner_widget_view(
        &mut self,
        state: &CornerState<'_>,
        epoch: Option<u64>,
        cx: &mut App,
    ) -> Option<(&'static str, AnyView)> {
        let (widget, cached) = self.corner_widget.as_mut()?;
        if !widget.shows(state, cx) {
            return None;
        }
        let reuse = cached
            .as_ref()
            .is_some_and(|kept| kept.scope == *state.scope && kept.epoch == epoch);
        if !reuse {
            *cached = Some(TabView {
                view: (widget.build)(state.scope, cx),
                scope: state.scope.clone(),
                epoch,
            });
        }
        cached.as_ref().map(|kept| (widget.id, kept.view.clone()))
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

fn nav_item_shows(item: &SidebarNavItem, scope: &DocScope, cx: &App) -> bool {
    item.visible
        .as_ref()
        .is_none_or(|visible| visible(scope, cx))
}

impl DesktopShellView {
    /// Run `configure` on this window.
    pub fn configure(&mut self, configure: ShellConfigure) {
        configure(&mut WindowContributions { shell: self });
    }

    #[cfg(test)]
    pub(crate) fn configure_for_test(
        &mut self,
        configure: impl FnOnce(&mut WindowContributions<'_>),
    ) {
        configure(&mut WindowContributions { shell: self });
    }

    /// Borrow the active workspace's account scope and workspace ID without allocating.
    pub(super) fn active_workspace_scope_parts(&self) -> (Option<&AccountScope>, &str) {
        let ws = self.state.store.active_workspace();
        match self.cloud.active_cloud_binding(&ws.id) {
            Some(binding) => (Some(&binding.scope), binding.remote_id.as_str()),
            None => (None, ws.id.as_str()),
        }
    }

    /// The scope of `doc_id` in the active workspace.
    pub(crate) fn doc_scope(&self, doc_id: &str) -> DocScope {
        let (account, workspace_id) = self.active_workspace_scope_parts();
        DocScope {
            account: account.cloned(),
            workspace_id: workspace_id.to_owned(),
            doc_id: doc_id.to_owned(),
        }
    }

    /// The sign-in of the account of `scope`: the same across refreshes of its credential.
    /// `None` for a local workspace or an account that is not signed in.
    pub(crate) fn scope_epoch(&self, scope: &DocScope) -> Option<u64> {
        let account = scope.account.as_ref()?;
        self.cloud.session_epochs.get(account).copied()
    }

    pub(crate) fn route_title(&self, route: &DesktopRoute) -> String {
        match route {
            DesktopRoute::Contributed(id) => self
                .contributions
                .nav_item(id)
                .map(|item| item.label(self.state.locale()).to_owned())
                .unwrap_or_else(|| id.clone()),
            _ => self.state.route_title(route),
        }
    }

    pub(super) fn workspace_is_accessible_parts(
        &self,
        account: Option<&AccountScope>,
        workspace_id: &str,
    ) -> bool {
        match account {
            None => (self.state.store.workspaces.iter()).any(|ws| ws.id == workspace_id),
            Some(account) => {
                !matches!(
                    self.cloud.access(account),
                    AccountAccess::Sealed | AccountAccess::SignedOut
                ) && !self.cloud.workspace_access.iter().any(|((a, ws), access)| {
                    a == account && ws == workspace_id && *access == AccountAccess::Sealed
                }) && (self.cloud.accounts.get(account))
                    .is_some_and(|known| known.workspaces.iter().any(|ws| ws.id == workspace_id))
            }
        }
    }

    pub(super) fn workspace_is_accessible(&self, scope: &DocScope) -> bool {
        self.workspace_is_accessible_parts(scope.account.as_ref(), &scope.workspace_id)
    }

    /// Whether a contributed view of `scope`, built in the sign-in `epoch`, may stay: its
    /// account keeps the same sign-in and its access, its workspace still exists, and a
    /// document of the active workspace is neither deleted nor in the trash.
    fn keeps_tab_view(
        &self,
        scope: &DocScope,
        epoch: Option<u64>,
        active_account: Option<&AccountScope>,
        active_workspace_id: &str,
    ) -> bool {
        let other_workspace =
            scope.account.as_ref() != active_account || scope.workspace_id != active_workspace_id;
        self.scope_epoch(scope) == epoch
            && self.workspace_is_accessible(scope)
            && (other_workspace
                || (self.state.store.get_doc(&scope.doc_id)).is_some_and(|doc| !doc.meta.trashed))
    }

    /// Whether a left-sidebar contributed nav view may stay cached: it belongs to the active
    /// workspace and account, keeps the same sign-in epoch, and the workspace stays accessible.
    fn keeps_nav_view(
        &self,
        scope: &DocScope,
        epoch: Option<u64>,
        active_account: Option<&AccountScope>,
        active_workspace_id: &str,
    ) -> bool {
        scope.account.as_ref() == active_account
            && scope.workspace_id == active_workspace_id
            && self.scope_epoch(scope) == epoch
            && self.workspace_is_accessible(scope)
    }

    /// Run the per-frame contribution synchronization pass (`sync_contributions`, per-pane
    /// `connect_editor_actions`, and `render_corner_widget`).
    #[doc(hidden)]
    pub fn sync_contributions_for_frame(&mut self, cx: &mut Context<Self>) {
        let _rendering = self.rendering_contributions();
        self.sync_contributions(cx);
        let pane_count = self.state.split.panes.len();
        for idx in 0..pane_count {
            let pane_id = self.state.split.panes[idx].id;
            self.connect_editor_actions(pane_id, cx);
        }
        let _ = render_corner_widget(self, pane_count.saturating_sub(1), cx);
    }

    /// Bring the contributions in line with the shell before it renders: the theme and the
    /// language, the kept tab and nav views, the directory cache, the shown editors, and the
    /// anchored panel.
    pub(crate) fn sync_contributions(&mut self, cx: &mut Context<Self>) {
        self.reconcile_contributed_confirm(cx);
        self.sync_server_features(cx);
        let locale = self.state.locale();
        self.contributions
            .set_shell_inputs(self.state.theme, locale, cx);
        self.contributions.sync_epoch = self.contributions.sync_epoch.wrapping_add(1);
        self.sync_live_directory();
        if self.state.split.has_contributed_routes() {
            let active = self.doc_scope("");
            let visible_nav_ids: BTreeSet<&'static str> = self
                .contributions
                .shown_nav_items(&active, cx)
                .map(|item| item.id)
                .collect();
            let nav_scope = self.state.current_scope();
            self.state
                .split
                .retain_contributed_routes(&nav_scope, |id| visible_nav_ids.contains(id));
            if !self.state.web_chrome {
                self.state.split.sync_app_tab();
            }
        }
        if self
            .contributions
            .tabs
            .iter()
            .any(|(_, views)| !views.is_empty())
        {
            let mut tabs = std::mem::take(&mut self.contributions.tabs);
            let (active_account, active_workspace_id) = self.active_workspace_scope_parts();
            for (_, views) in &mut tabs {
                views.retain(|view| {
                    self.keeps_tab_view(
                        &view.scope,
                        view.epoch,
                        active_account,
                        active_workspace_id,
                    )
                });
            }
            self.contributions.tabs = tabs;
        }
        if self
            .contributions
            .nav_items
            .iter()
            .any(|(_, views)| !views.is_empty())
        {
            let mounted = self.state.split.mounted_pane_ids();
            let mut nav_items = std::mem::take(&mut self.contributions.nav_items);
            let (active_account, active_workspace_id) = self.active_workspace_scope_parts();
            for (_, views) in &mut nav_items {
                views.retain(|view| {
                    mounted.contains(&view.pane_id)
                        && self.keeps_nav_view(
                            &view.scope,
                            view.epoch,
                            active_account,
                            active_workspace_id,
                        )
                });
            }
            self.contributions.nav_items = nav_items;
        }
        if let Some((widget, mut cached)) = self.contributions.corner_widget.take() {
            let (active_account, active_workspace_id) = self.active_workspace_scope_parts();
            if cached.as_ref().is_some_and(|view| {
                !self.keeps_nav_view(&view.scope, view.epoch, active_account, active_workspace_id)
            }) {
                cached = None;
            }
            self.contributions.corner_widget = Some((widget, cached));
        }
        if self.contributions.is_empty() {
            self.clear_all_bound_editor_actions(cx);
            let mut live = self.contributions.live.borrow_mut();
            if !live.panes.is_empty() {
                live.panes.clear();
            }
            live.active = None;
            return;
        }
        self.sync_live_panes(cx);
        self.close_stale_panel(cx);
        if !self.contributions.actions.is_empty() {
            let pane_count = self.contributions.live.borrow().panes.len();
            for idx in 0..pane_count {
                let pane_id = self.contributions.live.borrow().panes.id_at(idx);
                self.sync_pane_editor_actions(pane_id, cx);
            }
        } else {
            self.clear_all_bound_editor_actions(cx);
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
