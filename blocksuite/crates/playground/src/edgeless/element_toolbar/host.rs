use ui::{AnyElement, Context, Pixels, Size, Window};

use crate::{
    PlaygroundView,
    block_flow::{FlowRect, FormFactor},
    edgeless::{
        EdgelessDocOpenMode, EdgelessElementAction, EdgelessElementToolbarHost, ElementSubMenu,
    },
    theme::Palette,
};

impl EdgelessElementToolbarHost for PlaygroundView {
    fn edgeless_element_action(
        &mut self,
        action: EdgelessElementAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            EdgelessElementAction::MediaToggleView => {
                self.dismiss_edgeless_element_popovers();
            }
            EdgelessElementAction::ScrollMoreMenu(offset) => {
                self.edgeless_more_menu_scroll = offset;
                cx.notify();
                return;
            }
            EdgelessElementAction::ToggleSubMenu(_) => self.edgeless_more_menu_scroll = 0.0,
            _ => {}
        }
        if !matches!(action, EdgelessElementAction::MediaCaption) && self.caption_editor.is_some() {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::CommitPreedit,
                Some(window),
                Some(cx),
            );
        }
        if matches!(
            action,
            EdgelessElementAction::Rename
                | EdgelessElementAction::AddConnectorLabel
                | EdgelessElementAction::AddText
        ) {
            if let Some(id) = self
                .edgeless
                .authoring
                .single_selected()
                .map(|s| s.id.clone())
            {
                self.edgeless_element_color_picker = None;
                self.edgeless.authoring.open_sub_menu = None;
                self.edgeless_begin_inline_edit(&id, window, cx);
            }
            return;
        }
        if let EdgelessElementAction::OpenLinkedDoc(mode) = action {
            self.open_edgeless_linked_doc(mode, window, cx);
            return;
        }
        if let EdgelessElementAction::HostAction(id) = action {
            self.dismiss_edgeless_element_popovers();
            self.dispatch_edgeless_host_action(id, cx);
            return;
        }
        if let EdgelessElementAction::SurfaceCardAction {
            block_id,
            flavour,
            action_id,
        } = action
        {
            self.dismiss_edgeless_element_popovers();
            self.dispatch_surface_card_action_deferred(&block_id, &flavour, &action_id, window, cx);
            return;
        }
        if matches!(action, EdgelessElementAction::CopyAsImage) {
            self.edgeless_copy_as_image(window, cx);
            return;
        }
        if matches!(action, EdgelessElementAction::MediaOpenLink) {
            self.apply_edgeless_media_action(&action, Some(window), cx);
            return;
        }
        if matches!(
            action,
            EdgelessElementAction::MediaCaption | EdgelessElementAction::MediaEditDescription
        ) {
            if !self.is_edgeless_write_readonly() {
                self.apply_edgeless_media_action(&action, Some(window), cx);
            }
            return;
        }
        self.apply_edgeless_element_action(action, cx);
    }
}

impl PlaygroundView {
    pub(crate) fn reset_canvas_tool_panels(&mut self) {
        self.reset_presentation();
        self.dismiss_edgeless_element_popovers();
        self.edgeless.authoring.element_panel_anchor = None;
        self.edgeless.authoring.shape_picker_open = false;
        self.edgeless_shape_picker_presence = None;
        self.edgeless.authoring.link_picker = None;
    }

    /// Let a host anchored panel suppress the floating Edgeless element selection toolbar
    /// until the panel closes. Returns whether the suppression state changed.
    pub fn set_host_edgeless_toolbar_suppressed(&mut self, suppressed: bool) -> bool {
        if self.host_edgeless_toolbar_suppressed == suppressed {
            return false;
        }
        self.host_edgeless_toolbar_suppressed = suppressed;
        if suppressed {
            self.dismiss_edgeless_element_popovers();
            self.edgeless.authoring.toolbar_hitboxes.clear();
        }
        true
    }

    /// Returns `(canvas_rect_in_window, selection_anchor_in_window, bottom_bar_top_in_window)`
    /// for the active Edgeless selection, or `None` when not in Edgeless mode, no element is
    /// selected, or the canvas has zero visible area.
    pub fn edgeless_selection_panel_bounds(
        &self,
        window: &ui::Window,
    ) -> Option<(ui::Bounds<ui::Pixels>, ui::Bounds<ui::Pixels>, Option<f32>)> {
        if self.mode != crate::PlaygroundMode::Edgeless {
            return None;
        }
        let (origin, canvas_size) = self.canvas_rect(window);
        let viewport_width = f32::from(canvas_size.width);
        let viewport_height = f32::from(canvas_size.height);
        if viewport_width <= 0.0 || viewport_height <= 0.0 {
            return None;
        }
        let sel_box = self
            .edgeless
            .authoring
            .pinned_region
            .map(|pinned| pinned.world_rect())
            .or_else(|| self.edgeless.authoring.selection_world_aabb())?;
        let tl = self
            .edgeless
            .camera
            .world_to_screen(ui::point(ui::px(sel_box.x), ui::px(sel_box.y)), origin);
        let br = self.edgeless.camera.world_to_screen(
            ui::point(ui::px(sel_box.right()), ui::px(sel_box.bottom())),
            origin,
        );
        let anchor = ui::Bounds::new(
            tl,
            ui::size(
                (br.x - tl.x).max(ui::px(2.0)),
                (br.y - tl.y).max(ui::px(2.0)),
            ),
        );
        let bars = super::edgeless_bottom_bar_bounds_with_extra_quick(
            viewport_width,
            viewport_height,
            !self.edgeless_readonly,
            self.form_factor.is_touch_form_factor(),
            window.layout_direction(),
            window.insets().safe_area,
            self.active_edgeless_region_tools().len(),
        );
        let bottom_bar_top = bars
            .into_iter()
            .flatten()
            .map(|bar| f32::from(origin.y) + bar.y)
            .reduce(f32::min);
        Some((ui::Bounds::new(origin, canvas_size), anchor, bottom_bar_top))
    }

    pub(in crate::edgeless) fn render_element_toolbar(
        &mut self,
        viewport: Size<Pixels>,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, Vec<FlowRect>)> {
        self.sync_element_panel(viewport);
        if self.edgeless_readonly
            || self.host_edgeless_toolbar_suppressed
            || self.edgeless.authoring.pinned_region.is_some()
            || self.is_region_drag_active()
            || self.edgeless.drag_pan_anchor.is_some()
            || self.overlays.card_alias_prompt().is_some()
        {
            return None;
        }
        let snapshot = self.snapshot.as_ref()?;
        let viewport_width = f32::from(viewport.width);
        let viewport_height = f32::from(viewport.height);
        let is_touch = self.form_factor.is_touch_form_factor();
        let [creation_bar, zoom_bar] = super::edgeless_bottom_bar_bounds_with_extra_quick(
            viewport_width,
            viewport_height,
            !self.edgeless_readonly,
            is_touch,
            window.layout_direction(),
            window.insets().safe_area,
            self.active_edgeless_region_tools().len(),
        );
        let base_bottom = if is_touch {
            let ime_top = (viewport_height - self.canvas_ime_bottom(window)).max(0.0);
            let host_bottom_top = (viewport_height - self.ime_insets.host_bottom_inset).max(0.0);
            viewport_height.min(ime_top).min(host_bottom_top)
        } else {
            viewport_height
        };
        let bottom_bounds = (base_bottom, creation_bar, zoom_bar);
        let host_actions = if self.form_factor == FormFactor::Phone && self.hide_chrome {
            &[][..]
        } else {
            &self.host_actions.actions.edgeless_selection
        };
        let more_doc_actions = self.edgeless_more_doc_actions(snapshot, window);
        let can_reload_attachment = self.edgeless.authoring.open_sub_menu
            == Some(ElementSubMenu::More)
            && self
                .edgeless
                .authoring
                .single_selected()
                .is_some_and(|item| self.can_reload_attachment(&item.id));
        super::build_edgeless_element_toolbar(
            snapshot,
            &self.edgeless.authoring,
            self.edgeless.camera,
            viewport_width,
            viewport_height,
            bottom_bounds,
            is_touch,
            self.edgeless_element_color_picker(),
            palette,
            self.theme,
            |source_id| self.can_download_blob(source_id),
            self.can_pick_attachments(),
            can_reload_attachment,
            more_doc_actions,
            host_actions,
            self.locale,
            window,
            cx,
        )
    }

    fn open_edgeless_linked_doc(
        &mut self,
        mode: EdgelessDocOpenMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::overlays::{ReferenceOpenMode, open_doc_request_from_json_params};
        use EdgelessDocOpenMode::{ActiveView, CenterPeek, NewTab, SplitView};

        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };
        let Some((page_id, params)) = self.edgeless_linked_doc_target(snapshot) else {
            return;
        };
        let caps = self.edgeless_more_doc_actions(snapshot, window);
        let open_mode = match mode {
            ActiveView if !caps.same_doc => ReferenceOpenMode::ActiveView,
            SplitView if caps.split_view => ReferenceOpenMode::SplitView,
            NewTab if caps.new_tab => ReferenceOpenMode::NewTab,
            CenterPeek if caps.center_peek => ReferenceOpenMode::CenterPeek,
            _ => return,
        };
        let request = open_doc_request_from_json_params(page_id.into(), open_mode, params);
        self.dismiss_edgeless_element_popovers();
        self.dispatch_open_doc_request(request, window, cx);
        cx.notify();
    }

    fn sync_element_panel(&mut self, viewport: ui::Size<ui::Pixels>) {
        let state = &self.edgeless.authoring;
        if state.open_sub_menu.is_none() && self.edgeless_element_color_picker.is_none() {
            self.edgeless.authoring.element_panel_anchor = None;
            return;
        }
        if state
            .element_panel_anchor
            .as_ref()
            .is_none_or(|(camera, selection)| {
                *camera != self.edgeless.camera || *selection != state.selection
            })
            || self.edgeless.drag_pan_anchor.is_some()
            || state.gesture.is_some()
            || state.inline_edit.is_some()
            || state.selection_world_aabb().is_none_or(|bounds| {
                !bounds.intersects(self.edgeless.camera.visible_world_bounds(viewport))
            })
        {
            self.dismiss_edgeless_element_popovers();
            self.edgeless.authoring.element_panel_anchor = None;
        }
    }
}
