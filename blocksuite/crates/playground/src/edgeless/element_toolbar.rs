//! PlaygroundView implementation of the Edgeless floating `Element Toolbar`:
//! single-undo-step property updates and common actions across selected Shape / Note /
//! Connector / Text / Frame items.

use blocksuite_playground_doc::read::{
    ColorValue, EndpointStyle, NoteDisplayMode, ShapeStyle, StrokeStyle, SurfaceElementKind,
};
use ui::{AnyElement, Context, Pixels, Size, Window};
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundView,
    block_flow::{FlowRect, FormFactor},
    theme::Palette,
};

use super::{
    DragItemInitial, EdgelessDocOpenMode, EdgelessElementAction, EdgelessElementToolbarHost,
    ElementColorSlot, ShapePreset, SpatialItemKind, element_toolbar_color::apply_color_to_element,
    parse_custom_hex_color,
};

fn endpoint_style_wire(ep: EndpointStyle) -> &'static str {
    match ep {
        EndpointStyle::None => "None",
        EndpointStyle::Arrow => "Arrow",
        EndpointStyle::Triangle => "Triangle",
        EndpointStyle::Circle => "Circle",
        EndpointStyle::Diamond => "Diamond",
    }
}

fn stroke_style_wire(style: StrokeStyle) -> &'static str {
    match style {
        StrokeStyle::Solid => "solid",
        StrokeStyle::Dash => "dash",
        StrokeStyle::None => "none",
    }
}

fn shape_preset_wire(preset: ShapePreset) -> (&'static str, f64) {
    match preset {
        ShapePreset::Rect => ("rect", 0.0),
        ShapePreset::Ellipse => ("ellipse", 0.0),
        ShapePreset::Diamond => ("diamond", 0.0),
        ShapePreset::Triangle => ("triangle", 0.0),
        ShapePreset::RoundedRect => ("rect", 0.1),
    }
}

impl EdgelessElementToolbarHost for PlaygroundView {
    fn edgeless_element_action(
        &mut self,
        action: EdgelessElementAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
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
            self.dispatch_edgeless_host_action(id, window, cx);
            return;
        }
        if matches!(action, EdgelessElementAction::CopyAsImage) {
            self.edgeless_copy_as_image(window, cx);
            return;
        }
        if matches!(
            action,
            EdgelessElementAction::MediaCaption | EdgelessElementAction::MediaOpenLink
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

    pub(super) fn render_element_toolbar(
        &mut self,
        viewport: Size<Pixels>,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, Vec<FlowRect>)> {
        self.sync_element_panel(viewport);
        if self.edgeless_readonly
            || self.form_factor == FormFactor::Phone
            || self.edgeless.drag_pan_anchor.is_some()
        {
            return None;
        }
        let snapshot = self.snapshot.as_ref()?;
        let more_doc_actions = self.edgeless_more_doc_actions(snapshot, window);
        super::build_edgeless_element_toolbar(
            snapshot,
            &self.edgeless.authoring,
            self.edgeless.camera,
            f32::from(viewport.width),
            f32::from(viewport.height),
            self.edgeless_element_color_picker(),
            palette,
            self.theme,
            |source_id| self.can_download_blob(source_id),
            more_doc_actions,
            &self.host_actions.actions.edgeless_selection,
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

    /// Apply one floating `Element Toolbar` action across the current Edgeless selection
    /// in a single atomic, undoable `structural_edit` transaction, and remember the style
    /// properties it changed for new elements of the same kind in this session.
    pub fn apply_edgeless_element_action(
        &mut self,
        action: EdgelessElementAction,
        cx: &mut Context<Self>,
    ) {
        let before = self.snapshot.clone();
        self.run_edgeless_element_action(action, cx);
        self.record_edgeless_style_edit(before.as_deref());
    }

    fn run_edgeless_element_action(
        &mut self,
        action: EdgelessElementAction,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() {
            return;
        }
        if !matches!(action, EdgelessElementAction::MediaCaption) && self.caption_editor.is_some() {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::CommitPreedit,
                None,
                Some(cx),
            );
        }
        if matches!(
            action,
            EdgelessElementAction::ToggleColorPicker(_) | EdgelessElementAction::ToggleSubMenu(_)
        ) {
            self.edgeless.authoring.element_panel_anchor = Some((
                self.edgeless.camera,
                self.edgeless.authoring.selection.clone(),
            ));
        }
        match action {
            EdgelessElementAction::ToggleColorPicker(slot) => {
                let same = self
                    .edgeless_element_color_picker
                    .as_ref()
                    .is_some_and(|(s, sel)| {
                        *s == slot && *sel == self.edgeless.authoring.selection
                    });
                self.edgeless.authoring.open_sub_menu = None;
                self.edgeless.authoring.custom_color_editing = false;
                self.edgeless.authoring.custom_color_hex.clear();
                self.edgeless_element_color_picker = if same {
                    None
                } else {
                    Some((slot, self.edgeless.authoring.selection.clone()))
                };
                cx.notify();
                return;
            }
            EdgelessElementAction::ToggleSubMenu(menu) => {
                self.edgeless_element_color_picker = None;
                self.edgeless.authoring.custom_color_editing = false;
                self.edgeless.authoring.custom_color_hex.clear();
                self.edgeless.authoring.open_sub_menu =
                    if self.edgeless.authoring.open_sub_menu == Some(menu) {
                        None
                    } else {
                        Some(menu)
                    };
                cx.notify();
                return;
            }
            EdgelessElementAction::BeginCustomColorInput => {
                self.edgeless.authoring.custom_color_editing = true;
                cx.notify();
                return;
            }
            EdgelessElementAction::ApplyCustomColor(slot) => {
                if let Some(hex) = parse_custom_hex_color(&self.edgeless.authoring.custom_color_hex)
                {
                    self.edgeless.authoring.custom_color_editing = false;
                    self.edgeless.authoring.custom_color_hex.clear();
                    self.apply_edgeless_element_action(
                        EdgelessElementAction::SetColor {
                            slot,
                            color: ColorValue::Single(hex),
                        },
                        cx,
                    );
                }
                return;
            }
            EdgelessElementAction::ToggleLock => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_toggle_lock_selection(cx);
                return;
            }
            EdgelessElementAction::BringToFront => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_reorder_selection(true, cx);
                return;
            }
            EdgelessElementAction::BringForward => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_step_reorder_selection(true, cx);
                return;
            }
            EdgelessElementAction::SendBackward => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_step_reorder_selection(false, cx);
                return;
            }
            EdgelessElementAction::SendToBack => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_reorder_selection(false, cx);
                return;
            }
            EdgelessElementAction::WrapInFrame => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_wrap_selection_in_frame(cx);
                return;
            }
            EdgelessElementAction::ReleaseFromGroup => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_release_from_group(cx);
                return;
            }
            EdgelessElementAction::InsertGroupIntoPage => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_insert_group_into_page(cx);
                return;
            }
            EdgelessElementAction::DrawConnector => {
                self.dismiss_edgeless_element_popovers();
                self.set_edgeless_authoring_tool(super::EdgelessTool::Connector);
                cx.notify();
                return;
            }
            EdgelessElementAction::Copy => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_copy_selection(false, cx);
                return;
            }
            EdgelessElementAction::CopyAsImage => {
                self.dismiss_edgeless_element_popovers();
                return;
            }
            EdgelessElementAction::Group => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_group_selection(cx);
                return;
            }
            EdgelessElementAction::Ungroup => {
                self.dismiss_edgeless_element_popovers();
                if !self.edgeless_ungroup_selection(cx) {
                    self.edgeless_ungroup_frame(cx);
                }
                return;
            }
            EdgelessElementAction::Align(op) => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_align_selection(op, cx);
                return;
            }
            EdgelessElementAction::InsertFrameIntoPage => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_insert_frame_into_page(cx);
                return;
            }
            EdgelessElementAction::SliceNoteAt(idx) => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_slice_selected_note(idx, cx);
                return;
            }
            EdgelessElementAction::SetMindmapLayout(layout) => {
                self.edgeless.authoring.open_sub_menu = None;
                self.edgeless_set_mindmap_layout(layout, cx);
                return;
            }
            EdgelessElementAction::SetMindmapStyle(style) => {
                self.edgeless.authoring.open_sub_menu = None;
                self.edgeless_set_mindmap_style(style, cx);
                return;
            }
            EdgelessElementAction::ToggleMindmapCollapse => {
                self.edgeless.authoring.open_sub_menu = None;
                self.edgeless_toggle_mindmap_collapse(cx);
                return;
            }
            EdgelessElementAction::AddMindmapChild => {
                self.edgeless_add_mindmap_node(true, cx);
                return;
            }
            EdgelessElementAction::AddMindmapSibling => {
                self.edgeless_add_mindmap_node(false, cx);
                return;
            }
            EdgelessElementAction::Rename
            | EdgelessElementAction::AddConnectorLabel
            | EdgelessElementAction::AddText => {
                return;
            }
            EdgelessElementAction::Delete => {
                self.dismiss_edgeless_element_popovers();
                self.edgeless_delete_selection(cx);
                return;
            }
            EdgelessElementAction::Duplicate => {
                self.dismiss_edgeless_element_popovers();
                let initial: Vec<DragItemInitial> = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .filter(|i| self.edgeless.authoring.selection.contains(&i.id) && !i.locked)
                    .map(|i| DragItemInitial {
                        id: i.id.clone(),
                        kind: i.kind,
                        surface_id: i.surface_id.clone(),
                        rect: i.rect,
                        rotate_deg: i.rotate_deg,
                        points: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    })
                    .collect();
                if !initial.is_empty() {
                    self.edgeless_clone_items_by_delta(&initial, 24.0, 24.0, cx);
                }
                return;
            }
            _ => {
                if self.try_apply_extended_element_action(&action, cx) {
                    return;
                }
            }
        }

        if matches!(
            action,
            EdgelessElementAction::SetColor { .. }
                | EdgelessElementAction::SetFillColor(_)
                | EdgelessElementAction::SetStrokeColor(_)
                | EdgelessElementAction::SetTextColor(_)
        ) {
            self.edgeless_element_color_picker = None;
            self.edgeless.authoring.custom_color_editing = false;
        }
        if matches!(
            action,
            EdgelessElementAction::SetConnectorFrontEndpoint(_)
                | EdgelessElementAction::SetConnectorRearEndpoint(_)
                | EdgelessElementAction::FlipConnectorDirection
                | EdgelessElementAction::SetStrokeWidth(_)
                | EdgelessElementAction::SetShapeType(_)
                | EdgelessElementAction::SetRoughStyle(_)
                | EdgelessElementAction::SetConnectorMode(_)
                | EdgelessElementAction::SetTextAlign(_)
        ) && self.edgeless.authoring.open_sub_menu.take().is_some()
        {
            cx.notify();
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let selected: Vec<(String, SpatialItemKind, Option<String>)> = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|i| self.edgeless.authoring.selection.contains(&i.id) && !i.locked)
            .map(|i| (i.id.clone(), i.kind, i.surface_id.clone()))
            .collect();
        if selected.is_empty() {
            return;
        }
        let summary = super::summarize_element_toolbar(
            &snapshot,
            &self.edgeless.authoring,
            self.theme,
            &self.theme.palette(),
            |source_id| self.can_download_blob(source_id),
        );
        let next_scribbled = !summary.as_ref().is_some_and(|s| s.scribbled);
        let next_note_mode = if summary.as_ref().is_some_and(|s| s.note_in_page) {
            NoteDisplayMode::EdgelessOnly.as_str()
        } else {
            NoteDisplayMode::Both.as_str()
        };

        // Read flipped endpoints and auto-contrast shape IDs before the edit.
        let flipped_connectors = self.precompute_flipped_connectors(&snapshot, &action);
        let auto_shape_text_ids = self.precompute_auto_shape_text_ids(&snapshot, &action);
        let mixed_highlighter_and_standard = selected
            .iter()
            .any(|(_, k, _)| *k == SpatialItemKind::Highlighter)
            && selected.iter().any(|(_, k, _)| {
                matches!(
                    k,
                    SpatialItemKind::Brush | SpatialItemKind::Shape | SpatialItemKind::Connector
                )
            });

        let now_ms = self.now_ms(cx) as u64;
        let Ok(page) = self.page_mut() else {
            return;
        };
        let commit_res = page.structural_edit(now_ms, move |page| {
            for (id, kind, surface_id) in &selected {
                match (&action, kind) {
                    (EdgelessElementAction::SetColor { slot, color }, _) => {
                        apply_color_to_element(
                            page,
                            &snapshot,
                            id,
                            *kind,
                            surface_id.as_deref(),
                            *slot,
                            color,
                            false,
                            auto_shape_text_ids.contains(id),
                            now_ms,
                        )?;
                    }
                    (EdgelessElementAction::SetFillColor(token), _) => {
                        apply_color_to_element(
                            page,
                            &snapshot,
                            id,
                            *kind,
                            surface_id.as_deref(),
                            ElementColorSlot::Fill,
                            &ColorValue::Single(token.clone()),
                            true,
                            auto_shape_text_ids.contains(id),
                            now_ms,
                        )?;
                    }
                    (EdgelessElementAction::SetStrokeColor(token), _) => {
                        apply_color_to_element(
                            page,
                            &snapshot,
                            id,
                            *kind,
                            surface_id.as_deref(),
                            ElementColorSlot::Stroke,
                            &ColorValue::Single(token.clone()),
                            false,
                            false,
                            now_ms,
                        )?;
                    }
                    (EdgelessElementAction::SetTextColor(token), _) => {
                        apply_color_to_element(
                            page,
                            &snapshot,
                            id,
                            *kind,
                            surface_id.as_deref(),
                            ElementColorSlot::Text,
                            &ColorValue::Single(token.clone()),
                            false,
                            false,
                            now_ms,
                        )?;
                    }
                    (
                        EdgelessElementAction::SetStrokeStyle(style),
                        SpatialItemKind::Shape | SpatialItemKind::Connector,
                    ) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "strokeStyle",
                                SessionValue::Any(Any::String(stroke_style_wire(*style).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (
                        EdgelessElementAction::SetStrokeWidth(width),
                        SpatialItemKind::Shape | SpatialItemKind::Connector,
                    ) => {
                        if !mixed_highlighter_and_standard && let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "strokeWidth",
                                SessionValue::Any(Any::Float64((*width).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (
                        EdgelessElementAction::SetStrokeWidth(width),
                        SpatialItemKind::Brush | SpatialItemKind::Highlighter,
                    ) => {
                        if !mixed_highlighter_and_standard && let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "lineWidth",
                                SessionValue::Any(Any::Float64((*width).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (
                        EdgelessElementAction::SetRoughStyle(_)
                        | EdgelessElementAction::ToggleRoughStyle,
                        SpatialItemKind::Shape | SpatialItemKind::Connector,
                    ) => {
                        let desired = match &action {
                            EdgelessElementAction::SetRoughStyle(scribbled) => *scribbled,
                            _ => next_scribbled,
                        };
                        let Some((sid, element)) = super::find_surface_element(&snapshot, id)
                        else {
                            continue;
                        };
                        let (field, value) = match &element.kind {
                            SurfaceElementKind::Shape(shape)
                                if (shape.shape_style == ShapeStyle::Scribbled) != desired =>
                            {
                                let style = if desired { "Scribbled" } else { "General" };
                                ("shapeStyle", Any::String(style.into()))
                            }
                            SurfaceElementKind::Connector(connector)
                                if connector.rough != desired =>
                            {
                                ("rough", if desired { Any::True } else { Any::False })
                            }
                            _ => continue,
                        };
                        page.set_surface_element_field(
                            sid,
                            id,
                            field,
                            SessionValue::Any(value),
                            now_ms,
                        )?;
                    }
                    (EdgelessElementAction::SetShapeType(preset), SpatialItemKind::Shape) => {
                        if let Some(sid) = surface_id {
                            let (shape_type, radius) = shape_preset_wire(*preset);
                            page.set_surface_element_field(
                                sid,
                                id,
                                "shapeType",
                                SessionValue::Any(Any::String(shape_type.into())),
                                now_ms,
                            )?;
                            page.set_surface_element_field(
                                sid,
                                id,
                                "radius",
                                SessionValue::Any(Any::Float64(radius.into())),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::ToggleNoteDisplayMode, SpatialItemKind::Note) => {
                        page.set_block_prop(
                            id,
                            "prop:displayMode",
                            SessionValue::Any(Any::String(next_note_mode.into())),
                            now_ms,
                        )?;
                    }
                    (
                        EdgelessElementAction::SetTextAlign(align),
                        SpatialItemKind::Shape | SpatialItemKind::SurfaceText,
                    ) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "textAlign",
                                SessionValue::Any(Any::String(align.as_str().into())),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::SetTextAlign(align), SpatialItemKind::EdgelessText) => {
                        page.set_block_prop(
                            id,
                            "prop:textAlign",
                            SessionValue::Any(Any::String(align.as_str().into())),
                            now_ms,
                        )?;
                    }
                    (EdgelessElementAction::SetConnectorMode(mode), SpatialItemKind::Connector) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "mode",
                                SessionValue::Any(Any::Float64((*mode as i32 as f64).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (
                        EdgelessElementAction::SetConnectorFrontEndpoint(ep),
                        SpatialItemKind::Connector,
                    ) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "frontEndpointStyle",
                                SessionValue::Any(Any::String(endpoint_style_wire(*ep).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (
                        EdgelessElementAction::SetConnectorRearEndpoint(ep),
                        SpatialItemKind::Connector,
                    ) => {
                        if let Some(sid) = surface_id {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "rearEndpointStyle",
                                SessionValue::Any(Any::String(endpoint_style_wire(*ep).into())),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::FlipConnectorDirection, SpatialItemKind::Connector) => {
                        if let Some(sid) = surface_id
                            && let Some((_, new_src, new_dst)) =
                                flipped_connectors.iter().find(|(cid, _, _)| cid == id)
                        {
                            page.set_surface_element_field(
                                sid,
                                id,
                                "source",
                                SessionValue::Any(new_src.clone()),
                                now_ms,
                            )?;
                            page.set_surface_element_field(
                                sid,
                                id,
                                "target",
                                SessionValue::Any(new_dst.clone()),
                                now_ms,
                            )?;
                        }
                    }
                    (EdgelessElementAction::SetNoteShadow(shadow), SpatialItemKind::Note) => {
                        page.set_note_edgeless_prop(
                            id,
                            &["style", "shadowType"],
                            SessionValue::Any(Any::String(shadow.clone())),
                            now_ms,
                        )?;
                    }
                    _ => {}
                }
            }
            Ok(())
        });
        if let Ok(Some(commit)) = commit_res {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    /// Currently open Edgeless element toolbar color picker slot, if any.
    pub fn edgeless_element_color_picker(&self) -> Option<ElementColorSlot> {
        self.edgeless_element_color_picker
            .as_ref()
            .filter(|(_, sel)| *sel == self.edgeless.authoring.selection)
            .map(|(slot, _)| *slot)
    }
}
