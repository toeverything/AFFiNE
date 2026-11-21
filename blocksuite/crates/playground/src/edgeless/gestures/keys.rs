//! Canvas keys of the authoring tools (BlockSuite `0.27.5` `edgeless-keyboard.ts`): `E`,
//! `K` / `-`, `@`, arrow nudges and mind map navigation, typing over a mind map node, and the
//! one-layer `[` / `]` order steps. They run only on a writable canvas with no inline edit.

use blocksuite_editor::inline_input::Utf16ImeBuffer;
use blocksuite_playground_doc::DocResult;
use ui::{Context, KeyDownEvent, Window, px, size};

use crate::{PlaygroundView, edgeless::WorldRect};

use super::{
    ArrowKey, EdgelessLinkPickerHost, EdgelessTool, SpatialItemInfo, SpatialItemKind,
    mindmap_arrow_target, mindmap_of, write_item_delta,
};

impl PlaygroundView {
    /// Keys of the open link picker, which takes every key while it is open. While an input
    /// method composes, `Escape` drops the composition and `Enter` commits it to the filter;
    /// other keys belong to the input method. Otherwise the filter field edits like a single
    /// line input, `Up` / `Down` / `Tab` pick a row, `Enter` inserts it and `Escape` closes.
    pub(in crate::edgeless) fn edgeless_link_picker_key_down(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = e.keystroke.modifiers;
        let secondary = m.secondary(cx);
        let Some(picker) = self.edgeless.authoring.link_picker.as_mut() else {
            return false;
        };
        // A key the platform sends as text reaches the filter through the input handler.
        if e.prefer_character_input {
            return false;
        }
        let key = e.keystroke.key.as_str();
        if picker.composing() {
            match key {
                "escape" => {
                    self.edgeless_link_picker_input(window, cx, Utf16ImeBuffer::cancel_preedit);
                }
                "enter" => {
                    self.edgeless_link_picker_input(window, cx, Utf16ImeBuffer::unmark);
                }
                _ => {}
            }
            return true;
        }
        match key {
            "escape" => {
                return self.edgeless_close_link_picker(window, cx);
            }
            "up" => picker.step(-1),
            "down" => picker.step(1),
            "tab" => picker.step(if m.shift { -1 } else { 1 }),
            "enter" => {
                let row = picker.selected;
                self.edgeless_link_picker_choose(row, window, cx);
            }
            _ => {
                let typed = e.keystroke.key_char.clone().filter(|text| {
                    !m.platform && !m.control && !text.chars().any(char::is_control)
                });
                if let Some(text) = typed {
                    self.edgeless_link_picker_input(window, cx, |q| q.replace(None, &text));
                } else {
                    self.edgeless_link_picker_input(window, cx, |q| {
                        q.key_with_modifiers(key, &m, secondary);
                    });
                }
            }
        }
        cx.notify();
        true
    }

    /// Tool keys of the idle canvas. `None` leaves the key to the other canvas shortcuts and
    /// `Some(false)` lets it pass the canvas.
    pub(in crate::edgeless) fn edgeless_tool_key_down(
        &mut self,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let m = e.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return None;
        }
        let key = e.keystroke.key.as_str();
        let typed = e.keystroke.key_char.as_deref();
        if let Some(arrow) = ArrowKey::from_key(key) {
            return Some(self.edgeless_arrow_key(arrow, m.shift, cx));
        }
        if typed == Some("@") {
            self.edgeless_open_link_picker_with_window(window, cx);
            return Some(true);
        }
        // A bare bracket steps the order before a mind map node can take it as text.
        if !m.shift && (key == "[" || key == "]") {
            let authoring = &self.edgeless.authoring;
            let movable = authoring
                .painted_items
                .iter()
                .any(|item| authoring.selection.contains(&item.id) && !item.locked);
            if movable {
                self.edgeless_step_reorder_selection(key == "]", cx);
            }
            return Some(movable);
        }
        // Shift stays allowed, so a capital letter or a shifted symbol starts the label too.
        if key != "space"
            && let Some(text) = typed.filter(|t| t.chars().count() == 1)
            && !text.chars().any(char::is_control)
            && self.edgeless_type_over_mindmap_node(text, window, cx)
        {
            return Some(true);
        }
        if m.shift {
            return None;
        }
        match key {
            "e" => {
                self.edgeless_select_tool(EdgelessTool::Eraser, window, cx);
                Some(true)
            }
            "k" | "-" => {
                let note = self
                    .edgeless
                    .authoring
                    .single_selected()
                    .filter(|item| item.kind == SpatialItemKind::Note && !item.locked)?
                    .id
                    .clone();
                let slicer = &mut self.edgeless.authoring.note_slicer;
                *slicer = if slicer.as_deref() == Some(note.as_str()) {
                    None
                } else {
                    Some(note)
                };
                self.edgeless.authoring.hovered_note_slice = None;
                cx.notify();
                Some(true)
            }
            _ => None,
        }
    }

    /// Typing one character over one unlocked mind map node replaces its text with the
    /// character and edits it (`_bindToggleHand`).
    fn edgeless_type_over_mindmap_node(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self
            .edgeless
            .authoring
            .single_selected()
            .filter(|item| item.in_mindmap && item.kind == SpatialItemKind::Shape && !item.locked)
            .map(|item| item.id.clone())
        else {
            return false;
        };
        if !self.edgeless_begin_inline_edit(&id, window, cx) {
            return false;
        }
        self.edgeless_label_edit(window, cx, |ed| {
            ed.select_all();
            ed.replace(None, text)
        });
        true
    }

    /// An arrow moves the selection to the next mind map node when it holds one, and otherwise
    /// nudges the unlocked selection by `1` (`10` with `Shift`) in one undo step.
    /// Pans the camera so a node that the arrow keys selected comes into view
    /// (`isElementOutsideViewport` with `[90, 20]`, then `getNearestTranslation` with
    /// `[100, 20]`).
    fn edgeless_reveal_mindmap_node(&mut self, node: WorldRect, cx: &mut Context<Self>) {
        let (vw, vh) = self.edgeless_viewport_size();
        let vp_size = size(px(vw), px(vh));
        let camera = match self.edgeless_camera_transition {
            Some(transition) => transition.target_camera(),
            None => self.edgeless.camera,
        };
        let view = camera.visible_world_bounds(vp_size);
        if !outside_viewport(view, node, (90.0, 20.0), camera.zoom) {
            return;
        }
        let (pad_x, pad_y) = (20.0, 100.0);
        let dx = if node.x - pad_x < view.x {
            view.x - (node.x - pad_x)
        } else if node.right() + pad_x > view.right() {
            view.right() - (node.right() + pad_x)
        } else {
            0.0
        };
        let dy = if node.y - pad_y < view.y {
            node.y - pad_y - view.y
        } else if node.bottom() + pad_y > view.bottom() {
            node.bottom() + pad_y - view.bottom()
        } else {
            0.0
        };
        self.animate_edgeless_camera(
            vp_size,
            |camera| {
                camera.pan_x -= dx;
                camera.pan_y += dy;
            },
            cx,
        );
    }

    /// Centers the camera on the mind map node that `Tab` or `Enter` just added and edits, when
    /// it lies outside the viewport (`isElementOutsideViewport` with `[20, 20]`, then
    /// `smoothTranslate` to the node center).
    pub(in crate::edgeless) fn edgeless_center_added_mindmap_node(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self
            .edgeless
            .authoring
            .label_editor()
            .map(|editor| editor.world_rect)
        else {
            return;
        };
        let (vw, vh) = self.edgeless_viewport_size();
        let vp_size = size(px(vw), px(vh));
        let camera = match self.edgeless_camera_transition {
            Some(transition) => transition.target_camera(),
            None => self.edgeless.camera,
        };
        if !outside_viewport(
            camera.visible_world_bounds(vp_size),
            node,
            (20.0, 20.0),
            camera.zoom,
        ) {
            return;
        }
        let (x, y) = node.center();
        self.animate_edgeless_camera(
            vp_size,
            |camera| {
                camera.pan_x = x - vw / (2.0 * camera.zoom);
                camera.pan_y = y - vh / (2.0 * camera.zoom);
            },
            cx,
        );
    }

    fn edgeless_arrow_key(&mut self, arrow: ArrowKey, shift: bool, cx: &mut Context<Self>) -> bool {
        let authoring = &self.edgeless.authoring;
        if authoring.selection.is_empty() {
            return false;
        }
        let selected = |item: &&SpatialItemInfo| authoring.selection.contains(&item.id);
        let node = authoring
            .painted_items
            .iter()
            .filter(selected)
            .find(|item| item.in_mindmap)
            .map(|item| item.id.clone());
        let locked = authoring
            .painted_items
            .iter()
            .filter(selected)
            .any(|item| item.locked);
        if let Some(node) = node {
            let target = self
                .snapshot
                .as_deref()
                .and_then(|snapshot| mindmap_of(snapshot, &node))
                .and_then(|mindmap| mindmap_arrow_target(mindmap, &node, arrow))
                .and_then(|id| {
                    let item = authoring.painted_items.iter().find(|item| item.id == id)?;
                    Some((id, item.rect))
                });
            if let Some((target, rect)) = target {
                self.edgeless_set_selection([target], cx);
                self.edgeless_reveal_mindmap_node(rect, cx);
            }
            return true;
        }
        if locked {
            return true;
        }
        let initial = self.collect_drag_initials();
        if initial.is_empty() {
            return true;
        }
        let delta = arrow.delta(shift);
        let now_ms = self.now_ms(cx) as u64;
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, |page| -> DocResult {
                for item in &initial {
                    write_item_delta(page, item, delta, now_ms)?;
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
        }
        true
    }
}

/// BlockSuite `isElementOutsideViewport`: `node` grown by `pad` (`[vertical, horizontal]` screen
/// pixels) before its start edges does not fit in `view`.
fn outside_viewport(
    view: WorldRect,
    node: WorldRect,
    (pad_y, pad_x): (f32, f32),
    zoom: f32,
) -> bool {
    let (pad_x, pad_y) = (pad_x / zoom, pad_y / zoom);
    !view.contains_rect(WorldRect::new(
        node.x - pad_x,
        node.y - pad_y,
        node.w + pad_x,
        node.h + pad_y,
    ))
}
