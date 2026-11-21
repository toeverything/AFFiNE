//! Edgeless keyboard dispatch for label editing, spatial blocks, and canvas shortcuts.

use blocksuite_playground_doc::read::{BlockContent, ConnectorMode, NoteDisplayMode};
use ui::{Context, KeyDownEvent, Window, px, size};

use crate::PlaygroundView;

use super::{
    EdgelessLabelEditor, EdgelessTool, LabelTarget, SpatialItemKind, find_block,
    label_format_shortcut,
};

impl PlaygroundView {
    /// Handle keyboard events in Edgeless mode. Returns `true` if consumed.
    pub(crate) fn edgeless_key_down(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.overlays.linked_doc_title_prompt().is_some()
            || self.overlays.card_alias_prompt().is_some()
        {
            return self.overlay_key_down(e, window, cx);
        }
        if self.edgeless.authoring.link_picker.is_some() {
            return self.edgeless_link_picker_key_down(e, window, cx);
        }
        let m = e.keystroke.modifiers;
        let cmd = m.secondary(cx);
        let key = e.keystroke.key.as_str();

        if self.edgeless.authoring.tool == EdgelessTool::Present {
            if matches!(key, "tab" | "enter") {
                return false;
            }
            if !cmd && !m.alt && !m.control && !m.shift {
                self.presentation_key_down(key, cx);
            }
            return true;
        }

        // Custom `#RRGGBB` input inside the element toolbar color picker.
        if self.edgeless.authoring.custom_color_editing
            && self.edgeless_element_color_picker.is_some()
        {
            return self.handle_edgeless_custom_color_key_down(e, key, cx);
        }

        if self
            .edgeless
            .authoring
            .label_editor()
            .is_some_and(|editor| editor.has_link_field())
        {
            return false;
        }

        if cmd
            && !m.alt
            && let Some(action) = label_format_shortcut(key, m.shift)
            && self.edgeless_format_label(action, window, cx)
        {
            return true;
        }

        // 1. Active inline label editor (Shape / Connector / SurfaceText / Frame title).
        if let Some(ed) = self.edgeless.authoring.label_editor_mut() {
            if ed.composing() || e.prefer_character_input {
                return false;
            }
            let word_mod = m.alt || (m.control && !m.platform);
            match key {
                "tab" if matches!(ed.target, LabelTarget::Shape { .. }) && !ed.input.multiline => {
                    self.edgeless_commit_inline_edit(window, cx);
                    return true;
                }
                "enter" if !ed.input.multiline || cmd => {
                    self.edgeless_commit_inline_edit(window, cx);
                    return true;
                }
                "enter" => {
                    self.edgeless_label_edit(window, cx, |ed| ed.replace(None, "\n"));
                    return true;
                }
                "backspace" if word_mod => {
                    self.edgeless_label_edit(window, cx, |ed| ed.delete_word(false));
                    return true;
                }
                "backspace" => {
                    self.edgeless_label_edit(window, cx, EdgelessLabelEditor::delete_backward);
                    return true;
                }
                "delete" if word_mod => {
                    self.edgeless_label_edit(window, cx, |ed| ed.delete_word(true));
                    return true;
                }
                "delete" => {
                    self.edgeless_label_edit(window, cx, EdgelessLabelEditor::delete_forward);
                    return true;
                }
                "left" if m.platform => {
                    ed.move_to_line_edge(false, m.shift);
                    self.edgeless_update_label_anchors();
                    window.notify_text_input_changed(&self.editor_focus);
                    cx.notify();
                    return true;
                }
                "right" if m.platform => {
                    ed.move_to_line_edge(true, m.shift);
                    self.edgeless_update_label_anchors();
                    window.notify_text_input_changed(&self.editor_focus);
                    cx.notify();
                    return true;
                }
                "left" if word_mod => {
                    ed.move_word(true, m.shift);
                    self.edgeless_update_label_anchors();
                    window.notify_text_input_changed(&self.editor_focus);
                    cx.notify();
                    return true;
                }
                "right" if word_mod => {
                    ed.move_word(false, m.shift);
                    self.edgeless_update_label_anchors();
                    window.notify_text_input_changed(&self.editor_focus);
                    cx.notify();
                    return true;
                }
                "left" => {
                    ed.move_caret(true, m.shift);
                    self.edgeless_update_label_anchors();
                    window.notify_text_input_changed(&self.editor_focus);
                    cx.notify();
                    return true;
                }
                "right" => {
                    ed.move_caret(false, m.shift);
                    self.edgeless_update_label_anchors();
                    window.notify_text_input_changed(&self.editor_focus);
                    cx.notify();
                    return true;
                }
                "home" => {
                    ed.move_to_line_edge(false, m.shift);
                    self.edgeless_update_label_anchors();
                    window.notify_text_input_changed(&self.editor_focus);
                    cx.notify();
                    return true;
                }
                "end" => {
                    ed.move_to_line_edge(true, m.shift);
                    self.edgeless_update_label_anchors();
                    window.notify_text_input_changed(&self.editor_focus);
                    cx.notify();
                    return true;
                }
                "up" | "down" => {
                    let down = key == "down";
                    self.edgeless_label_move_vertical(down, m.shift, window, cx);
                    return true;
                }
                "z" if cmd => {
                    let commit = self.page_mut().ok().and_then(|page| {
                        if m.shift {
                            page.redo().ok().flatten()
                        } else {
                            page.undo().ok().flatten()
                        }
                    });
                    if let Some(commit) = commit {
                        self.did_edgeless_doc_commit(commit, cx);
                        self.edgeless_refresh_label_editor_from_snapshot();
                        self.edgeless_sync_shape_auto_height(window, cx);
                        window.notify_text_input_changed(&self.editor_focus);
                        cx.notify();
                    }
                    return true;
                }
                "y" if cmd && !m.shift => {
                    let commit = self
                        .page_mut()
                        .ok()
                        .and_then(|page| page.redo().ok().flatten());
                    if let Some(commit) = commit {
                        self.did_edgeless_doc_commit(commit, cx);
                        self.edgeless_refresh_label_editor_from_snapshot();
                        self.edgeless_sync_shape_auto_height(window, cx);
                        window.notify_text_input_changed(&self.editor_focus);
                        cx.notify();
                    }
                    return true;
                }
                "a" if cmd => {
                    ed.select_all();
                    self.edgeless_update_label_anchors();
                    window.notify_text_input_changed(&self.editor_focus);
                    cx.notify();
                    return true;
                }
                "c" | "x" if cmd => {
                    let s = ed.selected_text().to_string();
                    if !s.is_empty() {
                        cx.write_to_clipboard(ui::ClipboardItem::new_string(s));
                        if key == "x" {
                            self.edgeless_label_edit(window, cx, |ed| ed.replace(None, ""));
                        }
                    }
                    return true;
                }
                "v" if cmd => {
                    if let Some(item) = cx.read_from_clipboard() {
                        if let Some(text) = item.text() {
                            self.edgeless_label_edit(window, cx, |ed| ed.replace(None, &text));
                        }
                        return true;
                    }
                    return false;
                }
                _ => return false,
            }
        }

        if let Some((_, is_note)) = self.edgeless.authoring.editing_spatial_block() {
            return is_note && self.navigate_page_note(e, window, cx);
        }

        // In mobile read-only Edgeless mode (`enable_mobile_edgeless_editing == false`),
        // only Space-pan and Escape are accepted; all authoring/mutating shortcuts are suppressed.
        if self.edgeless_readonly {
            if key == "space" && !cmd {
                self.edgeless.authoring.space_pan = true;
                return true;
            }
            if key == "escape" {
                self.edgeless.authoring.gesture = None;
                cx.notify();
                return true;
            }
            return false;
        }

        // 3. Canvas-level shortcuts when not inline-editing.
        if let Some(consumed) = self.edgeless_tool_key_down(e, window, cx) {
            return consumed;
        }
        let plain = !cmd && !m.alt && !m.control;
        let plain_no_shift = plain && !m.shift;
        match key {
            "space" if plain => {
                self.edgeless.authoring.space_pan = true;
                return true;
            }
            "escape" => {
                self.reset_edgeless_canvas_on_escape(window, cx);
                return true;
            }
            "v" if plain_no_shift => {
                self.edgeless_select_tool(EdgelessTool::Select, window, cx);
                return true;
            }
            "h" if plain_no_shift => {
                self.edgeless_select_tool(EdgelessTool::Hand, window, cx);
                return true;
            }
            "n" if plain_no_shift => {
                self.edgeless_select_tool(EdgelessTool::Note, window, cx);
                return true;
            }
            "s" if plain => {
                let shape = match self.edgeless.authoring.tool {
                    EdgelessTool::Shape(cur) => {
                        if m.shift {
                            cur.prev()
                        } else {
                            cur.next()
                        }
                    }
                    _ => self.edgeless.authoring.active_shape_type(),
                };
                self.edgeless_select_tool(EdgelessTool::Shape(shape), window, cx);
                return true;
            }
            "c" if plain_no_shift => {
                if self.edgeless.authoring.tool == EdgelessTool::Connector {
                    let props = &mut self.edgeless.authoring.props;
                    props.record_connector_mode(match props.connector_mode() {
                        ConnectorMode::Curve => ConnectorMode::Orthogonal,
                        ConnectorMode::Orthogonal => ConnectorMode::Straight,
                        ConnectorMode::Straight => ConnectorMode::Curve,
                    });
                    cx.notify();
                } else {
                    self.edgeless_select_tool(EdgelessTool::Connector, window, cx);
                }
                return true;
            }
            "p" if plain => {
                let tool = if m.shift {
                    EdgelessTool::Highlighter
                } else {
                    EdgelessTool::Brush
                };
                self.edgeless_select_tool(tool, window, cx);
                return true;
            }
            "t" if plain_no_shift => {
                self.edgeless_select_tool(EdgelessTool::Text, window, cx);
                return true;
            }
            "f" if plain_no_shift => {
                if !self.edgeless.authoring.selection.is_empty()
                    && self.edgeless_wrap_selection_in_frame(cx)
                {
                    return true;
                }
                self.edgeless_select_tool(EdgelessTool::Frame, window, cx);
                return true;
            }
            "a" if cmd && !m.alt => {
                let snap = self.snapshot.as_deref();
                self.edgeless.authoring.selection = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .filter(|i| {
                        // Skip children that belong to a Group (their Group is selected instead)
                        // and skip `DocOnly` Notes (matching Web `edgeless-keyboard.ts:261-269`).
                        if i.parent_group_id.is_some() {
                            return false;
                        }
                        if i.kind == SpatialItemKind::Note
                            && let Some(s) = snap
                            && let Some(node) = find_block(s, &i.id)
                            && matches!(
                                node.content,
                                BlockContent::Note {
                                    display_mode: NoteDisplayMode::DocOnly,
                                    ..
                                }
                            )
                        {
                            return false;
                        }
                        true
                    })
                    .map(|i| i.id.clone())
                    .collect();
                cx.notify();
                return true;
            }
            "c" if cmd && !m.alt => {
                self.edgeless_copy_selection(false, cx);
                return true;
            }
            "x" if cmd && !m.alt => {
                self.edgeless_copy_selection(true, cx);
                return true;
            }
            "v" if cmd && !m.alt => {
                if let Some(item) = cx.read_from_clipboard()
                    && self.paste_edgeless_clipboard_item(&item, window, cx)
                {
                    return true;
                }
                return false;
            }
            "g" if cmd && !m.alt => {
                if m.shift {
                    self.edgeless_ungroup_selection(cx);
                } else {
                    self.edgeless_group_selection(cx);
                }
                return true;
            }
            "=" | "+" if cmd && !m.alt => {
                let (vp_origin, vp_size) = self.canvas_rect_cached();
                let (vw, vh) = (
                    f32::from(vp_size.width).max(1.0),
                    f32::from(vp_size.height).max(1.0),
                );
                self.edgeless_camera_transition = None;
                self.edgeless
                    .camera
                    .zoom_in(vp_origin, size(px(vw), px(vh)));
                self.edgeless.camera_initialized = true;
                cx.notify();
                return true;
            }
            "-" | "_" if cmd && !m.alt => {
                let (vp_origin, vp_size) = self.canvas_rect_cached();
                let (vw, vh) = (
                    f32::from(vp_size.width).max(1.0),
                    f32::from(vp_size.height).max(1.0),
                );
                self.edgeless_camera_transition = None;
                self.edgeless
                    .camera
                    .zoom_out(vp_origin, size(px(vw), px(vh)));
                self.edgeless.camera_initialized = true;
                cx.notify();
                return true;
            }
            "0" if m.alt && !cmd && !m.control => {
                let (vp_origin, vp_size) = self.canvas_rect_cached();
                let (vw, vh) = (
                    f32::from(vp_size.width).max(1.0),
                    f32::from(vp_size.height).max(1.0),
                );
                self.edgeless_camera_transition = None;
                self.edgeless
                    .camera
                    .reset_zoom(vp_origin, size(px(vw), px(vh)));
                self.edgeless.camera_initialized = true;
                cx.notify();
                return true;
            }
            "1" if m.alt && !cmd && !m.control => {
                if let Some(snap) = self.snapshot.clone() {
                    let (vw, vh) = self.edgeless_viewport_size();
                    let vp_size = size(px(vw), px(vh));
                    let bounds = self.edgeless.scene_world_bounds(&snap);
                    self.animate_edgeless_camera(
                        vp_size,
                        |cam| cam.fit_to_bounds(bounds, vp_size, 48.0),
                        cx,
                    );
                }
                return true;
            }
            "2" if m.alt && !cmd && !m.control => {
                if let Some(sel_box) = self.edgeless.authoring.selection_world_box() {
                    let (vw, vh) = self.edgeless_viewport_size();
                    let vp_size = size(px(vw), px(vh));
                    self.animate_edgeless_camera(
                        vp_size,
                        |cam| cam.fit_to_bounds(sel_box, vp_size, 48.0),
                        cx,
                    );
                }
                return true;
            }
            "tab" if plain_no_shift => {
                if self.edgeless_add_mindmap_node_and_focus(true, window, cx) {
                    self.edgeless_center_added_mindmap_node(cx);
                    return true;
                }
                return false;
            }
            "enter" if plain_no_shift => {
                if self.edgeless_add_mindmap_node_and_focus(false, window, cx) {
                    self.edgeless_center_added_mindmap_node(cx);
                    return true;
                }
                return self
                    .edgeless
                    .authoring
                    .single_selected()
                    .filter(|item| {
                        !item.locked
                            && matches!(
                                item.kind,
                                SpatialItemKind::Connector | SpatialItemKind::EdgelessText
                            )
                    })
                    .map(|item| item.id.clone())
                    .is_some_and(|id| self.edgeless_begin_inline_edit(&id, window, cx));
            }
            "backspace" | "delete" => {
                self.edgeless_delete_selection(cx);
                return true;
            }
            "z" if cmd => {
                let commit = self.page_mut().ok().and_then(|page| {
                    if m.shift {
                        page.redo().ok().flatten()
                    } else {
                        page.undo().ok().flatten()
                    }
                });
                if let Some(commit) = commit {
                    self.did_edgeless_doc_commit(commit, cx);
                }
                return true;
            }
            "y" if cmd && !m.shift => {
                let commit = self
                    .page_mut()
                    .ok()
                    .and_then(|page| page.redo().ok().flatten());
                if let Some(commit) = commit {
                    self.did_edgeless_doc_commit(commit, cx);
                }
                return true;
            }
            _ => false,
        }
    }
}
