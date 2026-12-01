//! Root `DesktopShellView` (`Workbench`, topbar, multi-tab strip, split-view panes,
//! keyboard shortcuts, and modal layers).

mod calendar_clock;
#[cfg(not(target_family = "wasm"))]
mod connected_workspace;
mod dialogs;
pub(crate) mod editor_prefs;
mod interaction;
mod keys;
mod local_workspace;
mod motion;
mod notifications;
pub(crate) mod page_footer;
pub(crate) mod page_header;
mod pane_press;
pub(crate) mod preferences;
mod registry;
mod resize;
mod retained;
mod search_input;
mod topbar;

#[cfg(test)]
mod peek_lifecycle_tests;
#[cfg(test)]
pub(crate) mod shell_splice_tests;
#[cfg(test)]
mod sidebar_resize_tests;
#[cfg(test)]
pub(crate) mod sidebar_retention_tests;

pub(crate) use local_workspace::StoredBlobs;
pub use local_workspace::{LocalDocStore, LocalWorkspaces, StoredDocs, StoredWorkspaces};
pub use registry::LOCAL_REGISTRY_WORKSPACE_ID;

pub(crate) use interaction::backdrop;
use motion::WorkbenchMotion;
pub(crate) use notifications::bind_editor_notices;
use resize::{ResizeDrag, pointer_capture};
pub(crate) use search_input::search_input_handler;
pub(crate) use topbar::{APP_TABS_HEIGHT, HEADER_HEIGHT};
use topbar::{
    HeaderOverlay, HeaderPosition, SPLIT_BREAKPOINT, ThreePaneDrag, TitleEdit, render_app_tabs,
    render_detail_header, render_header_overlay, render_split_dividers,
};
use ui::{
    Context, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, Window, div, px,
};
use ui_tokens::FONT_SANS;

pub use crate::state::{DesktopAppState, DesktopModal, DocInspectorTab};

use crate::{
    DesktopFlexExt,
    editor_host::{DesktopEditorHost, reference_modifiers},
    palette_for,
    pane_render::render_pane_content,
    peek_view::PeekFocus,
    quick_search::{QUICK_SEARCH_HEIGHT, render_quick_search_modal},
    settings_modal::{SettingsStartPage, SettingsTabInputs, render_settings_modal},
    sidebar_tree::SidebarRowIndex,
};

struct PendingBlockLink {
    workspace_id: String,
    doc_id: String,
    reveal: BlockReveal,
}

pub(crate) enum BlockReveal {
    Outline(String),
    Page(Vec<String>),
    Edgeless {
        block_ids: Vec<String>,
        element_ids: Vec<String>,
    },
}

/// Interactive GPU UI root view for AFFiNE Web Desktop & Electron shell.
pub struct DesktopShellView {
    pub state: DesktopAppState,
    pub(crate) cloud: crate::cloud::DesktopCloudState,
    pub(crate) cloud_runtime: Option<crate::cloud::DesktopCloud>,
    pub(crate) collab: crate::cloud::DesktopCollabState,
    pub(crate) collab_runtime: crate::cloud::collab::DesktopCollabRuntime,
    pub(crate) public_reader: crate::cloud::PublicReaderState,
    pub(crate) public_reader_runtime: crate::cloud::public_reader::PublicReaderRuntime,
    pub(crate) cloud_focus: FocusHandle,
    pub(crate) cloud_clock: (ui::BackgroundExecutor, ui::scheduler::Instant),
    pub(crate) local_zone: crate::views_extra::LocalZone,
    calendar_clock: Option<ui::Task<()>>,
    pub(in crate::workbench) page_header_property_rows:
        std::collections::BTreeMap<String, crate::doc_store::CustomPropertyRowsCache>,
    pub(crate) explorer_prefs: ui::Entity<crate::doc_store::ExplorerPrefsStore>,
    pub(crate) explorer_order_cache:
        std::rc::Rc<std::cell::RefCell<crate::views_extra::ExplorerOrderLru>>,
    pub(crate) editor_host: DesktopEditorHost,
    pending_block: Option<PendingBlockLink>,
    pending_pane_press: Option<crate::split_view::PaneId>,
    pub(crate) sidebar_rows: SidebarRowIndex,
    pub(crate) retained_sidebars: retained::RetainedSidebars,
    pub(crate) dnd: crate::dnd::DndState,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) quick_search_focus: FocusHandle,
    pub(crate) settings_focus: FocusHandle,
    settings_start_page: Option<SettingsStartPage>,
    settings_tab_inputs: Option<SettingsTabInputs>,
    collection_editor_focus: FocusHandle,
    pub(crate) collection_prompt: Option<crate::collection_prompt::CollectionPrompt>,
    header_focus: FocusHandle,
    pub(crate) page_header_focus: FocusHandle,
    header_overlay: Option<HeaderOverlay>,
    pub(crate) page_header_overlay: Option<page_header::PageHeaderOverlay>,
    pub(crate) locked_panes:
        std::collections::BTreeSet<(String, crate::split_view::PaneId, u64, String)>,
    page_header_expanded: page_header::OpenPropertiesTables,
    pub(crate) page_footer_expanded: std::collections::BTreeSet<(String, String)>,
    pub(crate) page_footer_cache: std::cell::RefCell<page_footer::PageFooterCache>,
    title_edit: Option<TitleEdit>,
    three_pane_drag: Option<ThreePaneDrag>,
    #[cfg(target_arch = "wasm32")]
    web_host: Option<crate::wasm_entry::WebDesktopHost>,
    #[cfg(target_arch = "wasm32")]
    was_split: bool,
    pub(crate) modal_return_focus: Option<FocusHandle>,
    pub(crate) peek_focus: PeekFocus,
    pub(crate) search_input: crate::widgets::single_line_input::SingleLineCore,
    resize: Option<ResizeDrag>,
    docked_sidebar_open: Option<bool>,
    saved_sidebar: preferences::SidebarPrefs,
    motion: WorkbenchMotion,
    /// The width at the start of the app tab strip that the window buttons cover.
    window_controls_inset: f32,
    #[cfg(not(target_family = "wasm"))]
    connection: Option<connected_workspace::ConnectedWorkspace>,
    local: Option<local_workspace::LocalBinding>,
    pub(crate) contributions: crate::contributions::Contributions,
    pub(crate) admin: crate::admin_modal::AdminState,
    pub(crate) notifications: notifications::DesktopNotificationHost,
    pub(crate) illustrations: crate::views_extra::illustrations::SharedIllustrations,
    pub(crate) hide_split_folder_warning: bool,
}

impl DesktopShellView {
    pub fn new(state: DesktopAppState, cx: &mut Context<Self>) -> Self {
        cx.on_release(crate::views_extra::illustrations::release_shell_images)
            .detach();
        Self::observe_contributed_confirm_lifecycle(cx);
        let mut state = state;
        let prefs_path = state.prefs_path.clone();
        preferences::restore_sidebar_and_panel_widths(prefs_path.as_deref(), &mut state);
        #[cfg(not(target_arch = "wasm32"))]
        if !cx.has_global::<blocksuite_editor::overlays::RecentIcons>()
            && let Some(path) = &state.prefs_path
        {
            Self::bind_recent_icon_file(cx, path.with_file_name("icon-recents"));
        }
        let saved_sidebar = preferences::SidebarPrefs::of(&state.sidebar, None);
        crate::motion::ensure_epoch(cx);
        let clock = cx.background_executor().clone();
        let started = clock.now();
        let locale = state.locale();
        let weak_shell = cx.weak_entity();
        let retained_sidebars = retained::RetainedSidebars::new(weak_shell.clone(), cx);
        let contributions =
            crate::contributions::Contributions::new(state.theme, locale, weak_shell, cx);
        Self {
            state,
            cloud: Default::default(),
            cloud_runtime: None,
            collab: Default::default(),
            collab_runtime: Default::default(),
            public_reader: Default::default(),
            public_reader_runtime: Default::default(),
            cloud_focus: cx.focus_handle(),
            cloud_clock: (clock, started),
            local_zone: crate::views_extra::LocalZone::system(),
            calendar_clock: None,
            page_header_property_rows: std::collections::BTreeMap::new(),
            explorer_prefs: Self::new_explorer_prefs(cx),
            explorer_order_cache: std::rc::Rc::default(),
            editor_host: DesktopEditorHost::new(),
            pending_block: None,
            pending_pane_press: None,
            sidebar_rows: SidebarRowIndex::default(),
            retained_sidebars,
            dnd: crate::dnd::DndState::new(cx),
            #[cfg(not(target_family = "wasm"))]
            connection: None,
            local: None,
            focus_handle: cx.focus_handle(),
            quick_search_focus: cx.focus_handle(),
            settings_focus: cx.focus_handle(),
            settings_start_page: None,
            settings_tab_inputs: None,
            collection_editor_focus: cx.focus_handle(),
            collection_prompt: None,
            header_focus: cx.focus_handle(),
            page_header_focus: cx.focus_handle(),
            header_overlay: None,
            page_header_overlay: None,
            locked_panes: std::collections::BTreeSet::new(),
            page_header_expanded: page_header::OpenPropertiesTables::new(),
            page_footer_expanded: std::collections::BTreeSet::new(),
            page_footer_cache: std::cell::RefCell::default(),
            title_edit: None,
            three_pane_drag: None,
            #[cfg(target_arch = "wasm32")]
            web_host: None,
            #[cfg(target_arch = "wasm32")]
            was_split: false,
            modal_return_focus: None,
            peek_focus: PeekFocus::new(cx),
            search_input: Default::default(),
            resize: None,
            docked_sidebar_open: None,
            saved_sidebar,
            motion: WorkbenchMotion::default(),
            window_controls_inset: 0.0,
            contributions,
            admin: Default::default(),
            notifications: Default::default(),
            illustrations: std::rc::Rc::default(),
            hide_split_folder_warning: false,
        }
    }

    /// Keep the first `inset` pixels of the app tab strip free for the window buttons of a
    /// window without a system titlebar. The strip then moves the window from its empty area.
    pub fn set_window_controls_inset(&mut self, inset: f32) {
        self.window_controls_inset = inset;
    }

    pub fn state(&self) -> &DesktopAppState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut DesktopAppState {
        &mut self.state
    }

    pub fn editor_host(&self) -> &DesktopEditorHost {
        &self.editor_host
    }

    /// Flattened sidebar tree rows and the window the last frame mounted.
    pub fn sidebar_rows(&self) -> &SidebarRowIndex {
        &self.sidebar_rows
    }

    pub(crate) fn is_resizing_panels(&self) -> bool {
        self.resize.is_some()
    }

    /// Select `block_ids` of `doc_id` in `workspace_id`, or with `edgeless` also its
    /// `element_ids`, once the editor of the document shows.
    pub fn reveal_link_targets(
        &mut self,
        workspace_id: String,
        doc_id: String,
        block_ids: Vec<String>,
        element_ids: Vec<String>,
        edgeless: bool,
    ) {
        let reveal = if edgeless {
            BlockReveal::Edgeless {
                block_ids,
                element_ids,
            }
        } else {
            BlockReveal::Page(block_ids)
        };
        self.queue_block_reveal(workspace_id, doc_id, reveal);
    }

    /// Synchronize live CRDT edits across all mounted `Entity<PlaygroundView>` panes.
    pub fn sync_editors(&mut self, cx: &mut Context<Self>) {
        self.sync_mounted_editors(true, cx);
    }

    fn sync_mounted_editors(
        &mut self,
        collect_editor_changes: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        // Collect media before a closed pane or deleted page can lose its editor.
        let media_changed =
            self.editor_host
                .sync_blobs(&self.state.store, collect_editor_changes, cx);
        self.editor_host.retain_openable_editors(&self.state, cx);
        let docs =
            self.editor_host
                .sync_documents(&mut self.state.store, collect_editor_changes, cx);
        media_changed || docs.shell_changed || (docs.excerpt_changed && self.shows_doc_excerpts())
    }

    /// Flush any mounted `Entity<PlaygroundView>` edits into `DesktopDocStore` and fan out
    /// to sibling panes/outline/topbar immediately when an observed editor changes.
    pub(crate) fn sync_editors_from_observer(&mut self, cx: &mut Context<Self>) {
        if self.sync_mounted_editors(true, cx) {
            cx.notify();
        }
    }
}

impl Focusable for DesktopShellView {
    fn focus_handle(&self, _cx: &ui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DesktopShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        shell_splice_tests::record_render();
        self.settings_tab_inputs = None;
        let _rendering = self.rendering_contributions();
        let capturing_editor = self.editor_host.edgeless_capture_stage();
        if capturing_editor.is_none() {
            self.step_notifications(window, cx);
            #[cfg(not(target_family = "wasm"))]
            if let Some(connection) = &self.connection
                && connection.workspace_id != self.state.store.active_workspace().id
                && let Some(index) = self
                    .state
                    .store
                    .workspaces
                    .iter()
                    .position(|ws| ws.id == connection.workspace_id)
                && self.disconnect_workspace().is_err()
            {
                self.state.switch_workspace(index);
            }
            let flush_editors = self.editor_host.has_editor_to_flush(&self.state);
            self.sync_mounted_editors(flush_editors, cx);
            if !self.state.web_chrome {
                self.state.split.sync_app_tab();
            }
            self.state.reconcile_doc_routes();
            self.explorer_order_cache
                .borrow_mut()
                .retain_workspace(&self.state.store.active_workspace().id);
            let showing_unavailable_inbox = self.cloud.notifications.visible
                && !self.cloud.notifications.available()
                && self.collab_runtime.notifications.is_none();
            self.sync_discussion_views(cx);
            self.cloud.notifications.visible |= showing_unavailable_inbox;
            self.save_local_workspaces_if_changed();
            self.save_sidebar_if_changed();
            #[cfg(target_arch = "wasm32")]
            {
                let split = self.state.split.is_split();
                if self.was_split
                    && !split
                    && let Some(host) = &self.web_host
                {
                    host.on_split_closed();
                }
                self.was_split = split;
            }
            let active_pane_ids = self.state.split.mounted_pane_ids();
            self.retain_page_header_panes(&active_pane_ids);
            self.editor_host.retain_panes(&active_pane_ids, cx);
            self.editor_host
                .sync_focused_pane(self.state.split.active().id, window, cx);
            self.editor_host.begin_html_embed_frame();

            self.editor_host.sync_editor_settings(&self.state, cx);
            self.sync_contributions(cx);
            self.sync_mounted_local_avatar(cx);
            self.cloud.defer_workspace_avatars(&self.state.store, cx);
        }
        let palette = palette_for(self.state.theme);
        let mut root = div()
            .id("shell-root")
            .snapshot(ui::snap_id!("desktop.shell.root"), None)
            .track_focus(&self.focus_handle)
            .capture_any_mouse_down(reference_modifiers(
                self.editor_host.reference_shift.clone(),
            ))
            .capture_any_mouse_up(reference_modifiers(
                self.editor_host.reference_shift.clone(),
            ))
            .relative()
            .w_full()
            .h_full()
            .bg(palette.bg_canvas)
            .font_family(FONT_SANS)
            .flex()
            .flex_col()
            .items_stretch();
        // Registered before the shell keys, so that the top layer takes `Escape` first.
        root = ui_kit::DismissStack::attach_root(root);

        if let Some(editor) = capturing_editor {
            self.reconcile_contributed_confirm(cx);
            let (origin, size) = editor.read(cx).canvas_rect(window);
            return root.child(
                div()
                    .absolute()
                    .left(origin.x)
                    .top(origin.y)
                    .w(size.width)
                    .h(size.height)
                    .child(editor),
            );
        }

        if let Some(editor) = self.editor_host.presentation_stage(&self.state, window, cx) {
            self.editor_host.sync_html_embeds(false, cx);
            let stage = editor.clone();
            return root
                .capture_key_down(move |event, window, app| {
                    if event.keystroke.key == "escape"
                        && stage.update(app, |view, cx| {
                            view.dismiss_transient_on_escape(event, window, cx)
                        })
                    {
                        window.prevent_default();
                        app.stop_propagation();
                    }
                })
                .child(editor);
        }

        root = root
            .capture_key_down(cx.listener(Self::capture_header_key))
            .on_key_down(cx.listener(Self::workbench_key));
        let quick_search_open = self.state.quick_search.open;
        self.sync_admin(cx);
        let settings_open = !quick_search_open && self.state.modal.is_some();
        let peek_open = !quick_search_open && !settings_open && self.state.peek_view.is_open();
        let peek_info_open = peek_open && self.state.peek_view.info_open;

        let editor_open = self.reconcile_collection_prompt(window, cx);
        let hide_header_overlays = quick_search_open || peek_open || settings_open || editor_open;
        if hide_header_overlays {
            self.header_overlay = None;
        }
        self.drop_stale_page_header_overlay(hide_header_overlays, window, cx);
        self.drop_stale_header_controls(cx);
        let cloud_open = self.cloud.dialog.is_some();
        // Set focus before the input handlers paint. The dismiss stack still describes
        // the previous frame here.
        let modal_focus = if cloud_open {
            Some(self.cloud_focus.clone())
        } else if quick_search_open {
            Some(self.quick_search_focus.clone())
        } else if settings_open {
            Some(self.settings_focus.clone())
        } else if let Some(focus) =
            self.active_collection_modal_focus(&self.collection_editor_focus, window)
        {
            Some(focus)
        } else if peek_info_open {
            Some(self.peek_focus.info_focus.clone())
        } else if self.header_overlay.is_some() {
            Some(self.header_focus.clone())
        } else if self.page_header_overlay.is_some() {
            Some(self.page_header_focus.clone())
        } else {
            None
        };
        if (!peek_info_open && self.header_overlay.is_none() && self.page_header_overlay.is_none())
            || !modal_focus
                .as_ref()
                .is_some_and(|focus| focus.contains_focused(window, cx))
        {
            self.update_shell_focus(modal_focus, window, cx);
        }
        self.sync_search_input();

        let vp = window.viewport_size();
        let vp_w: f32 = vp.width.into();
        let vp_h: f32 = vp.height.into();
        let compact = vp_w < 700.0;
        let folded = vp_w < SPLIT_BREAKPOINT;
        let native_tabs_h = if self.state.web_chrome {
            0.0
        } else {
            APP_TABS_HEIGHT
        };
        let body_h = (vp_h - native_tabs_h).max(0.0);
        if folded || self.state.split.panes.len() != 3 {
            self.three_pane_drag = None;
        }
        match (compact, self.docked_sidebar_open) {
            (true, None) => {
                self.docked_sidebar_open = Some(self.state.sidebar.open);
                self.state.sidebar.open = false;
            }
            (false, Some(open)) => {
                self.state.sidebar.open = open;
                self.docked_sidebar_open = None;
            }
            _ => {}
        }
        self.dnd.hits.clear();
        self.update_sidebar_hover_availability(vp_w);
        let panels = self.step_workbench_motion(vp_w, compact, window, cx);
        let (sidebar_w, inspector_w) = (panels.sidebar_w, panels.inspector_w);
        let (drawer_open, inspector_floating) =
            (panels.drawer_open, panels.floating_inspector.is_some());
        let sidebar = sidebar_w > 0.0 || drawer_open || self.state.sidebar.hover_floating;
        let settings = settings_open && self.state.modal == Some(DesktopModal::Settings);
        self.sync_account_avatar(sidebar, settings, cx);
        let workbench_w = (vp_w - sidebar_w - inspector_w).max(0.0);
        let panes_shielded = self.has_open_shell_overlay()
            || drawer_open
            || inspector_floating
            || self.page_header_overlay.is_some()
            || self.title_edit.is_some()
            || self.resize.is_some()
            || self.three_pane_drag.is_some();
        let pane_body_h = (body_h - HEADER_HEIGHT).max(0.0);

        let active_route = self.state.split.active().active_route().clone();
        let active_doc_id = active_route.doc_id().map(ToOwned::to_owned);
        let pane_count = self.state.split.panes.len();
        let visible_panes = if folded {
            let active = self.state.split.active_pane;
            active..active + 1
        } else {
            0..pane_count
        };
        let widths = self.state.split.pane_fractions();
        let mut panes_row = div().flex().w_full().h_full().items_stretch();
        let mut pane_origin_x = sidebar_w;
        let pane_origin_y = native_tabs_h + HEADER_HEIGHT;
        for idx in visible_panes.clone() {
            let pane_w = workbench_w * if folded { 1.0 } else { widths[idx] };
            let first = idx == visible_panes.start;
            let last = idx + 1 == visible_panes.end;
            let (header, explorer_view_picker) = render_detail_header(
                self,
                HeaderPosition {
                    index: idx,
                    first,
                    last,
                    split_visible: pane_count > 1,
                    width: pane_w,
                    right: pane_origin_x + pane_w,
                    bottom: pane_origin_y,
                },
                palette,
                cx,
            );

            let banner = (idx == self.state.split.active_pane)
                .then(|| crate::cloud::chrome::recovery_banner(self, palette, cx))
                .flatten();
            let banner_height = if banner.is_some() { 40.0 } else { 0.0 };
            let page_header = self.prepare_pane_page_header(idx, pane_w, palette, window, cx);
            let pane_id = self.state.split.panes[idx].id;
            let contributed_view = match self.state.split.panes[idx].active_route() {
                crate::split_view::DesktopRoute::Contributed(id) => {
                    let scope = self.doc_scope("");
                    let epoch = self.scope_epoch(&scope);
                    self.contributions.nav_view(pane_id, id, scope, epoch, cx)
                }
                _ => None,
            };
            let content = render_pane_content(
                &mut self.state.split.panes[idx],
                idx,
                &mut self.state.store,
                &mut self.editor_host,
                self.state.theme,
                palette,
                pane_origin_x,
                pane_origin_y + banner_height,
                (pane_w, explorer_view_picker),
                (pane_body_h - banner_height).max(0.0),
                self.state.inspector_tab.is_none(),
                page_header,
                contributed_view,
                window,
                cx,
            );
            if idx == self.state.split.active_pane
                && let Some(target) = self.pending_block.take()
                && target.workspace_id == self.state.store.active_workspace().id
                && self.state.split.panes[idx].active_route().doc_id()
                    == Some(target.doc_id.as_str())
                && let Some(editor) = self.editor_host.pane_entity(self.state.split.panes[idx].id)
            {
                editor.update(cx, |view, cx| match target.reveal {
                    BlockReveal::Outline(id) => view.reveal_outline_heading(Some(id), cx),
                    BlockReveal::Page(ids) => view.reveal_linked_blocks(ids, cx),
                    BlockReveal::Edgeless {
                        block_ids,
                        element_ids,
                    } => {
                        view.reveal_linked_edgeless_selection(block_ids, element_ids, cx);
                    }
                });
            }
            pane_origin_x += pane_w;

            let pane_id = self.state.split.panes[idx].id;
            let mut pane_el = div()
                .snapshot_surface(ui::snap_id!("pane.{idx}"))
                .id(ui::SharedString::from(format!("desktop.pane.{idx}")))
                .snapshot(
                    ui::snap_id!("desktop.pane.{idx}"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .w(px(pane_w))
                .flex_shrink(0.0)
                .relative()
                .h_full()
                .flex()
                .flex_col()
                .min_w_0()
                .min_h_0()
                .capture_any_mouse_down(cx.listener(move |this, _, _, cx| {
                    this.activate_pane_after_press(idx, pane_id, cx);
                }))
                .child(header)
                .children((pane_count > 1).then(|| {
                    crate::split_view::SplitIndicator::capsule(
                        self.state.theme,
                        palette,
                        self.state.split.active_pane == idx,
                    )
                }))
                .children(banner)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(content),
                );

            self.connect_comment_editor(pane_id, cx);
            self.connect_editor_actions(pane_id, cx);
            pane_el = pane_el.child(crate::dnd::pane_drop_zone(&self.dnd, pane_id));
            if !last {
                pane_el = pane_el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom(px(0.0))
                        .right(px(0.0))
                        .w(px(1.0))
                        .bg(palette.border),
                );
            }
            if idx == self.state.split.active_pane {
                pane_el = pane_el.track_focus(&self.peek_focus.active_pane_focus);
            }
            panes_row = panes_row.child(pane_el);
        }

        let corner_widget = crate::contributions::render_corner_widget(
            self,
            visible_panes.end.saturating_sub(1),
            cx,
        );
        let workbench = div()
            .id("desktop.workbench")
            .snapshot(
                ui::snap_id!("desktop.workbench"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(palette.bg_canvas)
            .child(panes_row)
            .children(corner_widget);

        if !self.state.web_chrome {
            root = root.child(render_app_tabs(self, palette, cx));
        }
        let doc_id = active_doc_id.as_deref();
        let top = native_tabs_h + HEADER_HEIGHT;
        root = self.mount_docked_panels(
            root,
            &panels,
            workbench,
            &active_route,
            doc_id,
            (vp_w, body_h, native_tabs_h),
            palette,
            window,
            cx,
        );
        if !folded {
            root = root.children(render_split_dividers(
                self,
                sidebar_w,
                native_tabs_h,
                workbench_w,
                palette,
                cx,
            ));
        }

        root = self.mount_panel_overlays(
            root,
            &panels,
            &active_route,
            doc_id,
            (vp_w, vp_h),
            top,
            palette,
            window,
            cx,
        );

        let panel = crate::contributions::render_anchored_panel(self, (vp_w, vp_h), window, cx);
        root = root.children(panel);
        let quick_search = render_quick_search_modal(
            self,
            interaction::modal_size(vp_w, vp_h, QUICK_SEARCH_HEIGHT),
            palette,
            cx,
        );
        root = root.children(quick_search);
        if !quick_search_open {
            if peek_open {
                root = root.child(self.render_peek_layer((vp_w, vp_h), palette, window, cx));
            } else if let Some(dialog) = self.render_dialog_modal(window, cx) {
                root = root.child(dialog);
            } else if settings_open {
                let inputs = SettingsTabInputs::default();
                self.settings_tab_inputs = Some(inputs.clone());
                root = root.child(render_settings_modal(
                    self.state.theme_preference,
                    &self.settings_focus,
                    self.settings_start_page.take(),
                    palette,
                    inputs,
                    cx,
                ));
            }
        }

        let header_overlay = render_header_overlay(self, (vp_w, vp_h), palette, cx);
        let ph_overlay = page_header::render_page_header_overlay(self, (vp_w, vp_h), palette, cx);
        root = root.children(header_overlay).children(ph_overlay);
        let editor_focus = self.collection_editor_focus.clone();
        root = root.children(self.render_collection_editor(&editor_focus, window, cx));
        root = root.children(self.render_collection_prompt(palette, window, cx));
        root = root.children(crate::sidebar::render_link_picker(self, palette, cx));
        root = root.children(self.render_contributed_confirm((vp_w, vp_h), palette, window, cx));
        root = root.children(crate::views_extra::notifications::unavailable_popup(
            self,
            (vp_w, vp_h),
            (sidebar_w, native_tabs_h),
            hide_header_overlays,
            palette,
            cx,
        ));
        root = root.children(crate::cloud::workbench_overlays(
            self,
            (vp_w, vp_h),
            (sidebar_w, native_tabs_h),
            hide_header_overlays,
            palette,
            cx,
        ));
        root = root.child(self.dnd.preview.clone());
        root = root.children(crate::dnd::render_split_indicator(&self.dnd, palette));
        root = root.child(pointer_capture(self.resize.is_some(), top, cx));
        root = root.child(self.render_notification_layer(cx));
        root = root.child(self.render_line_toast_layer(cx));
        if cloud_open
            || quick_search_open
            || settings_open
            || editor_open
            || peek_info_open
            || self.header_overlay.is_some()
            || self.page_header_overlay.is_some()
        {
            self.peek_focus.cover(&self.editor_host, window, cx);
        } else if !peek_open {
            self.peek_focus.leave(
                &mut self.state,
                &self.editor_host,
                &self.focus_handle,
                window,
                cx,
            );
        }
        self.peek_focus.last_active_pane = Some(self.state.split.active().id);
        self.editor_host.sync_html_embeds(panes_shielded, cx);

        root
    }
}

#[cfg(test)]
mod tests {
    use super::{DesktopAppState, DesktopShellView, px};
    use crate::register_desktop_fonts;
    use ui::{
        AnyWindowHandle, AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform,
        HeadlessWindow, Keystroke, Pixels, PlatformInputHandler, PlatformWindow, Point,
        WindowBounds, WindowHandle, WindowOptions, harness::SnapshotRect, point, size,
    };
    use ui_tokens::ThemeMode;

    #[test]
    fn native_recents_keep_the_host_path_across_shell_mounts_and_restart() {
        use blocksuite_editor::overlays::{RecentIconKind, RecentIcons};

        let root = std::env::temp_dir().join(format!("affine-host-recents-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let host_path = root.join("data/icon-recents");
        let prefs_path = root.join("prefs/preferences.json");
        let open = || {
            let platform = HeadlessPlatform::new(800, 600, 1.0);
            let app = Application::with_platform(platform).run_embedded(|_| {});
            app.update(|cx| {
                DesktopShellView::bind_recent_icon_file(cx, host_path.clone());
                for _ in 0..2 {
                    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-04");
                    state.bind_prefs_path(prefs_path.clone());
                    cx.new(|cx| DesktopShellView::new(state, cx));
                }
            });
            app
        };
        open().update(|cx| RecentIcons::remember(cx, RecentIconKind::Icon, "FolderPanel"));
        assert_eq!(
            std::fs::read_to_string(&host_path).unwrap(),
            "FolderPanel\n\n"
        );
        assert!(!prefs_path.with_file_name("icon-recents").exists());
        open().update(|cx| {
            assert_eq!(
                RecentIcons::entries(cx, RecentIconKind::Icon),
                ["FolderPanel"]
            );
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    struct HeaderTest {
        app: ApplicationHandle,
        shell: WindowHandle<DesktopShellView>,
        window: HeadlessWindow,
    }

    impl HeaderTest {
        fn web(width: u32, height: u32, split: bool) -> Self {
            let platform = HeadlessPlatform::new(width, height, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|cx| {
                register_desktop_fonts(cx).expect("desktop fonts");
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let mut state =
                                DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
                            state.web_chrome = true;
                            if split {
                                state.open_split_edgeless_for_active_doc();
                            }
                            DesktopShellView::new(state, cx)
                        })
                    },
                )
                .expect("desktop window")
            });
            let window = platform.windows().pop().expect("headless window");
            window.request_frame();
            Self { app, shell, window }
        }

        fn center(&self, id: &str) -> Point<Pixels> {
            self.app.update(|cx| {
                self.shell
                    .update(cx, |_, window, _| {
                        let bounds = window.frame_snapshot().elements[id].bounds;
                        point(
                            px(bounds.x + bounds.width * 0.5),
                            px(bounds.y + bounds.height * 0.5),
                        )
                    })
                    .expect("desktop shell")
            })
        }

        fn click(&self, id: &str) {
            self.window.simulate_click(self.center(id));
            self.window.request_frame();
        }

        fn input(&self, f: impl FnOnce(&mut PlatformInputHandler)) {
            let mut window = self.window.clone();
            let mut handler = window.take_input_handler().expect("focused title input");
            f(&mut handler);
            window.set_input_handler(handler);
            self.window.request_frame();
        }

        fn key(&self, key: &'static str) {
            self.app.update(|cx| {
                AnyWindowHandle::from(self.shell)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                    })
                    .expect("desktop window")
            });
            self.window.request_frame();
        }
    }

    #[test]
    fn web_header_renames_with_enter_or_blur_and_trashes_only_after_confirmation() {
        let ui = HeaderTest::web(1280, 800, false);
        for (text, exit, expected) in [
            ("Cancelled", "escape", "AFFiNE Desktop Shell Architecture"),
            ("标题 👋", "enter", "标题 👋"),
            ("After blur", "blur", "After blur"),
        ] {
            ui.click("desktop.topbar.title");
            ui.input(|input| input.replace_text_in_range(None, text));
            if exit == "blur" {
                ui.click("desktop.topbar.more");
                ui.key("escape");
            } else {
                ui.key(exit);
            }
            ui.app.update(|cx| {
                ui.shell
                    .update(cx, |shell, _, _| {
                        assert_eq!(
                            shell
                                .state
                                .store
                                .get_doc("doc-arch")
                                .expect("document")
                                .meta
                                .title,
                            expected
                        );
                    })
                    .expect("desktop shell")
            });
        }

        for (action, trashed) in [("cancel", false), ("confirm", true)] {
            ui.click("desktop.topbar.more");
            ui.click("desktop.header.menu.trash");
            ui.app.update(|cx| {
                ui.shell
                    .update(cx, |shell, _, _| {
                        assert!(
                            !shell
                                .state
                                .store
                                .get_doc("doc-arch")
                                .expect("document")
                                .meta
                                .trashed
                        );
                    })
                    .expect("desktop shell")
            });
            ui.click(&format!("desktop.header.trash.{action}"));
            ui.app.update(|cx| {
                ui.shell
                    .update(cx, |shell, _, _| {
                        assert_eq!(
                            shell
                                .state
                                .store
                                .get_doc("doc-arch")
                                .expect("document")
                                .meta
                                .trashed,
                            trashed
                        );
                    })
                    .expect("desktop shell")
            });
        }
    }

    #[test]
    fn title_escape_cancels_preedit_before_it_can_cancel_the_rename() {
        let draft = "First draft";
        let original = "AFFiNE Desktop Shell Architecture";
        for (exit, expected) in [("enter", draft), ("escape", original)] {
            let ui = HeaderTest::web(1280, 800, false);
            ui.click("desktop.topbar.title");
            ui.input(|input| {
                input.replace_text_in_range(None, draft);
                input.replace_and_mark_text_in_range(None, "候補", Some(2..2));
                assert_eq!(input.marked_text_range(), Some(11..13));
            });
            ui.key("escape");
            ui.app.update(|cx| {
                ui.shell
                    .update(cx, |_, window, _| {
                        assert!(
                            window.frame_snapshot().elements["desktop.topbar.title_input"].focused
                        );
                    })
                    .expect("desktop shell")
            });
            ui.input(|input| {
                assert!(input.marked_text_range().is_none());
                assert_eq!(
                    input.text_for_range(0..13, &mut None).as_deref(),
                    Some(draft)
                );
            });
            ui.key(exit);
            ui.app.update(|cx| {
                ui.shell
                    .update(cx, |shell, _, _| {
                        assert!(shell.title_edit.is_none());
                        assert_eq!(
                            shell.state.store.get_doc("doc-arch").unwrap().meta.title,
                            expected
                        );
                    })
                    .expect("desktop shell")
            });
        }
    }

    #[test]
    fn narrow_trash_dialog_contains_a_long_title_and_accepts_confirmation() {
        let viewport = SnapshotRect::new(0.0, 0.0, 390.0, 460.0);
        let ui = HeaderTest::web(390, 460, false);
        let long_title = "Quarterly planning notes ".repeat(60).trim_end().to_owned();
        ui.click("desktop.topbar.title");
        ui.input(|input| input.replace_text_in_range(None, &long_title));
        ui.key("enter");
        ui.click("desktop.topbar.more");
        ui.click("desktop.header.menu.trash");

        ui.app.update(|cx| {
            ui.shell
                .update(cx, |shell, window, _| {
                    let doc = &shell.state.store.get_doc("doc-arch").unwrap().meta;
                    assert_eq!(doc.title, long_title);
                    assert!(!doc.trashed);
                    let frame = window.frame_snapshot();
                    let elements = &frame.elements;
                    let dialog = elements["desktop.header.dialog"].bounds;
                    assert_contains(viewport, dialog);
                    for id in [
                        "desktop.header.trash.cancel",
                        "desktop.header.trash.confirm",
                        "desktop.header.trash.body",
                    ] {
                        let element = &elements[id];
                        assert_contains(dialog, element.bounds);
                        assert_contains(element.content_mask, element.bounds);
                    }
                    assert!(
                        elements["desktop.header.trash.body"].bounds.bottom()
                            <= elements["desktop.header.trash.cancel"].bounds.y
                    );
                })
                .expect("desktop shell")
        });

        ui.click("desktop.header.trash.confirm");
        ui.app.update(|cx| {
            ui.shell
                .update(cx, |shell, _, _| {
                    assert!(shell.state.store.get_doc("doc-arch").unwrap().meta.trashed);
                    assert!(shell.header_overlay.is_none());
                })
                .expect("desktop shell")
        });
    }

    fn assert_contains(outer: SnapshotRect, inner: SnapshotRect) {
        assert!(!inner.is_empty(), "{inner:?}");
        assert!(
            outer.contains_point(inner.x, inner.y)
                && outer.contains_point(inner.right(), inner.bottom()),
            "{outer:?} does not contain {inner:?}"
        );
    }

    #[test]
    fn split_indicator_keeps_its_hit_target_and_header_controls_clickable() {
        for (width, visible) in [(1200, 2), (1500, 3), (390, 1)] {
            let ui = HeaderTest::web(width, 460, true);
            if visible == 3 {
                ui.app.update(|cx| {
                    ui.shell
                        .update(cx, |shell, _, cx| {
                            shell.state.open_split_edgeless_for_active_doc();
                            cx.notify();
                        })
                        .expect("desktop shell")
                });
                ui.window.request_frame();
            }
            ui.app.update(|cx| {
                ui.shell
                    .update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let header_ids: Vec<_> = frame
                            .elements
                            .keys()
                            .filter_map(|id| id.strip_suffix(".split_indicator"))
                            .collect();
                        assert_eq!(header_ids.len(), visible);
                        for prefix in header_ids {
                            let trigger = &frame.elements[&format!("{prefix}.split_indicator")];
                            assert!(trigger.interactive, "{prefix}");
                            assert_eq!((trigger.bounds.width, trigger.bounds.height), (60.0, 15.0));
                            let dots = SnapshotRect::new(
                                trigger.bounds.x + (trigger.bounds.width - 16.0) * 0.5,
                                trigger.bounds.center_y() - 2.0,
                                16.0,
                                4.0,
                            );
                            for (id, element) in &frame.elements {
                                if !id.strip_prefix(prefix).is_some_and(|suffix| {
                                    suffix.starts_with('.') && suffix != ".split_indicator"
                                }) || !element.interactive
                                {
                                    continue;
                                }
                                let b = element.bounds;
                                assert!(
                                    dots.right() <= b.x
                                        || b.right() <= dots.x
                                        || dots.center_y() <= b.y
                                        || b.bottom() <= dots.center_y(),
                                    "{width}px: {id} {b:?} covers the center of {prefix} dots {dots:?}"
                                );
                            }
                        }
                    })
                    .expect("desktop shell")
            });
            if width == 1200 {
                let lock_click = ui.app.update(|cx| {
                    ui.shell
                        .update(cx, |shell, window, _| {
                            let pane = &shell.state.split.panes[1];
                            let tab = pane.active_tab();
                            assert!(!shell.is_pane_locked(
                                pane.id,
                                tab.id,
                                tab.route.doc_id().unwrap()
                            ));
                            let elements = &window.frame_snapshot().elements;
                            let trigger = elements["desktop.pane.1.topbar.split_indicator"].bounds;
                            let lock = elements["desktop.pane.1.topbar.lock_toggle"].bounds;
                            let left = trigger.x.max(lock.x);
                            let top = trigger.y.max(lock.y);
                            let right = trigger.right().min(lock.right());
                            let bottom = trigger.bottom().min(lock.bottom());
                            if left < right && top < bottom {
                                point(px((left + right) * 0.5), px((top + bottom) * 0.5))
                            } else {
                                point(px(lock.x + lock.width * 0.5), px(lock.center_y()))
                            }
                        })
                        .expect("desktop shell")
                });
                ui.window.simulate_click(lock_click);
                ui.window.request_frame();
                ui.app.update(|cx| {
                    ui.shell
                        .update(cx, |shell, window, _| {
                            let pane = &shell.state.split.panes[1];
                            let tab = pane.active_tab();
                            assert!(shell.is_pane_locked(
                                pane.id,
                                tab.id,
                                tab.route.doc_id().unwrap()
                            ));
                            assert!(
                                !window
                                    .frame_snapshot()
                                    .elements
                                    .contains_key("desktop.split_view.menu")
                            );
                        })
                        .expect("desktop shell")
                });
                ui.click("desktop.pane.1.topbar.split_indicator");
                ui.app.update(|cx| {
                    ui.shell
                        .update(cx, |_, window, _| {
                            assert!(
                                window
                                    .frame_snapshot()
                                    .elements
                                    .contains_key("desktop.split_view.menu")
                            );
                        })
                        .expect("desktop shell")
                });
            }
        }
    }

    #[test]
    fn split_header_clicks_reach_the_control_or_the_visible_dots() {
        use crate::DesktopRoute;

        const INDICATOR: &str = "desktop.pane.1.topbar.split_indicator";
        const SPLIT_MENU: &str = "desktop.split_view.menu";
        const LOCK: &str = "desktop.pane.1.topbar.lock_toggle";
        const JOURNAL_PREV: &str = "desktop.pane.1.topbar.journal_previous";
        const JOURNAL_NEXT: &str = "desktop.pane.1.topbar.journal_next";
        const DAY_PREFIX: &str = "desktop.pane.1.topbar.day.";
        const SELECT: &str = "desktop.pane.1.trash.select_all";
        const NEW_DOC: &str = "desktop.explorer.new_doc";
        const EXPLORER_NAV: &[(&str, &str)] = &[
            ("desktop.explorer.nav.docs", "desktop.list.doc.doc-arch"),
            (
                "desktop.explorer.nav.collections",
                "desktop.explorer.overview.rules.col-rust-core",
            ),
            (
                "desktop.explorer.nav.tags",
                "desktop.explorer.overview.edit.rust",
            ),
            ("desktop.explorer.display", "desktop.explorer.display.body"),
            ("desktop.explorer.new_doc.menu", "desktop.explorer.menu"),
            (NEW_DOC, "desktop.explorer.collection_create"),
            (
                "desktop.explorer.breadcrumb.collections",
                "desktop.explorer.overview.rules.col-rust-core",
            ),
            (
                "desktop.explorer.breadcrumb.tags",
                "desktop.explorer.overview.edit.rust",
            ),
            (
                "desktop.explorer.breadcrumb.tag",
                "desktop.explorer.tag_switcher",
            ),
        ];
        let routes: [(DesktopRoute, &[(&str, &str)]); 6] = [
            (DesktopRoute::Doc("doc-arch".into()), &[(LOCK, LOCK)]),
            (
                DesktopRoute::Journals,
                &[(JOURNAL_PREV, DAY_PREFIX), (JOURNAL_NEXT, DAY_PREFIX)],
            ),
            (DesktopRoute::AllDocs, EXPLORER_NAV),
            (
                DesktopRoute::Collection("col-rust-core".into()),
                EXPLORER_NAV,
            ),
            (DesktopRoute::Tag("rust".into()), EXPLORER_NAV),
            (DesktopRoute::Trash, &[(SELECT, SELECT)]),
        ];

        for (route, controls) in routes {
            let mut visible_controls = 0;
            for width in [390, 850, 1200, 1500] {
                let open = || {
                    let ui = HeaderTest::web(width, 800, true);
                    ui.app.update(|cx| {
                        ui.shell
                            .update(cx, |shell, _, cx| {
                                if route == DesktopRoute::Trash {
                                    assert!(shell.state.trash_doc("doc-sync"));
                                }
                                shell.state.navigate_active_pane(route.clone());
                                cx.notify();
                            })
                            .unwrap();
                    });
                    ui.window.request_frame();
                    if route == DesktopRoute::Trash {
                        ui.click("desktop.trash.select.doc-sync");
                    }
                    ui
                };
                let ui = open();
                let frame = ui.app.update(|cx| {
                    ui.shell
                        .update(cx, |_, window, _| window.frame_snapshot().clone())
                        .unwrap()
                });
                ui.click(INDICATOR);
                ui.app.update(|cx| {
                    ui.shell
                        .update(cx, |_, window, _| {
                            assert!(
                                window.frame_snapshot().elements.contains_key(SPLIT_MENU),
                                "{route:?}, {width}px"
                            );
                        })
                        .unwrap();
                });

                for &(control, effect) in controls {
                    let Some(target) = frame.elements.get(control) else {
                        continue;
                    };
                    if !target.interactive {
                        continue;
                    }
                    let split = frame.elements[INDICATOR].bounds;
                    let bounds = target.bounds;
                    let clip = target.content_mask;
                    let left = bounds.x.max(clip.x);
                    let top = bounds.y.max(clip.y);
                    let right = bounds.right().min(clip.right());
                    let bottom = bounds.bottom().min(clip.bottom());
                    if left >= right || top >= bottom {
                        continue;
                    }
                    visible_controls += 1;
                    let overlap_left = left.max(split.x);
                    let overlap_top = top.max(split.y);
                    let overlap_right = right.min(split.right());
                    let overlap_bottom = bottom.min(split.bottom());
                    let (x, y) = if overlap_left < overlap_right && overlap_top < overlap_bottom {
                        (
                            (overlap_left + overlap_right) / 2.0,
                            (overlap_top + overlap_bottom) / 2.0,
                        )
                    } else if matches!(control, LOCK | SELECT | JOURNAL_PREV | JOURNAL_NEXT) {
                        ((left + right) / 2.0, (top + bottom) / 2.0)
                    } else {
                        continue;
                    };
                    let point = point(px(x), px(y));
                    let ui = open();
                    ui.window.simulate_click(point);
                    ui.window.request_frame();
                    ui.app.update(|cx| {
                        ui.shell
                            .update(cx, |shell, window, _| {
                                let elements = &window.frame_snapshot().elements;
                                assert!(
                                    !elements.contains_key(SPLIT_MENU),
                                    "{route:?}, {width}px, {control}"
                                );
                                match control {
                                    LOCK => {
                                        let pane = shell.state.split.active();
                                        let tab = pane.active_tab();
                                        assert!(shell.is_pane_locked(pane.id, tab.id, "doc-arch"));
                                    }
                                    SELECT => assert_ne!(elements[effect].text, target.text),
                                    NEW_DOC if !matches!(route, DesktopRoute::Collection(_)) => {
                                        assert!(
                                            shell
                                                .state
                                                .split
                                                .active()
                                                .active_route()
                                                .doc_id()
                                                .is_some()
                                        );
                                    }
                                    JOURNAL_PREV | JOURNAL_NEXT => {
                                        let days = |elements: &ui::harness::FrameElements| {
                                            elements
                                                .values()
                                                .filter_map(|el| {
                                                    el.local_id()
                                                        .strip_prefix(DAY_PREFIX)
                                                        .map(str::to_owned)
                                                })
                                                .collect::<Vec<_>>()
                                        };
                                        assert_ne!(days(elements), days(&frame.elements));
                                    }
                                    _ => assert!(
                                        elements
                                            .values()
                                            .any(|el| el.local_id().starts_with(effect)),
                                        "{route:?}, {width}px, {control} should show {effect}"
                                    ),
                                }
                            })
                            .unwrap();
                    });
                }
            }
            assert!(visible_controls > 0, "{route:?} has no visible controls");
        }
    }

    #[test]
    fn split_journal_indicator_centers_its_capsule_and_leaves_the_date_clickable() {
        use crate::{DesktopRoute, ThemePreference};

        for (mode, preference) in [
            (ThemeMode::Light, ThemePreference::Light),
            (ThemeMode::Dark, ThemePreference::Dark),
        ] {
            let ui = HeaderTest::web(1440, 900, true);
            ui.app.update(|cx| {
                ui.shell
                    .update(cx, |shell, _, cx| {
                        shell.state.navigate_active_pane(DesktopRoute::Journals);
                        shell.state.set_theme_preference(preference);
                        cx.notify();
                    })
                    .unwrap();
            });
            ui.window.request_frame();
            let date_click = ui.app.update(|cx| {
                ui.shell
                    .update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let indicator =
                            frame.elements["desktop.pane.1.topbar.split_indicator"].bounds;
                        let day = frame.elements["desktop.pane.1.topbar.day.2026-12-02"].bounds;
                        assert_eq!(indicator.height, 15.0);
                        let background = crate::theme_tokens_for(mode)
                            .color("--affine-v2-layer-background-primary")
                            .map(crate::rgba_to_hsla)
                            .unwrap();
                        let capsule = window
                            .rendered_scene()
                            .quads
                            .iter()
                            .find(|quad| {
                                quad.background == ui::Background::from(background)
                                    && quad.bounds.size.width.0 == 24.0
                                    && quad.bounds.size.height.0 == 10.0
                                    && (quad.bounds.origin.x.0 + 12.0
                                        - (indicator.x + indicator.width / 2.0))
                                        .abs()
                                        <= 0.5
                                    && (quad.bounds.origin.y.0 + 5.0 - indicator.center_y()).abs()
                                        <= 0.5
                            })
                            .expect("centered split indicator capsule");
                        assert_eq!(capsule.corner_radii.top_left.0, 5.0);
                        let x = day.x + day.width / 2.0;
                        let y = day.y.max(indicator.bottom()) + 1.0;
                        assert!(day.contains_point(x, y), "{mode:?}: {day:?}");
                        point(px(x), px(y))
                    })
                    .unwrap()
            });
            ui.window.simulate_click(date_click);
            ui.window.request_frame();
            ui.app.update(|cx| {
                ui.shell
                    .update(cx, |shell, window, _| {
                        assert_eq!(
                            shell.state.split.active().active_route().doc_id(),
                            Some("doc-journal-today")
                        );
                        assert!(
                            !window
                                .frame_snapshot()
                                .elements
                                .contains_key("desktop.split_view.menu")
                        );
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn split_indicator_paints_below_the_floating_inspector() {
        let ui = HeaderTest::web(800, 800, true);
        ui.app.update(|cx| {
            ui.shell
                .update(cx, |shell, _, cx| {
                    shell
                        .state
                        .navigate_active_pane(crate::DesktopRoute::Journals);
                    shell.state.toggle_inspector();
                    cx.notify();
                })
                .unwrap();
        });
        ui.window.request_frame();
        ui.app.update(|cx| {
            ui.shell
                .update(cx, |shell, window, _| {
                    let frame = window.frame_snapshot();
                    let bounds = frame.elements["desktop.pane.1.topbar.split_indicator"].bounds;
                    let backdrop = frame.elements["desktop.inspector.backdrop"].bounds;
                    let scrim = ui::Background::from(crate::palette_for(shell.state.theme).scrim);
                    let quads = &window.rendered_scene().quads;
                    let capsule = quads
                        .iter()
                        .find(|quad| {
                            quad.bounds.size.width.0 == 24.0
                                && quad.bounds.size.height.0 == 10.0
                                && (quad.bounds.origin.x.0 + 12.0 - (bounds.x + bounds.width / 2.0))
                                    .abs()
                                    <= 0.5
                                && (quad.bounds.origin.y.0 + 5.0 - bounds.center_y()).abs() <= 0.5
                        })
                        .expect("split indicator capsule");
                    let overlay = quads
                        .iter()
                        .find(|quad| {
                            quad.background == scrim
                                && quad.bounds.size.width.0 == backdrop.width
                                && quad.bounds.size.height.0 == backdrop.height
                        })
                        .expect("floating inspector scrim");
                    assert!(
                        backdrop.contains_point(bounds.x + bounds.width / 2.0, bounds.center_y())
                    );
                    assert!(
                        capsule.order < overlay.order,
                        "{capsule:?} above {overlay:?}"
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn web_split_folds_to_active_pane_and_keeps_the_other_pane() {
        let ui = HeaderTest::web(390, 844, true);
        ui.app.update(|cx| {
            ui.shell
                .update(cx, |shell, window, _| {
                    assert_eq!(shell.state.split.panes.len(), 2);
                    let frame = window.frame_snapshot();
                    assert!(!frame.elements.contains_key("desktop.pane.0"));
                    assert!(!frame.elements.contains_key("desktop.app_tabs"));
                    assert_eq!(frame.elements["desktop.pane.1"].bounds.width, 390.0);
                    assert_eq!(frame.elements["desktop.pane.1.topbar"].bounds.height, 52.0);
                })
                .expect("desktop shell")
        });
        ui.click("desktop.pane.1.topbar.more");
        ui.app.update(|cx| {
            ui.shell
                .update(cx, |_, window, _| {
                    assert!(
                        !window
                            .frame_snapshot()
                            .elements
                            .contains_key("desktop.header.menu.split")
                    );
                })
                .expect("desktop shell")
        });
        ui.key("escape");
        ui.click("desktop.pane.1.topbar.split_indicator");
        ui.click("desktop.split_view.close");
        ui.app.update(|cx| {
            ui.shell
                .update(cx, |shell, _, _| {
                    assert_eq!(shell.state.split.panes.len(), 1);
                    assert_eq!(shell.state.split.active().id, 1);
                })
                .expect("desktop shell")
        });
    }

    #[test]
    fn all_docs_stays_visible_when_a_deep_sidebar_scroll_loses_rows() {
        use super::DesktopShellView;
        use crate::{DesktopAppState, register_desktop_fonts, sidebar::SidebarSection};
        use affine_store::directory::DocMode;
        use ui::{
            Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, prelude::*,
            px, size,
        };
        use ui_tokens::ThemeMode;

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-01");
        let folder = state.create_folder("Scale", None);
        for i in 0..1_000 {
            let doc = state.store.create_doc(
                format!("Scale Doc {i:04}"),
                DocMode::Page,
                None,
                1_764_400_000 + i,
            );
            state.store.move_doc_to_folder(&doc, Some(&folder));
        }
        let platform = HeadlessPlatform::new(900, 720, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(900.0), px(720.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .unwrap()
        });
        let window = platform.windows().into_iter().next().unwrap();

        for switch_workspace in [false, true] {
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        view.state
                            .sidebar
                            .expanded_sections
                            .insert(SidebarSection::Folders);
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        let max_scroll = view.sidebar_rows.max_scroll();
                        assert!(max_scroll > 10_000.0);
                        view.state.sidebar.scroll_y = max_scroll;
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |view, _, cx| {
                        assert!(view.state.sidebar.scroll_y > 10_000.0);
                        if switch_workspace {
                            view.state.switch_workspace(1);
                            assert_eq!(view.state.sidebar.scroll_y, 0.0);
                        } else {
                            view.state.sidebar.toggle_section(SidebarSection::Folders);
                        }
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |view, window, _| {
                        let row = &window.frame_snapshot().elements["desktop.sidebar.all_docs"];
                        let bounds = row.bounds;
                        let clip = row.content_mask;
                        assert!(
                            bounds.height > 0.0
                                && bounds.y >= clip.y - 0.5
                                && bounds.y + bounds.height <= clip.y + clip.height + 0.5,
                            "All Docs bounds {bounds:?} must fit the tree viewport {clip:?}"
                        );
                        assert!(view.state.sidebar.scroll_y <= view.sidebar_rows.max_scroll());
                    })
                    .unwrap();
            });
        }
    }
}

#[cfg(test)]
mod dismiss_tests;
#[cfg(test)]
mod interaction_tests;
