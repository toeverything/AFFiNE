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
        if matches!(action, EdgelessElementAction::CopyAsImage) {
            self.edgeless_copy_as_image(window, cx);
            return;
        }
        if matches!(
            action,
            EdgelessElementAction::MediaCaption
                | EdgelessElementAction::MediaOpenLink
                | EdgelessElementAction::MediaEditDescription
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

    pub(in crate::edgeless) fn render_element_toolbar(
        &mut self,
        viewport: Size<Pixels>,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, Vec<FlowRect>)> {
        self.sync_element_panel(viewport);
        if self.edgeless_readonly
            || self.edgeless.drag_pan_anchor.is_some()
            || self.overlays.card_alias_prompt().is_some()
        {
            return None;
        }
        let snapshot = self.snapshot.as_ref()?;
        let viewport_width = f32::from(viewport.width);
        let viewport_height = f32::from(viewport.height);
        let is_touch = self.form_factor.is_touch_form_factor();
        let [creation_bar, zoom_bar] = super::edgeless_bottom_bar_bounds(
            viewport_width,
            viewport_height,
            !self.edgeless_readonly,
            is_touch,
            window.layout_direction(),
            window.insets().safe_area,
        );
        let creation_top = creation_bar.map_or(viewport_height, |rect| rect.y);
        let bottom_bounds = if is_touch {
            let ime_top = (viewport_height - self.effective_ime_bottom(window)).max(0.0);
            let host_bottom_top = (viewport_height - self.ime_insets.host_bottom_inset).max(0.0);
            (creation_top.min(ime_top).min(host_bottom_top), zoom_bar)
        } else {
            (creation_top, zoom_bar)
        };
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
