use std::collections::{HashMap, HashSet};

use blocksuite_playground_doc::read::{BlockContent, PageSnapshot, RichText, SurfaceElementKind};
use ui::{Bounds, Context, Pixels, Window, point, prelude::*, px, size};

use y_octo::{Any, TextAttributes};

use crate::overlays::{FormatAction, HighlightColor, marks_in_range};

use super::link_field::LabelLinkField;
use super::{
    EdgelessLabelEditor, LabelTarget, PlaygroundView, find_block, find_surface_element,
    layout_label_editor_paragraph, measure_connector_label_xywh, prop_bool, utf16_len,
};

pub(in crate::edgeless) fn label_format_shortcut(key: &str, shift: bool) -> Option<FormatAction> {
    match (key, shift) {
        ("b", false) => Some(FormatAction::Bold),
        ("i", false) => Some(FormatAction::Italic),
        ("u", false) => Some(FormatAction::Underline),
        ("s", true) => Some(FormatAction::Strike),
        ("e", false) => Some(FormatAction::Code),
        ("k", false) => Some(FormatAction::Link),
        _ => None,
    }
}

impl PlaygroundView {
    pub(crate) fn is_edgeless_label_writable(&self, target: &LabelTarget) -> bool {
        self.snapshot
            .as_deref()
            .is_some_and(|snapshot| label_target_is_writable(snapshot, target))
    }
}

fn label_target_is_writable(snapshot: &PageSnapshot, target: &LabelTarget) -> bool {
    let id = target.item_id();
    let unlocked = match target {
        LabelTarget::FrameTitle { .. } => snapshot.block(id).is_some_and(|node| {
            matches!(node.content, BlockContent::Frame { .. })
                && !prop_bool(node, "prop:lockedBySelf", false)
        }),
        LabelTarget::Shape { surface_id, .. }
        | LabelTarget::Connector { surface_id, .. }
        | LabelTarget::SurfaceText { surface_id, .. } => find_surface_element(snapshot, id)
            .is_some_and(|(surface, element)| {
                surface == surface_id
                    && !element.locked_by_self
                    && matches!(
                        (target, &element.kind),
                        (LabelTarget::Shape { .. }, SurfaceElementKind::Shape(_))
                            | (
                                LabelTarget::Connector { .. },
                                SurfaceElementKind::Connector(_)
                            )
                            | (LabelTarget::SurfaceText { .. }, SurfaceElementKind::Text(_))
                    )
            }),
    };
    if !unlocked {
        return false;
    }

    let mut parents = HashMap::new();
    let mut edges = Vec::new();
    let mut add_parent = |child, parent, locked| {
        let previous = parents.insert(child, edges.len());
        edges.push((parent, locked, previous));
    };
    for node in snapshot.root.iter().flat_map(|root| root.walk()) {
        let BlockContent::Surface { elements, .. } = &node.content else {
            continue;
        };
        for element in elements {
            match &element.kind {
                SurfaceElementKind::Group { children, .. } => {
                    for child in children {
                        add_parent(child.as_str(), element.id.as_str(), element.locked_by_self);
                    }
                }
                SurfaceElementKind::Mindmap(map) if map.nodes.contains_key(id) => {
                    add_parent(id, element.id.as_str(), element.locked_by_self);
                }
                _ => {}
            }
        }
    }
    if !parents.contains_key(id) {
        return true;
    }
    let mut active = HashSet::new();
    let mut checked = HashSet::new();
    let mut stack = vec![(id, false)];
    while let Some((current, exiting)) = stack.pop() {
        if exiting {
            active.remove(current);
            checked.insert(current);
            continue;
        }
        if checked.contains(current) {
            continue;
        }
        if !active.insert(current) {
            return false;
        }
        stack.push((current, true));
        let mut edge = parents.get(current).copied();
        while let Some(index) = edge {
            let (parent, locked, previous) = edges[index];
            if locked {
                return false;
            }
            stack.push((parent, false));
            edge = previous;
        }
    }
    true
}

impl PlaygroundView {
    pub(super) fn edgeless_revalidate_label_edit(
        &mut self,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(editor) = self.edgeless.authoring.label_editor() else {
            return false;
        };
        if !self.is_edgeless_write_readonly()
            && self
                .snapshot
                .as_deref()
                .is_some_and(|snapshot| label_target_is_writable(snapshot, &editor.target))
        {
            return true;
        }
        self.edgeless.authoring.inline_edit = None;
        if let Ok(page) = self.page_mut() {
            let _ = page.stop_capturing();
        }
        if let Some(window) = window {
            window.notify_text_input_changed(&self.editor_focus);
            window.notify_text_selection_changed(&self.editor_focus);
        }
        cx.notify();
        false
    }

    pub(in crate::edgeless) fn edgeless_edit_quick_connect_label(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((surface_id, element)) = self
            .snapshot
            .as_deref()
            .and_then(|snapshot| find_surface_element(snapshot, id))
        else {
            return;
        };
        let SurfaceElementKind::Shape(shape) = &element.kind else {
            return;
        };
        let [x, y, w, h] = shape.xywh.map(|value| value as f32);
        let mut editor = EdgelessLabelEditor::new(
            LabelTarget::Shape {
                surface_id: surface_id.to_string(),
                id: id.to_string(),
            },
            String::new(),
            super::WorldRect::new(x, y, w, h),
            element.rotate as f32,
            true,
        )
        .with_shape_style(super::shape_label_style(shape));
        self.edgeless_install_label_toolbar(&mut editor, cx);
        self.edgeless.authoring.inline_edit = Some(super::EdgelessInlineEdit::Label(editor));
        self.edgeless_update_label_anchors();
        self.editor_focus.focus(window, cx);
        self.restore_software_keyboard(window);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
    }

    pub(super) fn edgeless_label_text(&self, target: &LabelTarget) -> Option<&RichText> {
        let snapshot = self.snapshot.as_deref()?;
        let id = target.item_id();
        match target {
            LabelTarget::FrameTitle { .. } => match &find_block(snapshot, id)?.content {
                BlockContent::Frame { title, .. } => Some(title),
                _ => None,
            },
            _ => match (&find_surface_element(snapshot, id)?.1.kind, target) {
                (SurfaceElementKind::Shape(shape), LabelTarget::Shape { .. }) => Some(&shape.text),
                (SurfaceElementKind::Connector(connector), LabelTarget::Connector { .. }) => {
                    Some(&connector.text)
                }
                (SurfaceElementKind::Text(text), LabelTarget::SurfaceText { .. }) => {
                    Some(&text.text)
                }
                _ => None,
            },
        }
    }

    pub(super) fn edgeless_sync_label_delta(&mut self) {
        let Some(editor) = self.edgeless.authoring.label_editor() else {
            return;
        };
        let delta = self
            .edgeless_label_text(&editor.target)
            .map(|text| text.delta.clone());
        if let Some(delta) = delta
            && let Some(editor) = self.edgeless.authoring.label_editor_mut()
        {
            editor.delta = delta;
        }
    }

    pub(super) fn edgeless_commit_connector_geometry(
        &mut self,
        ed: &EdgelessLabelEditor,
        window: Option<&Window>,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let LabelTarget::Connector { surface_id, id } = &ed.target else {
            return;
        };
        let polyline = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|i| i.id == *id)
            .map_or(&[][..], |i| i.polyline.as_slice());
        let label_xywh = if let Some(w) = window
            && let Some((_, el)) = self
                .snapshot
                .as_deref()
                .and_then(|snap| find_surface_element(snap, id))
            && let SurfaceElementKind::Connector(connector) = &el.kind
        {
            measure_connector_label_xywh(
                connector,
                polyline,
                ed.world_rect.center(),
                &ed.delta,
                &ed.input.text,
                self.theme.mode(),
                w,
            )
        } else {
            let (cx_w, cy_w) = ed.world_rect.center();
            let lw = (ed.input.text.trim().chars().count() as f64 * 8.0 + 24.0).clamp(64.0, 260.0);
            let lh = 28.0;
            [cx_w as f64 - lw * 0.5, cy_w as f64 - lh * 0.5, lw, lh]
        };
        let commit = self.page_mut().ok().and_then(|page| {
            page.update_connector_label_geometry(surface_id, id, label_xywh, now_ms)
                .ok()
                .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    pub(super) fn edgeless_install_label_toolbar(
        &self,
        editor: &mut EdgelessLabelEditor,
        cx: &Context<Self>,
    ) {
        if !matches!(
            editor.target,
            LabelTarget::Shape { .. } | LabelTarget::Connector { .. }
        ) {
            return;
        }
        let id = editor.target.item_id().to_owned();
        let view = cx.weak_entity();
        let focus_view = view.clone();
        let focus_target = editor.target.clone();
        editor.set_format_action(
            self.is_touch_host(),
            move |action, color, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    if view
                        .edgeless
                        .authoring
                        .label_editor()
                        .is_some_and(|editor| editor.target.item_id() == id)
                    {
                        if let Some(color) = color {
                            view.edgeless_set_label_highlight(color, window, cx);
                        } else {
                            view.edgeless_format_label(action, window, cx);
                        }
                    }
                });
            },
            move |hidden, window, cx| {
                let _ = focus_view.update(cx, |view, cx| {
                    if view
                        .edgeless
                        .authoring
                        .label_editor()
                        .is_some_and(|editor| editor.target == focus_target)
                    {
                        view.edgeless_restore_label_focus(hidden, window, cx);
                    }
                });
            },
        );
    }

    pub(super) fn edgeless_restore_label_focus(
        &mut self,
        hidden: Option<ui::EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.edgeless.authoring.label_editor_mut() else {
            return;
        };
        if let Some(hidden) = hidden
            && editor
                .link_field()
                .is_some_and(|field| field.entity_id() == hidden)
        {
            editor.close_link_field();
        }
        if editor.take_restore_editor_focus() {
            self.editor_focus.focus(window, cx);
            window.notify_text_input_changed(&self.editor_focus);
            cx.notify();
        }
    }

    pub(in crate::edgeless) fn edgeless_add_mindmap_node_and_focus(
        &mut self,
        child: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.edgeless_add_mindmap_node(child, cx) {
            return false;
        }
        if let Some(super::EdgelessInlineEdit::Label(mut editor)) =
            self.edgeless.authoring.inline_edit.take()
        {
            self.edgeless_install_label_toolbar(&mut editor, cx);
            self.edgeless.authoring.inline_edit = Some(super::EdgelessInlineEdit::Label(editor));
            self.edgeless_sync_label_delta();
            self.editor_focus.focus(window, cx);
            self.restore_software_keyboard(window);
            window.notify_text_input_changed(&self.editor_focus);
        }
        true
    }

    pub(crate) fn edgeless_format_label(
        &mut self,
        action: FormatAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.edgeless_revalidate_label_edit(Some(window), cx) {
            return false;
        }
        let Some(editor) = self.edgeless.authoring.label_editor() else {
            return false;
        };
        if editor.composing()
            || !matches!(
                editor.target,
                LabelTarget::Shape { .. } | LabelTarget::Connector { .. }
            )
        {
            return false;
        }
        let range = editor.input.selection.clone();
        if range.is_empty() {
            return true;
        }
        if let Some(editor) = self.edgeless.authoring.label_editor_mut() {
            if action == FormatAction::Highlight {
                editor.toggle_highlight_menu();
                cx.notify();
                return true;
            }
            editor.close_highlight_menu();
        }
        let Some(editor) = self.edgeless.authoring.label_editor() else {
            return false;
        };
        let Some(text) = self.edgeless_label_text(&editor.target) else {
            return false;
        };
        let marks = marks_in_range(text, range.start, range.end);
        let (key, active) = match action {
            FormatAction::Bold => ("bold", marks.bold),
            FormatAction::Italic => ("italic", marks.italic),
            FormatAction::Underline => ("underline", marks.underline),
            FormatAction::Strike => ("strike", marks.strike),
            FormatAction::Code => ("code", marks.code),
            FormatAction::Link => {
                let target = editor.target.clone();
                let expected_url = marks.link;
                let view = cx.weak_entity();
                let field = cx.new(|cx| {
                    let field_id = cx.entity_id();
                    LabelLinkField::new(
                        self.theme,
                        self.locale,
                        expected_url.clone(),
                        cx.focus_handle(),
                        move |submit, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                let Some(editor) = view.edgeless.authoring.label_editor_mut()
                                else {
                                    return;
                                };
                                if !editor
                                    .link_field()
                                    .is_some_and(|field| field.entity_id() == field_id)
                                {
                                    return;
                                }
                                editor.close_link_field();
                                let range = editor.input.selection.clone();
                                if let Some(url) = submit
                                    && let Some(text) = view.edgeless_label_text(&target)
                                    && marks_in_range(text, range.start, range.end).link
                                        == expected_url
                                {
                                    let value = if url.is_empty() {
                                        Any::Null
                                    } else {
                                        Any::String(url)
                                    };
                                    view.edgeless_apply_label_format(
                                        [("link".into(), value)].into(),
                                        window,
                                        cx,
                                    );
                                }
                                view.edgeless_restore_label_focus(None, window, cx);
                            });
                        },
                    )
                });
                let focus = field.read(cx).focus.clone();
                focus.focus(window, cx);
                if let Some(editor) = self.edgeless.authoring.label_editor_mut() {
                    editor.open_link_field(field.into());
                }
                self.restore_software_keyboard(window);
                cx.notify();
                return true;
            }
            _ => return false,
        };
        let value = if active { Any::Null } else { Any::True };
        let mut attrs = TextAttributes::from([(key.into(), value)]);
        if action == FormatAction::Code && active {
            attrs.insert("inlineCode".into(), Any::Null);
        }
        self.edgeless_apply_label_format(attrs, window, cx);
        true
    }

    pub(in crate::edgeless) fn edgeless_set_label_highlight(
        &mut self,
        color: HighlightColor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.edgeless.authoring.label_editor_mut() else {
            return;
        };
        if editor.composing() || editor.input.selection.is_empty() {
            return;
        }
        editor.close_highlight_menu();
        let background = color
            .bg_css_var()
            .map_or(Any::Null, |token| Any::String(token.into()));
        self.edgeless_apply_label_format([("background".into(), background)].into(), window, cx);
        cx.notify();
    }

    fn edgeless_apply_label_format(
        &mut self,
        attrs: TextAttributes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.edgeless_revalidate_label_edit(Some(window), cx) {
            return;
        }
        let Some(editor) = self.edgeless.authoring.label_editor() else {
            return;
        };
        let range = editor.input.selection.start as u64..editor.input.selection.end as u64;
        let (surface_id, id) = match editor.target.clone() {
            LabelTarget::Shape { surface_id, id } | LabelTarget::Connector { surface_id, id } => {
                (surface_id, id)
            }
            _ => return,
        };
        let now = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.stop_capturing().ok()?;
            page.format_surface_label(&surface_id, &id, range, attrs, now)
                .ok()
                .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless_sync_label_delta();
            self.edgeless_update_label_anchors();
            self.edgeless_sync_shape_auto_height(window, cx);
            if let Some(editor) = self.edgeless.authoring.label_editor()
                && matches!(editor.target, LabelTarget::Connector { .. })
                && let Some((_, element)) = self
                    .snapshot
                    .as_deref()
                    .and_then(|s| find_surface_element(s, &id))
                && let SurfaceElementKind::Connector(connector) = &element.kind
                && (editor.dirty || connector.label_xywh.is_some())
                && !editor.input.text.trim().is_empty()
            {
                let editor = editor.clone();
                self.edgeless_commit_connector_geometry(&editor, Some(window), now, cx);
                if let Some(editor) = self.edgeless.authoring.label_editor_mut() {
                    editor.dirty = false;
                }
            }
            if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
            }
        }
    }

    pub(crate) fn edgeless_label_input<R>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut EdgelessLabelEditor) -> R,
    ) -> Option<R> {
        let out = {
            let ed = self.edgeless.authoring.label_editor_mut()?;
            f(ed)
        };
        self.edgeless_update_label_anchors();
        self.edgeless_restore_label_focus(None, window, cx);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
        Some(out)
    }

    pub(crate) fn edgeless_label_layout_screen_bounds(
        &self,
        window: &Window,
    ) -> Option<Bounds<Pixels>> {
        let ed = self.edgeless.authoring.label_editor()?;
        let (vp_origin, canvas_size) = self.canvas_rect(window);
        let vp_w = f32::from(canvas_size.width).max(1.0);
        let vp_h = f32::from(canvas_size.height).max(1.0);
        let (_, _, _, _, lx, ly, lw, lh) = blocksuite_editor::edgeless::label_editor_screen_box(
            ed,
            self.edgeless.camera,
            vp_origin,
            vp_w,
            vp_h,
            self.theme,
            window,
        );
        Some(Bounds::new(
            point(
                px(lx + f32::from(vp_origin.x)),
                px(ly + f32::from(vp_origin.y)),
            ),
            size(px(lw.max(0.5)), px(lh.max(0.5))),
        ))
    }

    pub(crate) fn edgeless_label_screen_bounds(&self, window: &Window) -> Option<Bounds<Pixels>> {
        let ed = self.edgeless.authoring.label_editor()?;
        let (vp_origin, canvas_size) = self.canvas_rect(window);
        let vp_w = f32::from(canvas_size.width).max(1.0);
        let vp_h = f32::from(canvas_size.height).max(1.0);
        let (x, y, w, h, _, _, _, _) = blocksuite_editor::edgeless::label_editor_screen_box(
            ed,
            self.edgeless.camera,
            vp_origin,
            vp_w,
            vp_h,
            self.theme,
            window,
        );
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        Some(Bounds::new(
            point(
                px(x + f32::from(vp_origin.x)),
                px(y + f32::from(vp_origin.y)),
            ),
            size(px(w), px(h)),
        ))
    }

    /// Move the active label editor caret up or down one visual line (or to start/end if single-line).
    pub(in crate::edgeless) fn edgeless_label_move_vertical(
        &mut self,
        down: bool,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_off = self.edgeless.authoring.label_editor().map(|ed| {
            let len = utf16_len(&ed.input.text);
            if !ed.input.multiline {
                return if down { len } else { 0 };
            }
            let Some(bounds) = self.edgeless_label_layout_screen_bounds(window) else {
                return if down { len } else { 0 };
            };
            let zoom = self.edgeless.camera.zoom;
            let Some(laid) = layout_label_editor_paragraph(
                ed,
                f32::from(bounds.size.width),
                zoom,
                self.theme,
                window,
            ) else {
                return if down { len } else { 0 };
            };
            let focus = ed.input.focus() as u64;
            let caret = crate::rich_text::CaretPosition {
                utf16_offset: focus,
                affinity: crate::rich_text::WrapAffinity::Upstream,
            };
            let rect = laid.caret_rect(caret);
            let step_y = f32::from(rect.size.height).max(12.0);
            let next_y = if down {
                f32::from(rect.origin.y) + step_y * 1.5
            } else {
                f32::from(rect.origin.y) - step_y * 0.5
            };
            if next_y < 0.0 {
                return 0;
            }
            if next_y > f32::from(laid.size().height) {
                return len;
            }
            laid.hit_test(point(rect.origin.x, px(next_y))).utf16_offset as usize
        });
        if let Some(off) = target_off {
            self.edgeless_label_input(window, cx, |editor| {
                editor.preedit_anchors = None;
                editor.input.move_caret(off, extend);
            });
        }
    }
}
