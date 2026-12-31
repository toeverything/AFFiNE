//! Retained left-sidebar view and explicit projection key.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    rc::Rc,
    sync::Arc,
};

use affine_client::{WorkspaceSyncProgress, remote::ServerDeployment};
use ui::{
    AnyElement, Context, Entity, IntoElement, Render, StyleRefinement, Styled, WeakEntity, Window,
    div, px,
};
use ui_tokens::ThemeMode;

use super::{DRAWER_BREAKPOINT, SidebarSection, user_info::active_cloud_account};
use crate::{
    DesktopFlexExt, DesktopPalette, WorkspaceKind,
    sidebar_tree::{DocPath, FavoriteExpansion, SidebarRowKey, TreeGroup},
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct SidebarCloudSummary {
    notifications_available: bool,
    notifications_visible: bool,
    notifications_unread: usize,
    notifications_may_have_more: bool,
    workspace_avatar_ptr: usize,
    sync_state: Option<WorkspaceSyncProgress>,
    sync_session_epoch: Option<u64>,
    sync_server_hash: u64,
    account_hash: u64,
}

impl SidebarCloudSummary {
    fn from_shell(shell: &DesktopShellView) -> Self {
        let store = &shell.state.store;
        let cloud = &shell.cloud;
        let workspace = store.active_workspace();
        let binding = cloud.active_cloud_binding(&workspace.id);
        let workspace_avatar_ptr = match workspace.kind {
            WorkspaceKind::Local => cloud.workspace_avatar_image(store, None, &workspace.id),
            WorkspaceKind::Cloud => binding.and_then(|binding| {
                cloud.workspace_avatar_image(store, Some(&binding.scope), &binding.remote_id)
            }),
        }
        .map_or(0, |img| Arc::as_ptr(&img) as usize);

        let (sync_state, sync_session_epoch, sync_server_hash) = match binding {
            Some(binding) => {
                let server = cloud.servers.iter().find(|entry| {
                    entry.base_url.trim_end_matches('/') == binding.scope.origin.as_str()
                });
                let self_hosted = server.is_some_and(|entry| {
                    entry
                        .cached_capabilities()
                        .map_or(entry.is_self_hosted, |capabilities| {
                            capabilities.deployment == ServerDeployment::Selfhosted
                        })
                });
                let server_name = if self_hosted {
                    server.and_then(|entry| entry.config.as_ref()?.get("name")?.as_str())
                } else {
                    None
                };
                (
                    cloud.workspace_sync_progress(&binding.scope, &binding.remote_id),
                    cloud.session_epochs.get(&binding.scope).copied(),
                    ui::hash(&(self_hosted, server_name)),
                )
            }
            None => (None, None, 0),
        };

        let account_hash = match active_cloud_account(cloud) {
            Some((scope, account, expired)) => {
                let avatar_ptr = cloud
                    .account_avatar_image(scope)
                    .map_or(0, |img| Arc::as_ptr(&img) as usize);
                ui::hash(&(
                    &scope.origin,
                    &scope.user_id,
                    account.display_name(scope),
                    expired,
                    avatar_ptr,
                ))
            }
            None => 0,
        };

        let inbox = &cloud.notifications;
        Self {
            notifications_available: inbox.available(),
            notifications_visible: inbox.visible,
            notifications_unread: inbox.unread(),
            notifications_may_have_more: inbox.may_have_more_unread(),
            workspace_avatar_ptr,
            sync_state,
            sync_session_epoch,
            sync_server_hash,
            account_hash,
        }
    }
}

/// Explicit projection key covering every visual and semantic input to the left sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SidebarProjectionKey {
    workspace_id: String,
    workspace_name: String,
    workspace_kind: WorkspaceKind,
    meta_rev: u64,
    properties_key: Option<(usize, bool, Option<u64>, Option<u64>)>,
    active_route: DesktopRoute,
    width_bits: u32,
    height_bits: u32,
    scroll_y_bits: u32,
    hover_floating: bool,
    switch: bool,
    readonly: bool,
    ask_new_doc_mode: bool,
    invite: bool,
    show_linked_doc: bool,
    expanded_sections: BTreeSet<SidebarSection>,
    expanded_folders: BTreeSet<String>,
    expanded_groups: BTreeSet<TreeGroup>,
    expanded_favorites: BTreeSet<FavoriteExpansion>,
    expanded_docs: BTreeSet<DocPath>,
    hovered_row: Option<SidebarRowKey>,
    theme: ThemeMode,
    direction: ui::Direction,
    display_language: String,
    today_date: String,
    contributed_nav: Vec<(&'static str, &'static str)>,
    cloud_summary: SidebarCloudSummary,
}

impl SidebarProjectionKey {
    fn matches(
        &self,
        shell: &DesktopShellView,
        active_route: &DesktopRoute,
        effective_width: f32,
        height: f32,
        direction: ui::Direction,
        cx: &Context<DesktopShellView>,
    ) -> bool {
        let store = &shell.state.store;
        // Refresh cached derived views via the fast path before checking `properties_cache_key`
        // so property-only updates (without a `meta_rev` bump) invalidate on the same frame.
        let _ = store.views();
        let workspace = store.active_workspace();
        let sidebar = &shell.state.sidebar;
        if self.meta_rev != store.derived.meta_rev
            || self.width_bits != effective_width.to_bits()
            || self.height_bits != height.to_bits()
            || self.scroll_y_bits != sidebar.scroll_y.to_bits()
            || self.hover_floating != sidebar.hover_floating
            || self.theme != shell.state.theme
            || self.direction != direction
            || self.workspace_kind != workspace.kind
            || self.workspace_id != workspace.id
            || self.workspace_name != workspace.name
            || self.active_route != *active_route
            || self.switch != !shell.tab_strip_has_sidebar_switch()
            || self.readonly != shell.is_workspace_readonly()
            || self.ask_new_doc_mode != shell.state.editor_settings.ask_new_doc_mode
            || self.invite != crate::sidebar_tree::invite_members_available(shell)
            || self.show_linked_doc != sidebar.show_linked_doc_in_sidebar()
            || self.hovered_row != sidebar.hovered_row
            || self.display_language != shell.state.display_language
            || self.today_date != shell.state.today_date
            || self.properties_key != store.properties_cache_key()
            || self.expanded_sections != sidebar.expanded_sections
            || self.expanded_folders != sidebar.expanded_folders
            || self.expanded_groups != sidebar.expanded_groups
            || self.expanded_favorites != sidebar.expanded_favorites
            || self.expanded_docs != sidebar.expanded_docs
            || self.cloud_summary != SidebarCloudSummary::from_shell(shell)
        {
            return false;
        }
        let scope = shell.doc_scope("");
        let locale = shell.state.locale();
        let mut shown = shell
            .contributions
            .shown_nav_items(&scope, cx)
            .map(|item| (item.id, item.label(locale)));
        self.contributed_nav.iter().copied().eq(&mut shown)
    }

    fn capture(
        shell: &DesktopShellView,
        active_route: &DesktopRoute,
        effective_width: f32,
        height: f32,
        direction: ui::Direction,
        cx: &Context<DesktopShellView>,
    ) -> Self {
        let store = &shell.state.store;
        let _ = store.views();
        let workspace = store.active_workspace();
        let sidebar = &shell.state.sidebar;
        let scope = shell.doc_scope("");
        let locale = shell.state.locale();
        let contributed_nav = shell
            .contributions
            .shown_nav_items(&scope, cx)
            .map(|item| (item.id, item.label(locale)))
            .collect();
        Self {
            workspace_id: workspace.id.clone(),
            workspace_name: workspace.name.clone(),
            workspace_kind: workspace.kind,
            meta_rev: store.derived.meta_rev,
            properties_key: store.properties_cache_key(),
            active_route: active_route.clone(),
            width_bits: effective_width.to_bits(),
            height_bits: height.to_bits(),
            scroll_y_bits: sidebar.scroll_y.to_bits(),
            hover_floating: sidebar.hover_floating,
            switch: !shell.tab_strip_has_sidebar_switch(),
            readonly: shell.is_workspace_readonly(),
            ask_new_doc_mode: shell.state.editor_settings.ask_new_doc_mode,
            invite: crate::sidebar_tree::invite_members_available(shell),
            show_linked_doc: sidebar.show_linked_doc_in_sidebar(),
            expanded_sections: sidebar.expanded_sections.clone(),
            expanded_folders: sidebar.expanded_folders.clone(),
            expanded_groups: sidebar.expanded_groups.clone(),
            expanded_favorites: sidebar.expanded_favorites.clone(),
            expanded_docs: sidebar.expanded_docs.clone(),
            hovered_row: sidebar.hovered_row.clone(),
            theme: shell.state.theme,
            direction,
            display_language: shell.state.display_language.clone(),
            today_date: shell.state.today_date.clone(),
            contributed_nav,
            cloud_summary: SidebarCloudSummary::from_shell(shell),
        }
    }
}

/// Shared slot for passing prebuilt left-sidebar elements without updating `SidebarPanelView`
/// during parent `DesktopShellView::render` (which would add `sidebar_view` to `own_dependencies`).
pub(crate) struct SidebarPanelSlot {
    pub(crate) prebuilt: Option<AnyElement>,
    width: f32,
    height: f32,
    hover_floating: bool,
}

impl Default for SidebarPanelSlot {
    fn default() -> Self {
        Self {
            prebuilt: None,
            width: 248.0,
            height: 0.0,
            hover_floating: false,
        }
    }
}

/// Persistent retained child view for the desktop left sidebar.
pub(crate) struct SidebarPanelView {
    shell: WeakEntity<DesktopShellView>,
    signal: Entity<()>,
    slot: Rc<RefCell<SidebarPanelSlot>>,
    needs_clean_rebuild: Rc<Cell<bool>>,
    #[cfg(test)]
    render_count: u64,
}

/// Read-only render context for sidebar views that avoids recording `EntityId` write dependencies on `DesktopShellView`.
#[derive(Clone)]
pub(crate) struct ShellRenderCx<'a> {
    shell: Entity<DesktopShellView>,
    app: &'a ui::App,
}

impl<'a> ShellRenderCx<'a> {
    pub(crate) fn new(shell: Entity<DesktopShellView>, app: &'a ui::App) -> Self {
        Self { shell, app }
    }

    pub(crate) fn from_context(cx: &'a Context<DesktopShellView>) -> Self {
        Self {
            shell: cx.entity(),
            app: cx,
        }
    }

    pub(crate) fn entity(&self) -> Entity<DesktopShellView> {
        self.shell.clone()
    }

    pub(crate) fn weak_entity(&self) -> WeakEntity<DesktopShellView> {
        self.shell.downgrade()
    }

    pub(crate) fn listener<E: ?Sized + 'static>(
        &self,
        f: impl Fn(&mut DesktopShellView, &E, &mut Window, &mut Context<DesktopShellView>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut ui::App) + 'static {
        let shell = self.shell.downgrade();
        move |event, window, app| {
            let _ = shell.update(app, |view, cx| f(view, event, window, cx));
        }
    }
}

impl std::ops::Deref for ShellRenderCx<'_> {
    type Target = ui::App;

    fn deref(&self) -> &ui::App {
        self.app
    }
}

impl SidebarPanelView {
    pub(crate) fn new(
        shell: WeakEntity<DesktopShellView>,
        signal: Entity<()>,
        slot: Rc<RefCell<SidebarPanelSlot>>,
        needs_clean_rebuild: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            shell,
            signal,
            slot,
            needs_clean_rebuild,
            #[cfg(test)]
            render_count: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_prebuilt(&self) -> bool {
        self.slot.borrow().prebuilt.is_some()
    }

    #[cfg(test)]
    pub(crate) fn render_count(&self) -> u64 {
        self.render_count
    }

    #[cfg(test)]
    pub(crate) fn reset_render_count(&mut self) {
        self.render_count = 0;
    }
}

impl Render for SidebarPanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = self.signal.read(cx);
        #[cfg(test)]
        {
            self.render_count += 1;
        }
        let (prebuilt, width, height, hover_floating) = {
            let mut slot = self.slot.borrow_mut();
            (
                slot.prebuilt.take(),
                slot.width,
                slot.height,
                slot.hover_floating,
            )
        };
        if let Some(el) = prebuilt {
            return el;
        }
        // Fallback when re-rendered without a parent key change (hover change, chevron
        // animation frame, or view retention disabled). Mark for a clean prebuilt pass on
        // the next parent render so `shell` is scrubbed from `own_dependencies`.
        self.needs_clean_rebuild.set(true);
        let Some(shell) = self.shell.upgrade() else {
            return div().into_any_element();
        };
        shell.read_with(cx, |s, app| {
            let route = s.state.split.active().active_route().clone();
            let palette = crate::palette_for(s.state.theme);
            let render_cx = ShellRenderCx::new(shell.clone(), app);
            s.build_sidebar_panel_element_ro(
                &route,
                width,
                height,
                hover_floating,
                palette,
                window,
                &render_cx,
            )
        })
    }
}

impl DesktopShellView {
    /// Mount the docked left sidebar through the persistent retained `SidebarPanelView`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mount_retained_sidebar_panel(
        &mut self,
        active_route: &DesktopRoute,
        width: f32,
        height: f32,
        settled: bool,
        palette: DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let vp_w: f32 = window.viewport_size().width.into();
        let effective_width = if vp_w < DRAWER_BREAKPOINT {
            width.min(280.0)
        } else {
            width
        };
        #[cfg(test)]
        let force_direct = !self.retained_sidebars.retain_sidebars;
        #[cfg(not(test))]
        let force_direct = false;

        let fail_open = force_direct
            || !settled
            || self.state.sidebar.popup.is_some()
            || self.state.sidebar.workspace_menu_open
            || self.dnd.is_dragging()
            || self.is_resizing_panels();
        if fail_open {
            // Bypass the retained entity while fail-open so `sidebar_view` leaves
            // `rendered_frame.retained` and re-enters cleanly once settled.
            self.retained_sidebars.clear_left();
            return self.build_sidebar_panel_element(
                active_route,
                width,
                height,
                palette,
                window,
                cx,
            );
        }

        let direction = window.layout_direction();
        let was_uninitialized = self.retained_sidebars.sidebar_key.is_none();
        let recovering_clean = self.retained_sidebars.sidebar_needs_clean_rebuild.get();
        let needs_rebuild = was_uninitialized
            || recovering_clean
            || !self
                .retained_sidebars
                .sidebar_key
                .as_ref()
                .is_some_and(|key| {
                    key.matches(self, active_route, effective_width, height, direction, cx)
                });

        if needs_rebuild {
            let element =
                self.build_sidebar_panel_element(active_route, width, height, palette, window, cx);
            let hover_floating = self.state.sidebar.hover_floating;
            self.retained_sidebars
                .sidebar_needs_clean_rebuild
                .set(false);
            self.retained_sidebars.sidebar_key = Some(SidebarProjectionKey::capture(
                self,
                active_route,
                effective_width,
                height,
                direction,
                cx,
            ));
            {
                let mut slot = self.retained_sidebars.sidebar_slot.borrow_mut();
                slot.prebuilt = Some(element);
                slot.width = width;
                slot.height = height;
                slot.hover_floating = hover_floating;
            }
            // Notify the view through its signal without reading the signal in the shell.
            ui::App::notify(cx, self.retained_sidebars.sidebar_signal.entity_id());
            // Guard against any path that skips `SidebarPanelView::render` on this frame:
            // `window.defer` runs during `App::update`'s effect flush (after
            // `arena_clear_needed.clear(cx)`), and `ArenaBox` has no custom `Drop` (only `Deref`
            // validates `valid`), so clearing an unconsumed `Option<AnyElement>` here is safe and
            // ensures no stale `ArenaRef` survives into the next frame.
            let sidebar_slot = Rc::clone(&self.retained_sidebars.sidebar_slot);
            let weak_shell = cx.entity().downgrade();
            window.defer(cx, move |_, app| {
                if sidebar_slot.borrow_mut().prebuilt.take().is_some()
                    && let Some(shell) = weak_shell.upgrade()
                {
                    shell.update(app, |this, _| {
                        this.retained_sidebars.sidebar_key = None;
                    });
                }
            });
        }

        let style = StyleRefinement::default()
            .w(px(effective_width))
            .h_full()
            .flex_shrink(0.0);
        self.retained_sidebars
            .sidebar_view
            .clone()
            .cached(style)
            .into_any_element()
    }
}
