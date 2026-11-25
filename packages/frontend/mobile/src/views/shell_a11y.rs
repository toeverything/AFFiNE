//! Accessibility action dispatch and paint-time tree publication for `MobileShellView`.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityTree,
    PlatformAccessibility,
};
use ui::{Context, IntoElement, Styled, Window, WindowInsets, canvas, px};

use crate::{
    a11y::{
        DATABASE_PREFIX, DatabaseViewport, InMemoryPlatformAccessibility, KEYBOARD_TOOLBAR_PREFIX,
        MobileA11yAction, SafeAreaMetrics, build_accessibility_tree_with_layout,
        build_frame_accessibility_tree, database_action, parse_explorer_star_id,
        perform_a11y_action_with_layout,
    },
    state::{
        DocMode, MobileAppState, MobileRoute, MobileSheet, SettingsGroupId, SettingsOthersLink,
        SettingsPromoLink,
    },
};

use super::{
    A11yBoundsMap, MobileShellView, apply_measured_bounds,
    settings::{MEMBERS_ROW_ID, SIGN_OUT_ROW_ID},
};

pub(super) fn default_a11y_sink() -> Arc<Mutex<dyn PlatformAccessibility + Send>> {
    Arc::new(Mutex::new(InMemoryPlatformAccessibility::new()))
}

pub(super) fn new_a11y_bounds() -> A11yBoundsMap {
    Rc::new(RefCell::new(HashMap::new()))
}

pub(super) fn initial_a11y_tree(state: &mut MobileAppState) -> AccessibilityTree {
    build_accessibility_tree_with_layout(state, 390.0, 844.0, SafeAreaMetrics::default())
}

fn insert_visible_settings_rows(
    tree: &mut AccessibilityTree,
    rows: Vec<AccessibilityNode>,
    measured: &HashMap<ui::SharedString, AccessibilityBounds>,
    focused_id: Option<&str>,
) {
    let Some(main) = tree.nodes.get_mut("app.main") else {
        return;
    };
    let mut visible = Vec::new();
    for mut node in rows {
        let Some(&bounds) = measured.get(node.id.as_str()) else {
            continue;
        };
        if bounds.width == 0.0 || bounds.height == 0.0 {
            continue;
        }
        node.bounds = bounds;
        node.focused = focused_id == Some(node.id.as_str());
        if node.focused {
            main.focused = false;
        }
        main.children.push(node.id.clone());
        visible.push(node);
    }
    tree.nodes
        .extend(visible.into_iter().map(|node| (node.id.clone(), node)));
}

fn is_settings_row(id: &str) -> bool {
    id.starts_with("mobile.settings.") && id != "mobile.settings.back_btn"
}

impl MobileShellView {
    pub fn published_a11y_tree(&self) -> &AccessibilityTree {
        &self.published_a11y_tree
    }

    pub(crate) fn publish_current_a11y_tree(&self) {
        if let Ok(mut sink) = self.a11y_sink.lock() {
            sink.publish_tree(&self.published_a11y_tree);
        }
    }

    pub(crate) fn republish_a11y_tree_with_contributed_semantics(&mut self) {
        self.sync_a11y_tree(
            self.last_viewport.0,
            self.last_viewport.1,
            self.last_safe_area,
        );
        {
            let measured = self.a11y_bounds.borrow();
            apply_measured_bounds(&mut self.published_a11y_tree, &measured);
        }
        self.merge_contributed_semantics();
        self.publish_current_a11y_tree();
    }

    pub(super) fn reset_a11y_bounds(&self) -> A11yBoundsMap {
        self.a11y_bounds.borrow_mut().clear();
        self.reset_contributed_semantics();
        self.a11y_bounds.clone()
    }

    pub(super) fn resolve_frame_metrics(
        &self,
        window: &Window,
    ) -> (f32, f32, WindowInsets, SafeAreaMetrics) {
        let vp = window.viewport_size();
        let viewport_w: f32 = vp.width.into();
        let viewport_h: f32 = vp.height.into();
        let raw_insets = self
            .insets_override
            .clone()
            .unwrap_or_else(|| window.insets());
        let safe_metrics = SafeAreaMetrics {
            left: raw_insets.safe_area.left.into(),
            top: raw_insets.safe_area.top.into(),
            right: raw_insets.safe_area.right.into(),
            bottom: raw_insets.safe_area.bottom.into(),
            keyboard: raw_insets.ime.bottom.into(),
        };
        (viewport_w, viewport_h, raw_insets, safe_metrics)
    }

    /// Build the semantic tree for the current frame. The host `PlatformAccessibility` sink
    /// publishes once at paint time after `apply_measured_bounds` fills layout rects.
    ///
    /// While the embedded editor shows a document with blocks in Page mode, the tree leaves the
    /// blocks to `measure_page_semantics`, which adds only the blocks that the editor paints.
    /// While no editor shows the document, the tree has no block node: the placeholder takes no
    /// input.
    pub(super) fn sync_a11y_tree(
        &mut self,
        viewport_w: f32,
        viewport_h: f32,
        safe_metrics: SafeAreaMetrics,
    ) {
        let defer_page_blocks = match &self.state.route {
            MobileRoute::Page(doc_id) => {
                self.page_editor.entity().is_none()
                    || self.state.page_view_mode(doc_id) == DocMode::Page
                        && self
                            .state
                            .doc_by_id(doc_id)
                            .is_some_and(|doc| !doc.blocks.is_empty())
            }
            _ => false,
        };
        self.published_a11y_tree = build_frame_accessibility_tree(
            &mut self.state,
            viewport_w,
            viewport_h,
            safe_metrics,
            defer_page_blocks,
        );
        self.last_viewport = (viewport_w, viewport_h);
        self.last_safe_area = safe_metrics;
    }

    pub(super) fn a11y_publish_canvas(
        &self,
        sync_bounds: A11yBoundsMap,
        settings_rows: Vec<AccessibilityNode>,
        cx: &Context<Self>,
    ) -> ui::AnyElement {
        let view_entity = cx.entity().clone();
        canvas(
            |_, _, _| (),
            move |_, (), window, cx| {
                let measured = sync_bounds.borrow();
                let _ = view_entity.update(cx, |this, cx| {
                    this.measure_page_semantics(&sync_bounds, window, cx);
                    apply_measured_bounds(&mut this.published_a11y_tree, &measured);
                    this.merge_contributed_semantics();
                    insert_visible_settings_rows(
                        &mut this.published_a11y_tree,
                        settings_rows,
                        &measured,
                        this.state.focused_a11y_id.as_deref(),
                    );
                    this.settings_a11y_scroll_pending = false;
                    this.publish_current_a11y_tree();
                });
            },
        )
        .absolute()
        .w(px(0.0))
        .h(px(0.0))
        .into_any_element()
    }

    pub fn perform_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if is_settings_row(node_id) {
            return self.perform_settings_row_a11y_action(node_id, action, cx);
        }
        if self.is_contributed_sheet_semantic_id(node_id) {
            return self.perform_contributed_sheet_a11y_action(node_id, action, None, cx);
        }
        if action == MobileA11yAction::Focus
            && (node_id.starts_with(DATABASE_PREFIX)
                || node_id.starts_with(KEYBOARD_TOOLBAR_PREFIX))
        {
            return self.focus_editor_a11y_control(node_id, cx);
        }
        if node_id.starts_with("mobile.home.")
            && self.state.route == MobileRoute::Home
            && self.state.active_sheet == MobileSheet::None
            && self.published_a11y_tree.nodes.contains_key(node_id)
        {
            if action == MobileA11yAction::Focus
                && (node_id.ends_with(".add") || node_id.ends_with(".toggle"))
            {
                self.state.focused_a11y_id = Some(node_id.to_string());
                cx.notify();
                return true;
            }
            if action == MobileA11yAction::Activate {
                if node_id == crate::home_model::HomeSection::Recent.id() {
                    self.toggle_home_section_action(crate::home_model::HomeSection::Recent);
                    cx.notify();
                    return true;
                }
                let model = crate::home_model::home_model(&mut self.state);
                let row_id = node_id.strip_suffix(".toggle").unwrap_or(node_id);
                if let Some(row) = model.rows.iter().find(|row| row.id == row_id) {
                    let now = self.now_ms(cx);
                    let changed = self.perform_home_row(row, row_id != node_id, now);
                    if changed {
                        cx.notify();
                    }
                    return changed;
                }
            }
        }
        let now_ms = self.now_ms(cx);
        if action == MobileA11yAction::Activate
            && (self.perform_export_a11y_action(node_id, cx)
                || self.perform_page_chrome_a11y_action(node_id, cx)
                || self.perform_collab_a11y_action(node_id, cx)
                || self.perform_context_a11y_action(node_id, cx)
                || self.perform_doc_info_a11y_action(node_id, cx)
                || self.perform_async_cloud_a11y_action(node_id, cx))
        {
            cx.notify();
            return true;
        }
        let route_activation = action == MobileA11yAction::Activate
            && self.state.active_sheet == MobileSheet::None
            && self.published_a11y_tree.nodes.contains_key(node_id);
        if route_activation {
            let changed = if let Some(row) = node_id.strip_prefix("mobile.explorer.card_menu.") {
                let Some(raw) = row.strip_prefix("mobile.explorer.doc.") else {
                    return false;
                };
                let Some((workspace, doc)) = crate::decode_scoped_doc_target(raw) else {
                    return false;
                };
                if workspace != self.state.active_workspace_id() {
                    return false;
                }
                self.state.open_explorer_doc_actions(doc, node_id, now_ms)
            } else if node_id == "mobile.tab.journals" {
                self.open_today_journal(now_ms)
            } else if let Some(date) = node_id
                .strip_prefix("mobile.page.journal_strip.day.")
                .or_else(|| node_id.strip_prefix("mobile.journals.day."))
            {
                self.pick_journal_day(date, now_ms)
            } else if matches!(
                node_id,
                "mobile.page.journal_strip.today_btn" | "mobile.journals.today_btn"
            ) {
                let today = self.state.today_date.clone();
                self.pick_journal_day(&today, now_ms)
            } else if node_id == "mobile.journals.open_btn" {
                let date = self.state.selected_journal_date.clone();
                self.pick_journal_day(&date, now_ms)
            } else if node_id == "mobile.journals.create_btn" {
                if self.state.route != MobileRoute::Journals
                    || self.state.active_workspace_read_only()
                {
                    return false;
                }
                let date = self.state.selected_journal_date.clone();
                !self.open_or_create_journal_action(&date, now_ms).is_empty()
            } else if node_id == crate::state::NEW_PAGE_ID {
                !self.create_doc_action(None, now_ms).is_empty()
            } else if let Some(doc_id) = node_id.strip_prefix("mobile.home.star.") {
                let ws_id = self.state.active_workspace_id().to_string();
                self.state.can_write_doc(&ws_id, doc_id)
                    && self.toggle_favorite_action(&ws_id, doc_id, now_ms)
            } else if let Some((ws_id, target)) = parse_explorer_star_id(node_id) {
                ws_id == self.state.active_workspace_id()
                    && self.toggle_favorite_target_action(ws_id, &target, now_ms)
            } else {
                return self.perform_other_a11y_action(node_id, action, now_ms, cx);
            };
            if changed {
                cx.notify();
            }
            return changed;
        }
        self.perform_other_a11y_action(node_id, action, now_ms, cx)
    }

    fn perform_settings_row_a11y_action(
        &mut self,
        id: &str,
        action: MobileA11yAction,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.state.route != MobileRoute::Settings
            || self.state.active_sheet_captures_input()
            || self.settings_a11y_scroll_pending
        {
            return false;
        }
        let Some(node) = self.published_a11y_tree.node(id) else {
            return false;
        };
        match action {
            MobileA11yAction::Focus => {
                self.state.focused_a11y_id = Some(id.to_string());
                cx.notify();
                true
            }
            MobileA11yAction::Activate
                if matches!(
                    node.role,
                    AccessibilityRole::Button | AccessibilityRole::Link
                ) =>
            {
                if let Some(link) = SettingsOthersLink::from_a11y_id(id) {
                    cx.open_url(link.url());
                    return true;
                }
                if let Some(link) = SettingsPromoLink::from_a11y_id(id) {
                    let Some(url) = link.url(self.state.cloud.registry.platform()) else {
                        return false;
                    };
                    cx.open_url(url);
                    return true;
                }
                match id {
                    MEMBERS_ROW_ID => {
                        self.open_members_action(Some(id), cx);
                        cx.notify();
                        true
                    }
                    SIGN_OUT_ROW_ID => self.activate_settings_sign_out(cx),
                    _ => SettingsGroupId::ALL
                        .into_iter()
                        .find(|group| {
                            id.strip_prefix("mobile.settings.row.") == Some(group.a11y_key())
                        })
                        .is_some_and(|group| self.activate_settings_group(group, cx)),
                }
            }
            _ => false,
        }
    }

    /// Dispatch by node ID when the shell owns the platform accessibility action.
    /// `None` leaves the action to the platform, even if the node ID is unknown to the shell.
    pub fn perform_platform_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        if is_settings_row(node_id) {
            return Some(self.perform_settings_row_a11y_action(node_id, action, cx));
        }
        if self.is_contributed_sheet_semantic_id(node_id) {
            return Some(self.perform_contributed_sheet_a11y_action(
                node_id,
                action,
                Some(window),
                cx,
            ));
        }
        if action == MobileA11yAction::Focus && node_id.starts_with(KEYBOARD_TOOLBAR_PREFIX) {
            return Some(self.focus_editor_a11y_control(node_id, cx));
        }
        if action == MobileA11yAction::Activate {
            return self.activate_editor_a11y_control(node_id, window, cx);
        }
        None
    }

    fn focus_editor_a11y_control(&mut self, node_id: &str, cx: &mut Context<Self>) -> bool {
        let Some(doc_id) = self.state.page_doc_id() else {
            return false;
        };
        let allowed = if node_id.starts_with(KEYBOARD_TOOLBAR_PREFIX) {
            crate::a11y::keyboard_toolbar_a11y_enabled(&self.state, doc_id)
        } else {
            self.state.active_sheet == MobileSheet::None
                && self.state.page_view_mode(doc_id) == DocMode::Page
        };
        if !allowed
            || self
                .page_editor()
                .is_none_or(|editor| editor.read(cx).active_page_id() != Some(doc_id))
            || !self.published_a11y_tree.nodes.contains_key(node_id)
        {
            return false;
        }
        self.state.focused_a11y_id = Some(node_id.to_owned());
        cx.notify();
        true
    }

    /// Activate a painted editor control, or return `None` for a control owned by the host.
    pub fn activate_editor_a11y_control(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        if node_id.starts_with(DATABASE_PREFIX) {
            return Some(
                self.activate_database_a11y_control(node_id, window, cx)
                    .unwrap_or(false),
            );
        }
        if node_id.starts_with(KEYBOARD_TOOLBAR_PREFIX) {
            return Some(
                self.activate_keyboard_toolbar_a11y_control(node_id, window, cx)
                    .unwrap_or(false),
            );
        }
        None
    }

    fn activate_keyboard_toolbar_a11y_control(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let doc_id = self.state.page_doc_id()?;
        let node = self.published_a11y_tree.node(node_id)?;
        if !crate::a11y::keyboard_toolbar_a11y_enabled(&self.state, doc_id)
            || node.state.disabled
            || node.state.hidden
        {
            return Some(false);
        }
        let suffix = node_id.strip_prefix(KEYBOARD_TOOLBAR_PREFIX)?;
        let editor = self.page_editor()?.clone();
        if editor.read(cx).active_page_id() != Some(doc_id) {
            return Some(false);
        }
        let handled = editor.update(cx, |view, cx| {
            view.activate_keyboard_toolbar_a11y(suffix, window, cx)
        });
        if handled {
            cx.notify();
        }
        Some(handled)
    }

    fn activate_database_a11y_control(
        &mut self,
        node_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        use playground::database::DatabaseHitKind;

        let doc_id = self.state.page_doc_id()?;
        let node = self.published_a11y_tree.node(node_id)?;
        if self.state.active_sheet != MobileSheet::None
            || self.state.page_view_mode(doc_id) != DocMode::Page
            || node.state.disabled
            || node.state.hidden
        {
            return Some(false);
        }
        let editor = self.page_editor()?.clone();
        let painted = super::page_immersive::painted_page(
            Some(&editor),
            doc_id,
            &self.a11y_bounds,
            window,
            cx,
        )?;
        let (block_id, action) =
            database_action(node_id, painted.editor_id, painted.editor.page_generation())?;
        if matches!(
            action,
            DatabaseHitKind::AddRow | DatabaseHitKind::CalendarNewRow { .. }
        ) && self.state.page_readonly(doc_id)
        {
            return Some(false);
        }
        let (layout, origin) = painted.layout_and_origin()?;
        let block = layout.block(block_id)?;
        let data = painted.editor.database_accessibility(block_id)?;
        let viewport = DatabaseViewport::new(
            painted.editor,
            block,
            origin,
            painted.clip_rect(),
            window.scale_factor(),
        );
        if !viewport.action_visible(data, &action) {
            return Some(false);
        }
        Some(editor.update(cx, |view, cx| {
            view.activate_database_accessibility(block_id, &action, window, cx)
        }))
    }

    fn perform_other_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        now_ms: f64,
        cx: &mut Context<Self>,
    ) -> bool {
        if action == MobileA11yAction::Activate
            && self.state.active_sheet == MobileSheet::ExplorerDocActions
            && node_id.starts_with("mobile.sheet.explorer_doc.")
        {
            let changed = self.perform_explorer_menu_action(node_id, now_ms);
            if changed {
                cx.notify();
            }
            return changed;
        }
        if action == MobileA11yAction::Activate
            && self.state.active_sheet == MobileSheet::ExplorerMenu
            && node_id.starts_with("mobile.sheet.explorer_menu.")
        {
            let changed = self.perform_docs_menu_action(node_id, now_ms);
            if changed {
                cx.notify();
            }
            return changed;
        }
        let doc_write = node_id.starts_with("mobile.sheet.doc_info.tag.")
            || matches!(
                node_id,
                "mobile.sheet.doc_action.default_mode" | "mobile.sheet.doc_action.trash"
            );
        if action == MobileA11yAction::Activate
            && doc_write
            && self.state.page_doc_id().is_none_or(|id| {
                !self
                    .state
                    .can_write_doc(self.state.active_workspace_id(), id)
            })
        {
            return false;
        }
        if action == MobileA11yAction::Activate
            && node_id == "mobile.sheet.doc_action.favorite"
            && self.state.page_doc_id().is_none_or(|id| {
                !self.state.can_favorite_target(
                    self.state.active_workspace_id(),
                    &affine_store::workspace_db::FavoriteRef::new(
                        affine_store::workspace_db::FavoriteKind::Doc,
                        id,
                    ),
                )
            })
        {
            return false;
        }
        if action == MobileA11yAction::Activate {
            let target = [
                "app.sheet.trash_confirm.",
                "app.sheet.delete_confirm.",
                "mobile.page.trash_restore_btn.",
            ]
            .iter()
            .find_map(|prefix| node_id.strip_prefix(prefix))
            .and_then(crate::decode_scoped_doc_target)
            .or_else(|| {
                if node_id == "mobile.sheet.journal_conflict.remove_mark" {
                    Some((
                        self.state.active_workspace_id(),
                        self.state.journal_conflict_target()?,
                    ))
                } else {
                    None
                }
            });
            if target.is_some_and(|(ws, doc)| !self.state.can_write_doc(ws, doc)) {
                return false;
            }
        }
        if let Some(handled) = self.perform_bridged_a11y_action(node_id, action, now_ms) {
            if handled {
                cx.notify();
            }
            return handled;
        }
        if action == MobileA11yAction::Activate
            && node_id == "mobile.sheet.sign_in.change_email_btn"
        {
            self.cancel_native_auth();
        }
        let (vp_w, vp_h) = self.last_viewport;
        let safe_area = self.last_safe_area;
        let handled = self.update_device_preferences(|state| {
            perform_a11y_action_with_layout(state, node_id, action, now_ms, vp_w, vp_h, safe_area)
        });
        #[cfg(not(target_family = "wasm"))]
        let handled = self.detach_inactive_workspace(now_ms) && handled;
        if handled {
            cx.notify();
        }
        handled
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        Locale, MobileDocBlock, register_mobile_fonts, seed_showcase_state, state::StoredPage,
        validate_accessibility_tree,
    };

    /// Stored content of a page with these paragraphs.
    fn stored(id: &str, paragraphs: &[&str]) -> StoredPage {
        let mut page = PageDocSession::new(id, 7).unwrap();
        page.add_block("page", BlockSpec::Page { title: id.into() }, None, None, 1)
            .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            1,
        )
        .unwrap();
        for block in paragraphs {
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "stored".into(),
            };
            page.add_block(*block, spec, Some("note"), None, 1).unwrap();
        }
        StoredPage {
            update: page.encode_update_v1().unwrap(),
            state_vector: page.encode_state_vector_v1().unwrap(),
            blocks: paragraphs
                .iter()
                .map(|block| MobileDocBlock::Paragraph {
                    id: (*block).into(),
                    text: "stored".into(),
                })
                .collect(),
        }
    }

    fn block_nodes(tree: &AccessibilityTree) -> Vec<&str> {
        assert!(validate_accessibility_tree(tree).is_empty());
        tree.nodes
            .keys()
            .filter(|id| id.starts_with("mobile.page.block."))
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn stored_page_publishes_block_nodes_only_once_its_editor_shows() {
        for (paragraphs, expected) in [
            (&["p"][..], "mobile.page.block.p"),
            (&[], "mobile.page.block.body"),
        ] {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-20");
            let ws = state.active_workspace_mut();
            ws.store_backed = true;
            let id = ws.docs()[0].id.clone();
            ws.remove_doc_crdt_update(&id);
            ws.doc_mut(&id).unwrap().blocks.clear();
            state.route = MobileRoute::Page(id.clone());

            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let opened = Rc::new(RefCell::new(None));
            let slot = opened.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                register_mobile_fonts(cx).unwrap();
                let window = cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                });
                *slot.borrow_mut() = Some(window.unwrap());
            });
            let window = opened.borrow_mut().take().unwrap();
            // The published tree, the tree without a frame, and whether an editor shows the page.
            let frame = || {
                for _ in 0..2 {
                    platform.windows()[0].request_frame();
                    platform.run_until_parked();
                }
                app.update(|cx| {
                    window.update(cx, |shell, _, _| {
                        let ((width, height), safe) = (shell.last_viewport, shell.last_safe_area);
                        let estimated = build_accessibility_tree_with_layout(
                            &mut shell.state,
                            width,
                            height,
                            safe,
                        );
                        let published = shell.published_a11y_tree().clone();
                        (published, estimated, shell.page_editor().is_some())
                    })
                })
                .unwrap()
            };

            let (published, estimated, has_editor) = frame();
            assert!(!has_editor);
            for tree in [&published, &estimated] {
                assert!(block_nodes(tree).is_empty());
                assert!(tree.nodes.contains_key("mobile.page.title"));
                assert!(tree.nodes.contains_key("mobile.page.back_btn"));
            }

            // Damaged stored content gets no editor, also when the shell still has old blocks.
            let set_content = |update: Option<Vec<u8>>, blocks: Vec<MobileDocBlock>| {
                app.update(|cx| {
                    window.update(cx, |shell, _, cx| {
                        let ws = shell.state.active_workspace_mut();
                        ws.doc_mut(&id).unwrap().blocks = blocks;
                        ws.remove_doc_crdt_update(&id);
                        if let Some(update) = update {
                            ws.set_doc_crdt_update(&id, update);
                        }
                        cx.notify();
                    })
                })
                .unwrap();
            };
            set_content(Some(vec![2]), stored(&id, &["old"]).blocks);
            let (published, _, has_editor) = frame();
            assert!(!has_editor);
            assert!(block_nodes(&published).is_empty());
            set_content(None, Vec::new());

            app.update(|cx| {
                window.update(cx, |shell, _, cx| {
                    let ws = shell.state.active_workspace_mut();
                    assert!(ws.show_stored_page(&id, stored(&id, paragraphs)));
                    cx.notify();
                })
            })
            .unwrap();
            let (published, estimated, has_editor) = frame();
            assert!(has_editor);
            assert_eq!(block_nodes(&published), [expected]);
            assert_eq!(block_nodes(&estimated), [expected]);
            assert!(published.nodes[expected].bounds.height > 0.0);
        }
    }
}
