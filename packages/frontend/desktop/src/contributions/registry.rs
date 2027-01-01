//! Runtime storage and lifecycle synchronization for window contributions.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use affine_client::AccountAccess;
use affine_store::AccountScope;
use ui::{AnyView, App, AppContext as _, Context, WeakEntity};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    BoundPaneActions, CachedSettingsSection, CornerState, CornerWidget, DocScope,
    EdgelessRegionToolCallback, EdgelessRegionToolSpec, EditorAction, LivePanes, SettingsFocusStop,
    SettingsSection, SettingsSectionAnchor, SettingsToggle, ShellConfigure, ShellLocale,
    ShellServerFeatures, ShellTheme, SidebarNavItem, SidebarTab, SidebarTabPlacement,
    StarterBarAction, SurfaceCardActionCallback, SurfaceCardRegistry, TAB_VIEWS_PER_TAB,
    WindowContributions, confirm_modal, doc_directory::LiveDirectory,
    editor_actions::AnchoredPanel, region_tools::BoundRegionToolTarget, render_corner_widget,
    surface_cards::BoundSurfaceCardTarget,
};
use crate::{
    DesktopModal, DesktopShellView, DocInspectorTab,
    split_view::{DesktopRoute, PaneId},
};

/// A view of a contributed tab for one document.
pub(super) struct TabView {
    pub(super) scope: DocScope,
    /// The sign-in of the account of `scope` when the view was built.
    epoch: Option<u64>,
    view: AnyView,
}

/// A view of a contributed left-sidebar nav item for one pane and workspace.
pub(super) struct NavView {
    pub(super) pane_id: PaneId,
    pub(super) scope: DocScope,
    epoch: Option<u64>,
    pub(super) view: AnyView,
}

pub(crate) struct Contributions {
    /// Each tab with its views, the most recently shown view last.
    pub(super) tabs: Vec<(SidebarTab, Vec<TabView>)>,
    /// Each left-sidebar navigation item with its per-pane cached workspace views.
    pub(super) nav_items: Vec<(SidebarNavItem, Vec<NavView>)>,
    /// Optional floating bottom-right workbench widget with its cached workspace view.
    pub(super) corner_widget: Option<(CornerWidget, Option<TabView>)>,
    pub(crate) theme: ShellTheme,
    pub(crate) locale: ShellLocale,
    pub(crate) server_features: ShellServerFeatures,
    pub(crate) account_server_features: ShellServerFeatures,
    pub(super) server_features_used: Rc<Cell<bool>>,
    pub(crate) actions: Vec<EditorAction>,
    pub(crate) starter_bar_actions: Vec<StarterBarAction>,
    pub(crate) editor_general_toggles: Vec<(u64, SettingsToggle)>,
    pub(super) editor_general_toggle_gen: u64,
    pub(crate) settings_sections: Vec<(
        u64,
        SettingsSectionAnchor,
        SettingsSection,
        Option<CachedSettingsSection>,
    )>,
    pub(super) settings_section_gen: u64,
    pub(super) actions_revision: u64,
    pub(crate) surface_cards: Rc<SurfaceCardRegistry>,
    pub(crate) surface_card_action_handler: Option<SurfaceCardActionCallback>,
    pub(crate) surface_cards_version: u64,
    pub(super) bound_surface_cards: BTreeMap<PaneId, BoundSurfaceCardTarget>,
    pub(super) bound_peek_surface_cards: Option<BoundSurfaceCardTarget>,
    pub(crate) region_tool: Option<(EdgelessRegionToolSpec, EdgelessRegionToolCallback)>,
    pub(crate) region_tools_version: u64,
    pub(super) bound_region_tools: BTreeMap<PaneId, BoundRegionToolTarget>,
    pub(crate) window_id: Option<ui::WindowId>,
    pub(super) live: Rc<RefCell<LivePanes>>,
    pub(super) live_directory: Rc<RefCell<LiveDirectory>>,
    pub(super) directory_used: Cell<bool>,
    /// The editor, action revision, scope revision, sync epoch, and visibility mask that each
    /// pane editor got.
    pub(super) bound: BTreeMap<PaneId, BoundPaneActions>,
    /// Reusable visibility scratch buffer for `sync_pane_editor_actions`.
    pub(super) visible_buf: Vec<bool>,
    /// Incremented on each `sync_contributions` frame pass to deduplicate same-frame
    /// `connect_editor_actions` evaluation when the pane editor and state are unchanged.
    pub(super) sync_epoch: u64,
    pub(super) panel: Option<AnchoredPanel>,
    pub(super) panel_ids: u64,
    pub(crate) confirm: confirm_modal::ConfirmModalState,
    /// The pane whose editor takes the focus again at the next render.
    pub(super) refocus: Option<PaneId>,
    pub(super) shell: WeakEntity<DesktopShellView>,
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
            account_server_features: ShellServerFeatures::new(cx),
            server_features_used: Rc::default(),
            actions: Vec::new(),
            starter_bar_actions: Vec::new(),
            editor_general_toggles: Vec::new(),
            editor_general_toggle_gen: 0,
            settings_sections: Vec::new(),
            settings_section_gen: 0,
            actions_revision: 0,
            surface_cards: Rc::new(SurfaceCardRegistry::new()),
            surface_card_action_handler: None,
            surface_cards_version: 0,
            bound_surface_cards: BTreeMap::new(),
            bound_peek_surface_cards: None,
            region_tool: None,
            region_tools_version: 0,
            bound_region_tools: BTreeMap::new(),
            window_id: None,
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
            && self.settings_sections.is_empty()
            && self.corner_widget.is_none()
            && self.panel.is_none()
            && self.confirm.active.is_none()
            && !self.directory_used.get()
            && self.surface_cards.is_empty()
            && self.surface_card_action_handler.is_none()
            && self.region_tool.is_none()
    }

    pub(crate) fn surface_cards(&self) -> &Rc<SurfaceCardRegistry> {
        &self.surface_cards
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

    pub(crate) fn editor_general_toggle(&self, id: &str) -> Option<(u64, &SettingsToggle)> {
        self.editor_general_toggles
            .iter()
            .find(|(_, row)| row.id == id)
            .map(|(reg_gen, row)| (*reg_gen, row))
    }

    /// Whether `scope` is currently mounted in any live workbench pane editor.
    pub(crate) fn is_live_scope(&self, scope: &DocScope) -> bool {
        let live = self.live.borrow();
        (0..live.panes.len()).any(|idx| {
            let pane_id = live.panes.id_at(idx);
            live.panes
                .get(&pane_id)
                .is_some_and(|pane| pane.scope == *scope)
        })
    }

    pub(crate) fn clear_settings_section_views(&mut self) {
        for (_, _, _, cached) in &mut self.settings_sections {
            *cached = None;
        }
    }

    pub(crate) fn clear_settings_section_view(
        &mut self,
        reg_gen: u64,
        anchor: SettingsSectionAnchor,
        id: &str,
    ) {
        if let Some((_, _, _, cached)) = self
            .settings_sections
            .iter_mut()
            .find(|(g, a, section, _)| *g == reg_gen && *a == anchor && section.id == id)
        {
            *cached = None;
        }
    }

    pub(crate) fn has_settings_section(
        &self,
        reg_gen: u64,
        anchor: SettingsSectionAnchor,
        id: &str,
    ) -> bool {
        self.settings_sections
            .iter()
            .any(|(g, a, section, _)| *g == reg_gen && *a == anchor && section.id == id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn store_settings_section_view(
        &mut self,
        reg_gen: u64,
        anchor: SettingsSectionAnchor,
        id: &str,
        open_gen: u64,
        account: Option<AccountScope>,
        session_epoch: Option<u64>,
        view: AnyView,
        focus_stops: Rc<RefCell<Vec<SettingsFocusStop>>>,
    ) {
        if let Some((_, _, _, cached)) = self
            .settings_sections
            .iter_mut()
            .find(|(g, a, section, _)| *g == reg_gen && *a == anchor && section.id == id)
        {
            *cached = Some(CachedSettingsSection::new(
                open_gen,
                account,
                session_epoch,
                view,
                focus_stops,
            ));
        }
    }

    #[cfg(test)]
    pub(crate) fn cached_view_counts(&self) -> (usize, usize, bool) {
        let tabs = self.tabs.iter().map(|(_, views)| views.len()).sum();
        let navs = self.nav_items.iter().map(|(_, views)| views.len()).sum();
        let corner = self
            .corner_widget
            .as_ref()
            .is_some_and(|(_, cached)| cached.is_some());
        (tabs, navs, corner)
    }

    /// Drop unmounted cached document views for the contributed sidebar tabs named in `tab_ids`.
    pub(crate) fn evict_unmounted_tab_views(&mut self, tab_ids: &[&str]) {
        if tab_ids.is_empty() {
            return;
        }
        let live = self.live.borrow();
        for (tab, views) in &mut self.tabs {
            if tab_ids.contains(&tab.id) {
                views.retain(|view| {
                    (0..live.panes.len()).any(|idx| {
                        let pane_id = live.panes.id_at(idx);
                        live.panes
                            .get(&pane_id)
                            .is_some_and(|pane| pane.scope == view.scope)
                    })
                });
            }
        }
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
    pub(super) fn corner_widget_view(
        &mut self,
        state: &CornerState<'_>,
        epoch: Option<u64>,
        cx: &mut App,
    ) -> Option<(&'static str, AnyView)> {
        let (widget, cached) = self.corner_widget.as_mut()?;
        if !widget.shows(state, cx) {
            *cached = None;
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
            views.retain(|kept| kept.scope != scope);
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
        if !self.contributions.is_empty() {
            self.sync_live_panes(cx);
        }
        if self
            .contributions
            .settings_sections
            .iter()
            .any(|(_, _, _, cached)| cached.is_some())
        {
            if self.state.modal != Some(DesktopModal::Settings) {
                self.contributions.clear_settings_section_views();
            } else {
                let open_gen = self.state.settings_open_gen;
                let mut sections = std::mem::take(&mut self.contributions.settings_sections);
                for (_, anchor, section, cached) in &mut sections {
                    let keep = cached.as_ref().is_some_and(|entry| {
                        let scope = self.settings_section_scope(*anchor);
                        entry.matches(open_gen, scope.account(), scope.session_epoch())
                            && section.shows(&scope, cx)
                    });
                    if !keep {
                        *cached = None;
                    }
                }
                self.contributions.settings_sections = sections;
            }
        }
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
        if let Some(DocInspectorTab::Contributed(id)) = self.state.inspector_tab
            && let Some(tab) = self.contributions.tab(id)
            && let Some(doc_id) = self.state.split.active().active_route().doc_id()
        {
            let scope = self.doc_scope(doc_id);
            if self.contributions.is_live_scope(&scope) && !shows(tab, &scope, cx) {
                self.state.inspector_tab = Some(DocInspectorTab::Info);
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
            for (tab, views) in &mut tabs {
                views.retain(|view| {
                    if !self.keeps_tab_view(
                        &view.scope,
                        view.epoch,
                        active_account,
                        active_workspace_id,
                    ) {
                        return false;
                    }
                    if self.contributions.is_live_scope(&view.scope) {
                        shows(tab, &view.scope, cx)
                    } else {
                        true
                    }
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
            for (item, views) in &mut nav_items {
                views.retain(|view| {
                    mounted.contains(&view.pane_id)
                        && self.keeps_nav_view(
                            &view.scope,
                            view.epoch,
                            active_account,
                            active_workspace_id,
                        )
                        && nav_item_shows(item, &view.scope, cx)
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
            self.clear_all_bound_surface_cards(cx);
            self.clear_all_bound_region_tools(cx);
            let mut live = self.contributions.live.borrow_mut();
            if !live.panes.is_empty() {
                live.panes.clear();
            }
            live.active = None;
            return;
        }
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
        self.sync_all_surface_cards(cx);
        self.sync_all_region_tools(cx);
    }
}
