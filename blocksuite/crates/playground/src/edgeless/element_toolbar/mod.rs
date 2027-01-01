//! PlaygroundView implementation of the Edgeless floating `Element Toolbar`:
//! single-undo-step property updates and common actions across selected Shape / Note /
//! Connector / Text / Frame items.

mod host;

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::read::{
    ColorValue, EndpointStyle, NoteDisplayMode, ShapeStyle, StrokeStyle, SurfaceElementKind,
};
use ui::Context;
use ui_kit::notification::{Notification, NotificationAction};
use y_octo::{Any, SessionValue};

use crate::PlaygroundView;

use super::{
    DragItemInitial, EdgelessElementAction, ElementColorSlot, ShapePreset, SpatialItemKind,
    build_edgeless_element_toolbar, edgeless_bottom_bar_bounds_with_extra_quick,
    element_toolbar_color::apply_color_to_element, parse_custom_hex_color,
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

fn is_non_write_element_action(action: &EdgelessElementAction) -> bool {
    matches!(
        action,
        EdgelessElementAction::Copy
            | EdgelessElementAction::CopyAsImage
            | EdgelessElementAction::CopyElementLink
            | EdgelessElementAction::CopyAsMarkdown
            | EdgelessElementAction::MediaOpenLink
            | EdgelessElementAction::MediaCopyLink
            | EdgelessElementAction::MediaDownload
            | EdgelessElementAction::MediaInfo
    )
}

impl PlaygroundView {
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
        if self.is_edgeless_write_readonly() && !is_non_write_element_action(&action) {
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
                        scale: i.scale,
                        flavour: None,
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

        let is_note_toggle = action == EdgelessElementAction::ToggleNoteDisplayMode;
        let note_toggled = is_note_toggle
            && selected
                .iter()
                .any(|(_, kind, _)| *kind == SpatialItemKind::Note);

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
                    (EdgelessElementAction::SetTextAlign(align), SpatialItemKind::Connector) => {
                        if let Some((sid, element)) = super::find_surface_element(&snapshot, id)
                            && let SurfaceElementKind::Connector(connector) = &element.kind
                            && !connector.text.is_empty()
                            && connector.label_style.text_align != *align
                        {
                            let mut style: y_octo::AHashMap<_, _> = element
                                .props
                                .get("labelStyle")
                                .and_then(serde_json::Value::as_object)
                                .into_iter()
                                .flatten()
                                .map(|(key, value)| {
                                    (key.clone(), super::paste_convert::json_to_any(value))
                                })
                                .collect();
                            style.insert("textAlign".into(), Any::String(align.as_str().into()));
                            page.set_surface_element_field(
                                sid,
                                id,
                                "labelStyle",
                                SessionValue::Any(Any::Object(Box::new(style))),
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
            if note_toggled {
                let (title_key, msg_key) =
                    if next_note_mode == NoteDisplayMode::EdgelessOnly.as_str() {
                        (
                            Key::EditorEdgelessNoteRemovedFromPageTitle,
                            Key::EditorEdgelessNoteRemovedFromPageMessage,
                        )
                    } else {
                        (
                            Key::EditorEdgelessNoteDisplayedInPageTitle,
                            Key::EditorEdgelessNoteDisplayedInPageMessage,
                        )
                    };
                let notification = Notification::success(title_key.t(self.locale))
                    .message(msg_key.t(self.locale))
                    .duration_ms(5_000.0)
                    .action(NotificationAction::new(
                        crate::NOTICE_ACTION_VIEW_IN_TOC,
                        Key::EditorEdgelessNoteViewInToc.t(self.locale),
                    ));
                let _ = self.emit_host_notice(notification, true, cx);
            }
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use blocksuite_editor::edgeless::EdgelessElementAction;
    use blocksuite_playground_doc::{
        read::{BlockContent, SurfaceElementKind, TextAlign},
        schema::{BlockSpec, ConnectorEndpointSpec, SurfaceElementSpec},
    };
    use ui::{AppContext, Application, HeadlessPlatform};

    use crate::PlaygroundView;

    #[test]
    fn connector_set_text_align_updates_label_style_preserving_other_fields() {
        let app =
            Application::with_platform(HeadlessPlatform::new(800, 600, 1.0)).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
        app.update(|cx| {
            let view = cx.new(PlaygroundView::new);
            view.update(cx, |v, cx| {
                let page = v.page_mut().unwrap();
                let root_id = page.read_page_snapshot().unwrap().root.unwrap().id;
                let snap = page.read_page_snapshot().unwrap();
                let surf_id = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|n| matches!(n.content, BlockContent::Surface { .. }))
                    .map(|n| n.id.clone())
                    .unwrap_or_else(|| {
                        page.add_block("surf-ta", BlockSpec::Surface, Some(&root_id), None, 1)
                            .unwrap();
                        "surf-ta".into()
                    });
                page.add_surface_element(
                    &surf_id,
                    "conn-ta",
                    "a0",
                    SurfaceElementSpec::Connector {
                        source: ConnectorEndpointSpec::point(0.0, 0.0),
                        target: ConnectorEndpointSpec::point(200.0, 0.0),
                        seed: 1,
                        mode: 1,
                        text: Some("Label".into()),
                        label_xywh: None,
                    },
                    2,
                )
                .unwrap();
                let mut preset_style = y_octo::AHashMap::default();
                preset_style.insert("fontFamily".into(), y_octo::Any::String("Serif".into()));
                preset_style.insert("color".into(), y_octo::Any::String("#ff00aa".into()));
                preset_style.insert("textAlign".into(), y_octo::Any::String("center".into()));
                page.set_surface_element_field(
                    &surf_id,
                    "conn-ta",
                    "labelStyle",
                    y_octo::SessionValue::Any(y_octo::Any::Object(Box::new(preset_style))),
                    3,
                )
                .unwrap();
                v.snapshot = v
                    .page()
                    .and_then(|p| p.read_page_snapshot().ok())
                    .map(Arc::new);
                v.edgeless.authoring.painted_items =
                    std::rc::Rc::from([blocksuite_editor::edgeless::SpatialItemInfo {
                        id: "conn-ta".into(),
                        kind: blocksuite_editor::edgeless::SpatialItemKind::Connector,
                        shape_type: None,
                        surface_id: Some(surf_id.clone()),
                        rect: blocksuite_editor::edgeless::WorldRect::new(0.0, 0.0, 200.0, 40.0),
                        rotate_deg: 0.0,
                        index: "a0".into(),
                        scale: 1.0,
                        stroke_width: 2.0,
                        polyline: vec![(0.0, 0.0), (200.0, 0.0)],
                        frame_children: Vec::new(),
                        group_children: Vec::new(),
                        parent_group_id: None,
                        title_pill_rect: None,
                        locked: false,
                        in_mindmap: false,
                        is_mindmap_container: false,
                    }]);
                v.edgeless.authoring.selection = BTreeSet::from(["conn-ta".to_string()]);
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetTextAlign(TextAlign::Right),
                    cx,
                );

                let snap = v.snapshot.as_deref().unwrap();
                let (_, el) = crate::edgeless::find_surface_element(snap, "conn-ta").unwrap();
                let SurfaceElementKind::Connector(conn) = &el.kind else {
                    panic!("expected connector");
                };
                assert_eq!(conn.label_style.text_align, TextAlign::Right);
                assert_eq!(el.props["labelStyle"]["fontFamily"], "Serif");
                assert_eq!(el.props["labelStyle"]["color"], "#ff00aa");
            });
        });
    }
}
