//! Double-click inline rich-text & IME editing for Edgeless shapes, connectors, text, frames, and notes.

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

use std::rc::Rc;

use blocksuite_playground_doc::{read::PageSnapshot, session::PageDocSession};
use ui::{Context, Window};
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundView,
    block_flow::{FlowLayout, FlowRect},
    overlays::OverlayScreenTransform,
};

use super::{
    EdgelessInlineEdit, EdgelessLabelEditor, LabelSplice, LabelTarget, NOTE_CARD_PADDING,
    ShapeTextStyle, SpatialItemKind, WorldRect,
    connector_edit::{connector_label_anchor_point, measure_connector_label_xywh},
    find_block, find_surface_element, layout_label_editor_paragraph, prop_bool,
    rotate_point_around, utf16_len,
};

pub(super) fn shape_label_style(
    s: &blocksuite_playground_doc::read::SurfaceShape,
) -> ShapeTextStyle {
    ShapeTextStyle {
        font_family: s.font_family.clone(),
        font_size: s.font_size as f32,
        font_weight: s.font_weight.parse().unwrap_or(if s.font_weight == "bold" {
            700.0
        } else {
            400.0
        }),
        font_style: s.font_style.clone(),
        color: s.color.clone(),
        text_align: s.text_align,
        vertical_align: s.text_vertical_align,
        padding: [s.padding[0] as f32, s.padding[1] as f32],
    }
}

pub(crate) struct ActiveOverlayTarget {
    pub(crate) snapshot: Rc<PageSnapshot>,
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

    /// Grow (or shrink back down to `min_world_height`) an actively edited Shape's `xywh` height
    /// to fit its wrapped multiline label, matching Web `edgeless-shape-text-editor.ts` `AUTO_HEIGHT`.
    pub(crate) fn edgeless_sync_shape_auto_height(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((surface_id, id, new_rect)) =
            self.edgeless.authoring.label_editor().and_then(|ed| {
                let LabelTarget::Shape { surface_id, id } = &ed.target else {
                    return None;
                };
                let laid =
                    layout_label_editor_paragraph(ed, ed.world_rect.w, 1.0, self.theme, window)?;
                let pad_y = ed.shape_style.as_ref().map_or(10.0, |st| st.padding[0]);
                let needed_h = (f32::from(laid.size().height) + 2.0 * pad_y)
                    .ceil()
                    .max(ed.min_world_height);
                if (needed_h - ed.world_rect.h).abs() < 1.0 {
                    return None;
                }
                let mut r = ed.world_rect;
                let half_growth = (needed_h - r.h) * 0.5;
                let (sin, cos) = ed.rotate_deg.to_radians().sin_cos();
                r.x -= sin * half_growth;
                r.y += (cos - 1.0) * half_growth;
                r.h = needed_h;
                Some((surface_id.clone(), id.clone(), r))
            })
        else {
            return;
        };
        if !self.edgeless_revalidate_label_edit(Some(window), cx) {
            return;
        }
        if let Some(ed) = self.edgeless.authoring.label_editor_mut() {
            ed.world_rect = new_rect;
        }
        let now_ms = self.now_ms(cx) as u64;
        let xywh = PageDocSession::format_xywh([
            new_rect.x as f64,
            new_rect.y as f64,
            new_rect.w as f64,
            new_rect.h as f64,
        ]);
        let commit = self.page_mut().ok().and_then(|page| {
            page.set_surface_element_field(
                &surface_id,
                &id,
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

    /// Refresh an open `EdgelessLabelEditor` from the latest snapshot after a remote update,
    /// resolving its `RelativePosition` selection and preedit anchors so the local caret and
    /// active composition track remote insertions.
    pub(crate) fn edgeless_refresh_label_editor_from_snapshot(&mut self) {
        let Some(target) = self
            .edgeless
            .authoring
            .label_editor()
            .map(|ed| ed.target.clone())
        else {
            return;
        };
        let Some(latest) = self.edgeless_label_text(&target).cloned() else {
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
        if let Some(ed) = self.edgeless.authoring.label_editor_mut() {
            ed.reconcile_input(anchored);
            ed.delta = latest.delta;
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
