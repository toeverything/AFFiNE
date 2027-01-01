//! Root `Render` implementation for `DesktopShellView`.

use ui::{
    Context, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, div, px,
};
use ui_kit::LogicalStyled;
use ui_tokens::FONT_SANS;

#[cfg(test)]
use super::shell_splice_tests;
use super::{
    APP_TABS_HEIGHT, DesktopModal, DesktopShellView, HEADER_HEIGHT, HeaderPosition,
    SPLIT_BREAKPOINT, interaction, page_header, pointer_capture, render_app_tabs,
    render_detail_header, render_header_overlay, render_split_dividers,
};
use crate::{
    DesktopFlexExt,
    editor_host::reference_modifiers,
    palette_for,
    pane_render::render_pane_content,
    quick_search::{QUICK_SEARCH_HEIGHT, render_quick_search_modal},
    settings_modal::{SettingsTabInputs, render_settings_modal},
};

impl Render for DesktopShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        shell_splice_tests::record_render();
        self.sync_root_layout_direction(window);
        self.settings_tab_inputs = None;
        self.contributions
            .confirm
            .owner_window
            .get_or_insert_with(|| window.window_handle().window_id());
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
            self.contributions.window_id = Some(window.window_handle().window_id());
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
        let direction = window.layout_direction();
        let mut panes_row = div().flex().w_full().h_full().items_stretch();
        let pane_origin_y = native_tabs_h + HEADER_HEIGHT;
        for idx in visible_panes.clone() {
            let (pane_origin_x, pane_w) = crate::split_view::pane_horizontal_span(
                vp_w,
                sidebar_w,
                workbench_w,
                &widths,
                idx,
                folded,
                direction,
            );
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
            self.reveal_pending_block(idx, cx);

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
                        .inset_e(px(0.0), direction)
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
                vp_w,
                sidebar_w,
                native_tabs_h,
                workbench_w,
                direction,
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

        let header_overlay = render_header_overlay(self, (vp_w, vp_h), direction, palette, cx);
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
            window.layout_direction(),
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
