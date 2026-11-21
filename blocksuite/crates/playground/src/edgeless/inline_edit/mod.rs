//! Double-click inline rich-text & IME editing for Edgeless shapes, connectors, text, frames, and notes.

#[cfg(test)]
mod label_box_tests;
#[cfg(test)]
mod label_history_tests;
mod link_field;
mod rich_label;
mod session;
#[cfg(test)]
mod tests;

pub(super) use rich_label::label_format_shortcut;

#[cfg(test)]
use super::{
    edgeless_canvas_media_tests::{frame, keystroke},
    edgeless_toolbar_tests::{start_edgeless_toolbar_view, start_edgeless_toolbar_view_sized},
};

use std::{collections::BTreeMap, rc::Rc};

use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot, SurfaceElementKind},
    session::PageDocSession,
};
use ui::{Context, Window};
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundView,
    block_flow::{FlowLayout, FlowRect},
    overlays::OverlayScreenTransform,
    surface::{WorldBounds, resolve_surface_element_bounds},
};

use super::{
    EdgelessInlineEdit, EdgelessLabelEditor, LabelSplice, LabelTarget, NOTE_CARD_PADDING,
    ShapeTextStyle, SpatialItemKind, WorldRect,
    connector_edit::{connector_label_anchor_point, measure_connector_label_xywh},
    find_block, find_surface_element, layout_label_editor_paragraph, prop_bool,
    rotate_point_around, utf16_len,
};

fn parse_font_weight(weight: &str) -> f32 {
    weight
        .parse()
        .unwrap_or(if weight == "bold" { 700.0 } else { 400.0 })
}

pub(super) fn shape_label_style(
    s: &blocksuite_playground_doc::read::SurfaceShape,
) -> ShapeTextStyle {
    ShapeTextStyle {
        font_family: s.font_family.clone(),
        font_size: s.font_size as f32,
        font_weight: parse_font_weight(&s.font_weight),
        font_style: s.font_style.clone(),
        color: s.color.clone(),
        text_align: s.text_align,
        vertical_align: s.text_vertical_align,
        padding: [s.padding[0] as f32, s.padding[1] as f32],
    }
}

pub(super) fn surface_element_label_style(kind: &SurfaceElementKind) -> Option<ShapeTextStyle> {
    match kind {
        SurfaceElementKind::Shape(s) => Some(shape_label_style(s)),
        SurfaceElementKind::Connector(c) => {
            let ls = &c.label_style;
            Some(ShapeTextStyle {
                font_family: ls.font_family.clone(),
                font_size: ls.font_size as f32,
                font_weight: parse_font_weight(&ls.font_weight),
                font_style: ls.font_style.clone(),
                color: ls.color.clone(),
                text_align: ls.text_align,
                vertical_align: blocksuite_playground_doc::read::VerticalAlign::Center,
                padding: [4.0, 8.0],
            })
        }
        SurfaceElementKind::Text(t) => Some(ShapeTextStyle {
            font_family: t.font_family.clone(),
            font_size: t.font_size as f32,
            font_weight: parse_font_weight(&t.font_weight),
            font_style: t.font_style.clone(),
            color: t.color.clone(),
            text_align: t.text_align,
            vertical_align: blocksuite_playground_doc::read::VerticalAlign::Top,
            padding: [0.0, 0.0],
        }),
        _ => None,
    }
}

pub(crate) struct ActiveOverlayTarget {
    pub(crate) snapshot: std::sync::Arc<PageSnapshot>,
    pub(crate) layout: Rc<FlowLayout>,
    pub(crate) transform: Option<OverlayScreenTransform>,
    pub(crate) content_bounds: Option<FlowRect>,
}

impl PlaygroundView {
    pub(crate) fn has_edgeless_label_link_composition(&self, cx: &ui::App) -> bool {
        self.edgeless
            .authoring
            .label_editor()
            .and_then(|ed| ed.link_field())
            .and_then(|field| field.clone().downcast::<link_field::LabelLinkField>().ok())
            .is_some_and(|field| field.read(cx).composing())
    }

    pub(crate) fn has_focused_edgeless_label_link_field(
        &self,
        window: &Window,
        cx: &ui::App,
    ) -> bool {
        self.edgeless
            .authoring
            .label_editor()
            .and_then(|ed| ed.link_field())
            .and_then(|field| field.clone().downcast::<link_field::LabelLinkField>().ok())
            .is_some_and(|field| field.read(cx).is_focused(window))
    }

    #[cfg(test)]
    pub(crate) fn mark_edgeless_label_link_preedit(
        &self,
        text: &str,
        window: &mut Window,
        cx: &mut ui::App,
    ) {
        use ui::EntityInputHandler as _;

        let field = self
            .edgeless
            .authoring
            .label_editor()
            .and_then(|ed| ed.link_field())
            .and_then(|field| field.clone().downcast::<link_field::LabelLinkField>().ok())
            .expect("label link field open");
        field.update(cx, |field, cx| {
            field.replace_and_mark_text_in_range(None, text, None, window, cx);
        });
    }

    /// Apply a live UTF-16 splice on the active inline label editor directly into `PageDocSession`,
    /// auto-grow Shape height when multiline text overflows (`AUTO_HEIGHT`), and update CRDT anchors.
    pub(crate) fn edgeless_label_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut EdgelessLabelEditor) -> Option<LabelSplice>,
    ) -> Option<()> {
        self.edgeless.authoring.label_editor()?;
        if !self.edgeless_revalidate_label_edit(Some(window), cx) {
            return Some(());
        }
        let (target, splice) = {
            let ed = self.edgeless.authoring.label_editor_mut()?;
            let splice = f(ed);
            (ed.target.clone(), splice)
        };
        if let Some(splice) = splice {
            let now_ms = self.now_ms(cx) as u64;
            let commit = self
                .page_mut()
                .ok()
                .and_then(|page| target.splice(page, splice, now_ms));
            if let Some(commit) = commit {
                self.did_edgeless_doc_commit(commit, cx);
                self.edgeless_sync_label_delta();
            }
            self.edgeless_sync_shape_auto_height(window, cx);
        }
        self.edgeless_update_label_anchors();
        self.edgeless_restore_label_focus(None, window, cx);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
        Some(())
    }

    /// Fit an actively edited Shape's `xywh` height to its committed label, matching Web
    /// `edgeless-shape-text-editor.ts` `AUTO_HEIGHT`. During an IME composition it only sets the
    /// local preview, so a composition writes nothing until it commits.
    pub(crate) fn edgeless_sync_shape_auto_height(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .edgeless
            .authoring
            .label_editor()
            .is_some_and(EdgelessLabelEditor::composing)
        {
            self.edgeless_preview_shape_auto_height(window);
            return;
        }
        let Some((surface_id, id, rect)) = self.edgeless.authoring.label_editor().and_then(|ed| {
            let LabelTarget::Shape { surface_id, id } = &ed.target else {
                return None;
            };
            let rect = shape_auto_height_rect(ed, self.theme, window)?;
            Some((surface_id.clone(), id.clone(), rect))
        }) else {
            return;
        };
        if !self.edgeless_revalidate_label_edit(Some(window), cx) {
            return;
        }
        if let Some(ed) = self.edgeless.authoring.label_editor_mut() {
            ed.world_rect = rect;
            ed.preview_rect = None;
        }
        self.edgeless_write_shape_xywh(&surface_id, &id, rect, cx);
    }

    /// Fit the local preview of an edited Shape to the label and its running composition.
    pub(crate) fn edgeless_preview_shape_auto_height(&mut self, window: &Window) {
        let theme = self.theme;
        if let Some(ed) = self.edgeless.authoring.label_editor_mut() {
            ed.preview_rect = shape_auto_height_rect(ed, theme, window);
        }
    }

    fn edgeless_write_shape_xywh(
        &mut self,
        surface_id: &str,
        id: &str,
        rect: WorldRect,
        cx: &mut Context<Self>,
    ) {
        let now_ms = self.now_ms(cx) as u64;
        let xywh = PageDocSession::format_xywh([
            rect.x as f64,
            rect.y as f64,
            rect.w as f64,
            rect.h as f64,
        ]);
        let commit = self.page_mut().ok().and_then(|page| {
            page.set_surface_element_field(
                surface_id,
                id,
                "xywh",
                SessionValue::Any(Any::String(xywh)),
                now_ms,
            )
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }

    pub(crate) fn edgeless_update_label_anchors(&mut self) {
        let Some(target) = self
            .edgeless
            .authoring
            .label_editor()
            .map(|ed| ed.target.clone())
        else {
            return;
        };
        let mut anchored = match self.edgeless.authoring.label_editor() {
            Some(ed) => ed.anchored.clone(),
            None => return,
        };
        match self.page() {
            Some(page) => anchored.update_anchors(|off| target.encode_pos(page, off)),
            None => {
                anchored.anchors = None;
                anchored.preedit_anchors = None;
            }
        }
        if let Some(ed) = self.edgeless.authoring.label_editor_mut() {
            ed.anchored.anchors = anchored.anchors;
            ed.anchored.preedit_anchors = anchored.preedit_anchors;
            ed.sync_link_field_selection();
        }
    }

    /// Refresh an open `EdgelessLabelEditor` from the latest snapshot after a remote update
    /// (`history_window == None`) or a local Undo/Redo (`history_window == Some(window)`). It
    /// resolves `RelativePosition` anchors, syncs the stored box, rotation, and label style, and
    /// closes the editor when its target is gone or hidden.
    pub(crate) fn edgeless_refresh_label_editor_from_snapshot(
        &mut self,
        history_window: Option<&Window>,
    ) {
        let Some(target) = self
            .edgeless
            .authoring
            .label_editor()
            .map(|ed| ed.target.clone())
        else {
            return;
        };
        let geometry = self
            .snapshot
            .as_deref()
            .map_or(LabelGeometry::Hidden, |snapshot| {
                label_snapshot_geometry(snapshot, &target)
            });
        let latest_style = self
            .snapshot
            .as_deref()
            .and_then(|snapshot| find_surface_element(snapshot, target.item_id()))
            .and_then(|(_, el)| surface_element_label_style(&el.kind));
        let latest = self.edgeless_label_text(&target).cloned();
        let (Some(latest), false) = (latest, matches!(geometry, LabelGeometry::Hidden)) else {
            self.finish_inline_targets(
                crate::overlays::InlineTargetEnd::DiscardPreedit,
                None,
                None,
            );
            return;
        };
        let mut anchored = match self.edgeless.authoring.label_editor() {
            Some(ed) => ed.anchored.clone(),
            None => return,
        };
        anchored.reconcile_from_text(latest.plain, |pos| {
            self.page().and_then(|page| target.resolve_pos(page, pos))
        });
        let theme = self.theme;
        let Some(ed) = self.edgeless.authoring.label_editor_mut() else {
            return;
        };
        let shown_text = (ed.display_text(), ed.marked_range());
        ed.reconcile_input(anchored);
        let mut stale_preview =
            ed.delta != latest.delta || (ed.display_text(), ed.marked_range()) != shown_text;
        ed.delta = latest.delta;
        if let Some(style) = latest_style
            && ed.shape_style.as_ref() != Some(&style)
        {
            ed.shape_style = Some(style);
            stale_preview = true;
        }
        let mut visible_resize = None;
        if let LabelGeometry::Visible(rect, rotate_deg) = geometry {
            let resized = !same_world_length(rect.h, ed.world_rect.h);
            stale_preview |= resized
                || !same_world_length(rect.x, ed.world_rect.x)
                || !same_world_length(rect.y, ed.world_rect.y)
                || !same_world_length(rect.w, ed.world_rect.w)
                || rotate_deg != ed.rotate_deg;
            ed.world_rect = rect;
            ed.rotate_deg = rotate_deg;
            visible_resize = Some((rect.h, resized));
        }
        if stale_preview || !ed.composing() {
            ed.preview_rect = None;
        }
        if let Some((height, resized)) = visible_resize {
            // History lowers the floor when a shorter box returns, and raises it when the
            // restored height exceeds the laid-out text height (such as Undo of an earlier
            // manual shrink). Redo of an auto-grown label keeps the lower floor so deleting
            // lines shrinks again. A peer resize sets a new floor in both directions.
            if let Some(window) = history_window {
                if height < ed.min_world_height
                    || shape_text_height(ed, theme, window)
                        .is_some_and(|text_h| height >= text_h + 1.0)
                {
                    ed.min_world_height = height;
                }
            } else if resized {
                ed.min_world_height = height;
            }
        }
    }

    /// Flush and commit an active inline label edit to `PageDocSession`, returning `true` if one was active.
    pub(crate) fn edgeless_flush_label_edit(
        &mut self,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.edgeless.authoring.label_editor().is_none() {
            return false;
        }
        if !self.edgeless_revalidate_label_edit(window, cx) {
            return true;
        }
        let Some(EdgelessInlineEdit::Label(mut ed)) = self.edgeless.authoring.inline_edit.take()
        else {
            return false;
        };
        let now_ms = self.now_ms(cx) as u64;
        // A host that leaves the canvas commits without a window: the composition preview then
        // gives the height that fits the committed text.
        let preview_rect = ed.composing().then_some(ed.preview_rect).flatten();
        if let Some(splice) = ed.unmark() {
            let commit = self
                .page_mut()
                .ok()
                .and_then(|page| ed.target.splice(page, splice, now_ms));
            if let Some(commit) = commit {
                self.did_edgeless_doc_commit(commit, cx);
                if let Some(text) = self.edgeless_label_text(&ed.target) {
                    ed.delta = text.delta.clone();
                }
                let rect = match window {
                    Some(window) => shape_auto_height_rect(&ed, self.theme, window),
                    None => preview_rect,
                };
                if let (LabelTarget::Shape { surface_id, id }, Some(rect)) = (&ed.target, rect) {
                    self.edgeless_write_shape_xywh(surface_id, id, rect, cx);
                }
            }
        }

        if ed.created_new_text && ed.input.text.trim().is_empty() {
            if let LabelTarget::SurfaceText { surface_id, id } = &ed.target {
                let sid = surface_id.clone();
                let eid = id.clone();
                self.edgeless.authoring.selection.remove(&eid);
                let commit = self.page_mut().ok().and_then(|page| {
                    page.structural_edit(now_ms, move |page| {
                        page.remove_surface_element(&sid, &eid, now_ms)?;
                        Ok(())
                    })
                    .ok()
                    .flatten()
                });
                if let Some(commit) = commit {
                    self.did_edgeless_doc_commit(commit, cx);
                }
            }
        } else if ed.dirty
            && let LabelTarget::Connector { surface_id, id } = &ed.target
        {
            if ed.input.text.trim().is_empty() {
                let commit = self.page_mut().ok().and_then(|page| {
                    page.commit_connector_label(surface_id, id, "", [0.0; 4], now_ms)
                        .ok()
                        .flatten()
                });
                if let Some(commit) = commit {
                    self.did_edgeless_doc_commit(commit, cx);
                }
            } else {
                self.edgeless_commit_connector_geometry(&ed, window, now_ms, cx);
            }
        }

        if let Ok(page) = self.page_mut() {
            let _ = page.stop_capturing();
        }
        true
    }
}

/// Where the canvas shows the target of a label editor.
enum LabelGeometry {
    /// The target is a connector label or a frame title, which keep their own box.
    NotApplicable,
    /// The world box and the rotation of a Shape or SurfaceText.
    Visible(WorldRect, f32),
    /// The Shape or SurfaceText is hidden, in a folded mind map branch, or gone.
    Hidden,
}

/// The canvas geometry of a label target. A surface with a mind map goes through the bounds
/// resolver of the surface layout. That resolver places and folds the mind map nodes.
fn label_snapshot_geometry(snapshot: &PageSnapshot, target: &LabelTarget) -> LabelGeometry {
    let (LabelTarget::Shape { surface_id, id } | LabelTarget::SurfaceText { surface_id, id }) =
        target
    else {
        return LabelGeometry::NotApplicable;
    };
    let elements = match snapshot.block(surface_id).map(|node| &node.content) {
        Some(BlockContent::Surface { elements, .. }) => elements,
        _ => return LabelGeometry::Hidden,
    };
    let Some((element, xywh)) = elements
        .iter()
        .find(|e| e.id == *id && !e.hidden)
        .and_then(|e| match &e.kind {
            SurfaceElementKind::Shape(shape) => Some((e, shape.xywh)),
            SurfaceElementKind::Text(text) => Some((e, text.xywh)),
            _ => None,
        })
    else {
        return LabelGeometry::Hidden;
    };
    let bounds = if elements
        .iter()
        .any(|e| matches!(e.kind, SurfaceElementKind::Mindmap(_)))
    {
        resolve_surface_element_bounds(elements, &BTreeMap::new())
            .0
            .remove(id)
    } else {
        Some(WorldBounds {
            xywh,
            rotate: element.rotate,
        })
    };
    match bounds {
        Some(WorldBounds {
            xywh: [x, y, w, h],
            rotate,
        }) => LabelGeometry::Visible(
            WorldRect::new(x as f32, y as f32, w as f32, h as f32),
            rotate as f32,
        ),
        None => LabelGeometry::Hidden,
    }
}

/// Whether two world lengths give the same stored `xywh` value, which keeps steps of 0.01.
fn same_world_length(a: f32, b: f32) -> bool {
    (f64::from(a) * 100.0).round() == (f64::from(b) * 100.0).round()
}

/// The laid-out height of a Shape label plus vertical padding, in world units.
fn shape_text_height(
    ed: &EdgelessLabelEditor,
    theme: crate::PlaygroundTheme,
    window: &Window,
) -> Option<f32> {
    if !matches!(ed.target, LabelTarget::Shape { .. }) {
        return None;
    }
    let laid = layout_label_editor_paragraph(ed, ed.world_rect.w, 1.0, theme, window)?;
    let pad_y = ed.shape_style.as_ref().map_or(10.0, |st| st.padding[0]);
    Some((f32::from(laid.size().height) + 2.0 * pad_y).ceil())
}

/// The `xywh` box that fits a Shape label as shown (committed text and any composition): the
/// laid-out text height and two vertical paddings, never below the floor of the edit, with the
/// world top center kept for a rotated shape. `None` when the box already fits.
fn shape_auto_height_rect(
    ed: &EdgelessLabelEditor,
    theme: crate::PlaygroundTheme,
    window: &Window,
) -> Option<WorldRect> {
    let needed_h = shape_text_height(ed, theme, window)?.max(ed.min_world_height);
    if (needed_h - ed.world_rect.h).abs() < 1.0 {
        return None;
    }
    let mut r = ed.world_rect;
    let half_growth = (needed_h - r.h) * 0.5;
    let (sin, cos) = ed.rotate_deg.to_radians().sin_cos();
    r.x -= sin * half_growth;
    r.y += (cos - 1.0) * half_growth;
    r.h = needed_h;
    Some(r)
}
