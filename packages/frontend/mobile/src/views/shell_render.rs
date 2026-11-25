use ui::{
    Context, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, div, px,
};
use ui_kit::{LogicalStyled, SafeArea, SafeAreaEdges};
use ui_tokens::FONT_SANS;

use super::{
    MobileShellView, app_tabs, cloud_sheets, explorer, home_tree, journals, notices, page,
    palette_for, search, settings, sheet,
};
use crate::{
    locale_format,
    state::{DocMode, MobileRoute, MobileSheet},
};

impl Render for MobileShellView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let a11y_bounds = self.reset_a11y_bounds();
        self.sync_export_scope(window);
        let now_ms = self.now_ms(cx);
        #[cfg(not(target_family = "wasm"))]
        self.detach_inactive_workspace(now_ms);
        self.refresh_history_revert_context();
        window.set_touch_gestures_enabled(true);
        #[cfg(not(target_family = "wasm"))]
        {
            self.cancel_media_for_hidden_page();
            self.reconcile_contributed_media();
        }
        self.reconcile_native_auth();
        if self.public_view.is_some() {
            self.dismiss_active_editor_undo(now_ms, cx);
            return self.render_public_doc_screen(window, cx);
        }
        self.resume_invite_preview(cx);
        if self.notice_detail_mounted(now_ms) {
            // The detail dialog of a notification is modal: no gesture reaches what it covers.
            self.journal_swipe = journals::JournalSwipe::default();
            self.card_swipe = None;
            self.card_strokes.clear();
            self.sheet_gesture.strokes.clear();
            window.take_touch_gestures();
        } else {
            self.update_explorer_swipe(window, now_ms);
            self.update_journal_swipe(window);
            self.sheet_gesture.update(&mut self.state, window, now_ms);
        }
        // A closed `Doc Info` writes the value that its field holds, as a blurred field does.
        if self.state.active_sheet != MobileSheet::DocInfo {
            self.commit_doc_property_field(now_ms);
        }
        #[cfg(not(target_family = "wasm"))]
        self.scan_store_database_rows(cx);
        self.state.settle_animations(now_ms);
        self.step_notices(now_ms, window, cx);
        let created = self.page_editor.drain_events(&mut self.state, now_ms);
        #[cfg(not(target_family = "wasm"))]
        if !created.is_empty() {
            self.record_created_editor_docs(created, now_ms);
        }
        #[cfg(target_family = "wasm")]
        let _ = created;
        self.sync_discussion(cx);
        let _rendering_contributions = self.rendering_contributions();
        self.sync_contributions(cx);

        let locale = self.state.locale();
        let dir = locale_format::direction(locale);
        let palette = palette_for(self.state.resolved_theme());
        let (viewport_w, viewport_h, raw_insets, safe_metrics) = self.resolve_frame_metrics(window);
        let keyboard = safe_metrics.keyboard;
        self.state.sheet_safe_top = safe_metrics.top;
        let reauth_account = self.state.cloud.first_reauth_account().cloned();
        let banner_h = if reauth_account.is_some() {
            cloud_sheets::REAUTH_BANNER_H
        } else {
            0.0
        };
        let content_w = (viewport_w - safe_metrics.left - safe_metrics.right).max(44.0);
        let avail_h = (viewport_h - safe_metrics.top - safe_metrics.bottom - banner_h).max(160.0);
        let search_focused = self.search_focus.is_focused(window);

        let chrome = self.resolve_page_chrome(viewport_w, viewport_h);
        #[cfg(not(target_family = "wasm"))]
        self.show_connected_page();
        let editor_entity = match self.state.route.clone() {
            MobileRoute::Page(doc_id) => {
                let editor = self
                    .page_editor
                    .sync(&mut self.state, &doc_id, content_w, window, cx);
                self.sync_page_info_slot(editor.as_ref(), &doc_id, window, cx);
                #[cfg(not(target_family = "wasm"))]
                self.bind_native_media(cx);
                editor
            }
            _ => {
                self.dismiss_active_editor_undo(now_ms, cx);
                None
            }
        };
        self.sync_contributions_for_frame(cx);
        self.sync_contributed_focus(editor_entity.as_ref(), now_ms, window, cx);
        // A built-in overlay sheet over the page takes focus from the editor so its keyboard goes
        // down. Contributed overlays manage focus through `ContribFocusSync` so a child input
        // inside a contributed view keeps its own focus handle.
        if self.state.active_sheet != MobileSheet::None
            && self.state.active_sheet != MobileSheet::Contributed
            && (editor_entity.is_some() || self.state.active_sheet.takes_text())
            && !self.notice_detail_mounted(now_ms)
            && !self.search_focus.is_focused(window)
        {
            window.focus(&self.search_focus, cx);
        }
        // The editor always receives the real keyboard height and clips bottom occlusion to the
        // portion that actually overlaps its embedded canvas. A non-capturing bottom dock yields
        // immediately when the keyboard rises or the user begins editing; while a bottom dock
        // remains open, suppress the keyboard toolbar so both never compete for the bottom edge.
        let passive_dock_active = self.state.active_sheet == MobileSheet::Contributed
            && matches!(
                self.state.contrib_sheet_presentation,
                crate::contributions::ContributedPresentation::BottomDock {
                    captures_input: false
                }
            );
        let passive_dock_yielded =
            passive_dock_active && self.passive_dock_should_yield(keyboard, cx);
        if passive_dock_yielded {
            self.state.close_contributed_sheet(false, now_ms);
            self.sync_contributed_sheet(cx);
        }
        let sheet_snap = self.state.sheet_motion.snapshot_at(now_ms);
        let sheet_kind = if self.state.active_sheet != MobileSheet::None {
            self.state.active_sheet
        } else {
            self.state.closing_sheet.unwrap_or(MobileSheet::None)
        };
        let show_sheet = sheet_kind != MobileSheet::None
            && (self.state.active_sheet != MobileSheet::None || sheet_snap.is_open);
        let bottom_dock_open = show_sheet
            && sheet_kind == MobileSheet::Contributed
            && matches!(
                self.state.contrib_sheet_presentation,
                crate::contributions::ContributedPresentation::BottomDock { .. }
            );
        let suppress_keyboard_toolbar =
            bottom_dock_open || (passive_dock_active && !passive_dock_yielded);
        self.sync_editor_keyboard_toolbar(
            editor_entity.as_ref(),
            keyboard,
            content_w,
            suppress_keyboard_toolbar,
            window,
            cx,
        );
        let show_tabbar = self
            .state
            .shows_tabbar(viewport_w, viewport_h, keyboard > 0.0);
        let tab_h = if show_tabbar {
            crate::state::TAB_BAR_HEIGHT
        } else {
            0.0
        };
        let home_scope =
            (!self.contributions.header_actions.is_empty()).then(|| self.doc_scope(""));
        let mut editor_owns_bottom = false;
        let mut settings_a11y_rows = Vec::new();
        let body: ui::AnyElement = match self.state.route.clone() {
            MobileRoute::Home => home_tree::render_home(
                &mut self.state,
                &self.contributions.header_actions,
                home_scope.as_ref(),
                content_w,
                avail_h - tab_h,
                palette,
                dir,
                &a11y_bounds,
                cx,
            )
            .into_any_element(),
            MobileRoute::Explorer => explorer::render_explorer(
                &mut self.state,
                avail_h,
                palette,
                dir,
                locale,
                &a11y_bounds,
                cx,
            )
            .into_any_element(),
            MobileRoute::Journals => journals::render_journals(
                &self.state,
                content_w,
                avail_h,
                palette,
                dir,
                locale,
                &a11y_bounds,
                cx,
            )
            .into_any_element(),
            MobileRoute::Search => search::render_search(
                &mut self.state,
                &mut self.search_filter_cache,
                self.search_focus.clone(),
                search_focused,
                avail_h,
                palette,
                dir,
                locale,
                &a11y_bounds,
                window,
                cx,
            )
            .into_any_element(),
            MobileRoute::Settings => {
                let (view, rows) = settings::render_settings(
                    &mut self.state,
                    avail_h,
                    palette,
                    dir,
                    locale,
                    &a11y_bounds,
                    cx,
                );
                settings_a11y_rows = rows;
                view.into_any_element()
            }
            MobileRoute::Page(doc_id) => {
                editor_owns_bottom =
                    editor_entity.is_some() && self.state.page_view_mode(&doc_id) == DocMode::Page;
                let page_scope = (!self.contributions.header_actions.is_empty()
                    || !self.contributions.keyboard_toolbar_actions.is_empty())
                .then(|| self.doc_scope(&doc_id));
                page::render_page(
                    &mut self.state,
                    &doc_id,
                    &self.contributions.header_actions,
                    &self.contributions.keyboard_toolbar_actions,
                    &self.contributions.editor_actions,
                    &self.contributions.visible_edgeless_selection_actions,
                    page_scope.as_ref(),
                    keyboard.max(safe_metrics.bottom),
                    (content_w, avail_h),
                    chrome,
                    editor_entity,
                    palette,
                    dir,
                    locale,
                    &a11y_bounds,
                    cx,
                )
                .into_any_element()
            }
        };

        // The cards of this frame asked for the summaries that they lack.
        #[cfg(not(target_family = "wasm"))]
        self.show_preview_cards(cx);

        // Schedule the next animation frame automatically while any transition is mid-flight.
        if self.state.has_active_animation(now_ms) {
            window.request_animation_frame();
        }

        // A Page editor keeps its keyboard toolbar and its last lines above the bottom safe area
        // and the keyboard itself, so the shell leaves that edge to it. Padding it here as well
        // would lift the toolbar by the keyboard height a second time. When the tab bar or a
        // bottom dock occupies the bottom edge (or in Edgeless mode where the canvas places its
        // controls inside the bounds it gets), the shell keeps the bottom safe area padding.
        let safe = SafeArea::resolve_logical(
            &raw_insets,
            dir,
            SafeAreaEdges {
                bottom: show_tabbar || bottom_dock_open || !editor_owns_bottom,
                ..SafeAreaEdges::all()
            },
        );

        let mut root = div()
            .id("mobile.shell.root")
            .snapshot(ui::snap_id!("mobile.shell.root"), None)
            .track_focus(&self.search_focus)
            .on_key_down(cx.listener(Self::handle_text_key_down))
            .size_full()
            .relative()
            .pt(safe.top)
            .pb(safe.bottom)
            .ps(safe.inline_start, dir)
            .pe(safe.inline_end, dir)
            .flex()
            .flex_col()
            .bg(app_tabs::route_background(&self.state.route, palette))
            .text_color(palette.text_primary)
            .font_family(FONT_SANS)
            .overflow_hidden();
        root = if dir.is_rtl() {
            root.dir_rtl()
        } else {
            root.dir_ltr()
        };
        if let Some(info) = reauth_account {
            root = root.child(cloud_sheets::render_reauth_banner(
                &info.email,
                info.scope,
                palette,
                dir,
                locale,
                &a11y_bounds,
                cx,
            ));
        }
        root = root.child(
            div()
                .id("mobile.shell.body")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(body),
        );

        let active_sheet_el = show_sheet.then(|| {
            let contributed_title =
                (sheet_kind == MobileSheet::Contributed).then(|| self.contributed_sheet_title());
            let contributed_view = (sheet_kind == MobileSheet::Contributed)
                .then(|| self.contributed_sheet_view())
                .flatten();
            let contributed_presentation = self.state.contrib_sheet_presentation;
            let overlay_safe = SafeArea::resolve_logical(&raw_insets, dir, SafeAreaEdges::all());
            sheet::render_active_sheet(
                &mut self.state,
                sheet_kind,
                contributed_title,
                contributed_view,
                contributed_presentation,
                overlay_safe,
                viewport_h,
                (safe_metrics.bottom, keyboard),
                now_ms,
                sheet_snap.progress as f32,
                sheet_snap.accepts_input,
                (&self.search_focus, search_focused),
                &self.contrib_sheet_focus,
                palette,
                dir,
                locale,
                &a11y_bounds,
                window,
                cx,
            )
        });

        let tabbar = show_tabbar
            .then(|| app_tabs::render_bottom_tabbar(&self.state, palette, dir, &a11y_bounds, cx));
        if bottom_dock_open && let Some(dock) = active_sheet_el {
            root = root.child(dock).children(tabbar);
        } else {
            root = root.children(tabbar);
            if let Some(overlay) = active_sheet_el {
                root = root.child(overlay);
            }
        }

        root = root.child(self.render_notice_layers(
            (safe_metrics.top, safe_metrics.bottom),
            (
                notices::notice_bottom_chrome(
                    safe_metrics.bottom,
                    tab_h,
                    keyboard,
                    matches!(self.state.route, MobileRoute::Page(_))
                        && self.state.page_session.keyboard_toolbar_visible,
                ),
                keyboard,
            ),
            dir,
            now_ms,
            cx,
        ));
        self.sync_a11y_tree(viewport_w, viewport_h, safe_metrics);
        root.child(self.a11y_publish_canvas(a11y_bounds, settings_a11y_rows, cx))
            .into_any_element()
    }
}
