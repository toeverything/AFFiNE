//! Double-click inline rich-text & IME editing for Edgeless shapes, connectors, text, frames, and notes.

mod link_field;
mod rich_label;
#[cfg(test)]
mod tests;

pub(super) use rich_label::label_format_shortcut;

#[cfg(test)]
use super::{
    edgeless_canvas_media_tests::{frame, keystroke},
    edgeless_toolbar_tests::start_edgeless_toolbar_view,
};

use std::rc::Rc;

use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot, SurfaceElementKind},
    session::PageDocSession,
};
use ui::{Bounds, Context, Pixels, Window, point, px, size};
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundView,
    block_flow::{FlowLayout, FlowRect},
    editor_session::{DocPoint, DocumentSelection},
    overlays::OverlayScreenTransform,
};

use super::{
    EdgelessInlineEdit, EdgelessLabelEditor, LabelSplice, LabelTarget, NOTE_CARD_PADDING,
    SpatialItemKind, WorldRect,
    connector_edit::{connector_label_anchor_point, measure_connector_label_xywh},
    find_block, find_surface_element, layout_label_editor_paragraph, prop_bool,
    rotate_point_around, utf16_len,
};

pub(super) fn shape_label_style(
    s: &blocksuite_playground_doc::read::SurfaceShape,
) -> super::ShapeTextStyle {
    super::ShapeTextStyle {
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

    /// Commit and exit any active Edgeless inline edit (label or spatial block).
    pub fn edgeless_commit_inline_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edgeless_commit_inline_edit_inner(Some(window), cx);
    }

    pub(crate) fn edgeless_commit_inline_edit_inner(
        &mut self,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            self.edgeless.authoring.inline_edit,
            Some(EdgelessInlineEdit::Label(_))
        ) {
            if let Some(w) = window.as_deref_mut()
                && let Some(editor) = self.edgeless.authoring.label_editor_mut()
            {
                editor.close_link_field();
                self.edgeless_restore_label_focus(None, w, cx);
            }
            self.edgeless_flush_label_edit(window.as_deref(), cx);
            if let Some(w) = window {
                w.notify_text_input_changed(&self.editor_focus);
            }
            cx.notify();
            return;
        }
        let Some((block_id, is_note)) = self
            .edgeless
            .authoring
            .editing_spatial_block()
            .map(|(id, note)| (id.to_owned(), note))
        else {
            return;
        };
        let discard_preedit = window.is_none() && self.editor.preedit.is_some();
        if let Some(w) = window.as_deref_mut() {
            self.commit_active_preedit(w, cx);
        } else if discard_preedit {
            self.editor.preedit = None;
            self.dirty_text = None;
            self.doc_rev += 1;
        }
        self.edgeless.authoring.inline_edit = None;
        if !is_note && !discard_preedit {
            let now = self.now_ms(cx) as u64;
            if let Some(commit) = self.page_mut().ok().and_then(|page| {
                page.remove_empty_edgeless_text(&block_id, now)
                    .ok()
                    .flatten()
            }) {
                self.edgeless.authoring.selection.remove(&block_id);
                self.did_edgeless_doc_commit(commit, cx);
            }
        }
        self.clear_active_note_overlays(window.as_deref_mut(), cx);
        self.announce_selection(cx);
        if let Some(w) = window {
            w.notify_text_input_changed(&self.editor_focus);
        }
        cx.notify();
    }

    /// Open inline editing on an Edgeless item (Note, EdgelessText, Shape, Connector, SurfaceText, or Frame).
    pub fn edgeless_begin_inline_edit(
        &mut self,
        item_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.edgeless_begin_inline_edit_at(item_id, None, window, cx)
    }

    /// Open inline editing on an Edgeless item, placing the caret at `world_pos` when given.
    pub fn edgeless_begin_inline_edit_at(
        &mut self,
        item_id: &str,
        world_pos: Option<(f32, f32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        self.edgeless_readonly_selection_target = None;
        self.edgeless_commit_inline_edit(window, cx);
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        let Some(info) = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|i| i.id == item_id)
            .cloned()
        else {
            return false;
        };
        if info.locked {
            return false;
        }
        match info.kind {
            SpatialItemKind::Note | SpatialItemKind::EdgelessText => {
                let is_note = info.kind == SpatialItemKind::Note;
                if is_note {
                    self.expand_page_note_for_edit(item_id, &snapshot, cx);
                }
                let clicked_pt = world_pos.and_then(|(wx, wy)| {
                    let (cx_w, cy_w) = info.rect.center();
                    let (lx, ly) = rotate_point_around(wx, wy, cx_w, cy_w, -info.rotate_deg);
                    let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
                    let flow_x = (lx - info.rect.x) / info.scale - pad;
                    let flow_y = (ly - info.rect.y) / info.scale - pad;
                    let layout = self.edgeless.cached_block_layout(item_id, is_note)?;
                    Self::hit_test_flow_layout(&layout, flow_x, flow_y)
                });
                let fallback_pt = || {
                    find_block(&snapshot, item_id).and_then(|node| {
                        let mut blocks = node.walk().filter_map(|n| {
                            crate::editor_session::text_content(n).map(|text| (&n.id, text))
                        });
                        if !is_note && world_pos.is_none() {
                            let (id, text) = blocks.last()?;
                            Some(DocPoint::new(id, text.encode_utf16().count() as u64))
                        } else {
                            blocks.next().map(|(id, _)| DocPoint::new(id, 0))
                        }
                    })
                };
                self.edgeless.authoring.selection.clear();
                self.edgeless
                    .authoring
                    .selection
                    .insert(item_id.to_string());
                self.edgeless.authoring.inline_edit = Some(EdgelessInlineEdit::SpatialBlock {
                    block_id: item_id.to_string(),
                    is_note,
                    created_new: false,
                });
                if let Some(pt) = clicked_pt.or_else(fallback_pt) {
                    self.editor.selection = Some(DocumentSelection {
                        anchor: pt.clone(),
                        focus: pt,
                    });
                }
                self.editor_focus.focus(window, cx);
                window.notify_text_input_changed(&self.editor_focus);
                cx.notify();
                true
            }
            SpatialItemKind::Shape | SpatialItemKind::Connector | SpatialItemKind::SurfaceText => {
                let Some((surface_id, el)) = find_surface_element(&snapshot, item_id) else {
                    return false;
                };
                let (target, initial, multiline, edit_rect, shape_style) = match &el.kind {
                    SurfaceElementKind::Shape(s) => (
                        LabelTarget::Shape {
                            surface_id: surface_id.to_string(),
                            id: el.id.clone(),
                        },
                        s.text.clone(),
                        !info.in_mindmap,
                        info.rect,
                        Some(shape_label_style(s)),
                    ),
                    SurfaceElementKind::Connector(c) => {
                        let edit_rect = if let Some([lx, ly, lw, lh]) = c.label_xywh
                            && lw > 0.0
                            && lh > 0.0
                        {
                            WorldRect::new(lx as f32, ly as f32, lw as f32, lh as f32)
                        } else {
                            let p = connector_label_anchor_point(
                                &info.polyline,
                                info.rect.center(),
                                c.mode,
                                c.label_offset.distance,
                            );
                            WorldRect::new(p.0 as f32 - 60.0, p.1 as f32 - 14.0, 120.0, 28.0)
                        };
                        let ls = &c.label_style;
                        (
                            LabelTarget::Connector {
                                surface_id: surface_id.to_string(),
                                id: el.id.clone(),
                            },
                            c.text.clone(),
                            true,
                            edit_rect,
                            Some(super::ShapeTextStyle {
                                font_family: ls.font_family.clone(),
                                font_size: ls.font_size as f32,
                                font_weight: ls.font_weight.parse().unwrap_or(
                                    if ls.font_weight == "bold" {
                                        700.0
                                    } else {
                                        400.0
                                    },
                                ),
                                font_style: ls.font_style.clone(),
                                color: ls.color.clone(),
                                text_align: ls.text_align,
                                vertical_align:
                                    blocksuite_playground_doc::read::VerticalAlign::Center,
                                padding: [4.0, 8.0],
                            }),
                        )
                    }
                    SurfaceElementKind::Text(t) => (
                        LabelTarget::SurfaceText {
                            surface_id: surface_id.to_string(),
                            id: el.id.clone(),
                        },
                        t.text.clone(),
                        true,
                        info.rect,
                        Some(super::ShapeTextStyle {
                            font_family: t.font_family.clone(),
                            font_size: t.font_size as f32,
                            font_weight: t.font_weight.parse().unwrap_or(
                                if t.font_weight == "bold" {
                                    700.0
                                } else {
                                    400.0
                                },
                            ),
                            font_style: t.font_style.clone(),
                            color: t.color.clone(),
                            text_align: t.text_align,
                            vertical_align: blocksuite_playground_doc::read::VerticalAlign::Top,
                            padding: [0.0, 0.0],
                        }),
                    ),
                    _ => return false,
                };
                self.edgeless.authoring.selection.clear();
                self.edgeless
                    .authoring
                    .selection
                    .insert(item_id.to_string());
                let eff_rotate = if target.rotates_in_place() {
                    info.rotate_deg
                } else {
                    0.0
                };
                let mut label_ed = EdgelessLabelEditor::new(
                    target,
                    initial.plain,
                    edit_rect,
                    eff_rotate,
                    multiline,
                );
                label_ed.delta = initial.delta;
                self.edgeless_install_label_toolbar(&mut label_ed, cx);
                if let Some(style) = shape_style {
                    label_ed = label_ed.with_shape_style(style);
                }
                self.edgeless.authoring.inline_edit = Some(EdgelessInlineEdit::Label(label_ed));
                if info.kind == SpatialItemKind::SurfaceText
                    && let Some((wx, wy)) = world_pos
                {
                    let (origin, _) = self.canvas_rect(window);
                    let p = self
                        .edgeless
                        .camera
                        .world_to_screen(point(px(wx), px(wy)), origin);
                    if let Some((offset, _)) =
                        self.hit_label_editor_at(p.x.into(), p.y.into(), window)
                        && let Some(editor) = self.edgeless.authoring.label_editor_mut()
                    {
                        editor.select(offset..offset);
                    }
                }
                if let Ok(page) = self.page_mut() {
                    let _ = page.stop_capturing();
                }
                self.focus_edgeless_label_editor(window, cx);
                true
            }
            SpatialItemKind::SurfaceBlock => {
                use crate::overlays::{AttachmentToolbarAction, OverlayEvent};
                let block = snapshot.block(item_id);
                let params = block
                    .and_then(|node| node.props.get("prop:params"))
                    .filter(|v| v.as_object().is_some_and(|p| !p.is_empty()));
                let event = match block.map(|n| &n.content) {
                    Some(BlockContent::Image { .. }) => {
                        OverlayEvent::OpenImageLightbox(item_id.into())
                    }
                    Some(BlockContent::Attachment {
                        name, mime_type, ..
                    }) if mime_type.eq_ignore_ascii_case("application/pdf")
                        || name.to_ascii_lowercase().ends_with(".pdf") =>
                    {
                        OverlayEvent::AttachmentToolbarAction {
                            block_id: item_id.into(),
                            action: AttachmentToolbarAction::OpenViewer,
                        }
                    }
                    Some(BlockContent::Attachment { .. }) => {
                        return self.download_media_block(item_id, cx);
                    }
                    Some(BlockContent::EmbedLinkedDoc { page_id, .. }) if params.is_some() => {
                        OverlayEvent::OpenBookmarkUrl(self.canvas_linked_card_url(page_id, params))
                    }
                    Some(
                        BlockContent::EmbedLinkedDoc { page_id, .. }
                        | BlockContent::EmbedSyncedDoc { page_id, .. },
                    ) => OverlayEvent::OpenEmbedDoc {
                        page_id: page_id.clone(),
                    },
                    Some(
                        BlockContent::Bookmark { url, .. }
                        | BlockContent::ExternalEmbed { url, .. },
                    ) => OverlayEvent::OpenBookmarkUrl(url.clone()),
                    _ => return false,
                };
                self.dispatch_overlay(event, window, cx);
                true
            }
            SpatialItemKind::Frame => {
                let initial = find_block(&snapshot, item_id)
                    .and_then(|n| match &n.content {
                        BlockContent::Frame { title, .. } => Some(title.plain.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                let rect = info.title_pill_rect.unwrap_or_else(|| {
                    WorldRect::new(info.rect.x, info.rect.y - 28.0, 140.0, 24.0)
                });
                self.edgeless.authoring.selection.clear();
                self.edgeless
                    .authoring
                    .selection
                    .insert(item_id.to_string());
                let mut frame_ed = EdgelessLabelEditor::new(
                    LabelTarget::FrameTitle {
                        id: item_id.to_string(),
                    },
                    initial,
                    rect,
                    0.0,
                    false,
                );
                frame_ed.select_all();
                self.edgeless.authoring.inline_edit = Some(EdgelessInlineEdit::Label(frame_ed));
                if let Ok(page) = self.page_mut() {
                    let _ = page.stop_capturing();
                }
                self.focus_edgeless_label_editor(window, cx);
                true
            }
            _ => false,
        }
    }

    fn focus_edgeless_label_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edgeless_update_label_anchors();
        self.editor_focus.focus(window, cx);
        self.restore_software_keyboard(window);
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
    }

    /// Map a local caret `FlowRect` inside an actively edited Edgeless Note or EdgelessText
    /// to screen-space `Bounds<Pixels>` for macOS IME candidates & Web `ImeMirror`.
    pub(crate) fn edgeless_spatial_block_caret_bounds(
        &self,
        block_id: &str,
        offset: u64,
    ) -> Option<Bounds<Pixels>> {
        let (editing_id, is_note) = self.edgeless.authoring.editing_spatial_block()?;
        let info = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .find(|i| i.id == editing_id)?;
        let caret = self
            .edgeless
            .cached_block_layout(editing_id, is_note)?
            .block(block_id)?
            .caret_rect(DocPoint::new(block_id, offset).caret)?;
        let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
        let (cx_w, cy_w) = info.rect.center();
        let (rx, ry) = rotate_point_around(
            info.rect.x + (pad + caret.x) * info.scale,
            info.rect.y + (pad + caret.y) * info.scale,
            cx_w,
            cy_w,
            info.rotate_deg,
        );
        let (vp_origin, _) = self.canvas_rect_cached();
        let tl = self
            .edgeless
            .camera
            .world_to_screen(point(px(rx), px(ry)), vp_origin);
        let z = self.edgeless.camera.zoom;
        Some(Bounds::new(
            tl,
            size(
                px((caret.w * info.scale * z).max(2.0)),
                px((caret.h * info.scale * z).max(16.0)),
            ),
        ))
    }

    pub(crate) fn active_overlay_target(
        &self,
    ) -> Option<(
        Rc<PageSnapshot>,
        Rc<FlowLayout>,
        Option<OverlayScreenTransform>,
    )> {
        let target = self.active_overlay_target_with_bounds()?;
        Some((target.snapshot, target.layout, target.transform))
    }

    pub(crate) fn active_overlay_target_with_bounds(&self) -> Option<ActiveOverlayTarget> {
        let snapshot = self.snapshot.clone()?;
        match self.mode {
            crate::PlaygroundMode::Page => Some(ActiveOverlayTarget {
                snapshot,
                layout: self.flow_layout()?,
                transform: None,
                content_bounds: None,
            }),
            crate::PlaygroundMode::Edgeless => {
                let (editing_id, is_note) = self.edgeless.authoring.editing_spatial_block()?;
                let layout = self.edgeless.cached_block_layout(editing_id, is_note)?;
                let info = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|i| i.id == editing_id)?;
                let pad = if is_note { NOTE_CARD_PADDING } else { 0.0 };
                let (vp_origin, _) = self.canvas_rect_cached();
                let origin_screen = self.edgeless.camera.world_to_screen(
                    point(
                        px(info.rect.x + pad * info.scale),
                        px(info.rect.y + pad * info.scale),
                    ),
                    vp_origin,
                );
                let (cx, cy) = info.rect.center();
                let pivot_screen = self
                    .edgeless
                    .camera
                    .world_to_screen(point(px(cx), px(cy)), vp_origin);
                Some(ActiveOverlayTarget {
                    snapshot,
                    layout,
                    transform: Some(OverlayScreenTransform {
                        origin: (f32::from(origin_screen.x), f32::from(origin_screen.y)),
                        pivot: (f32::from(pivot_screen.x), f32::from(pivot_screen.y)),
                        scale: info.scale * self.edgeless.camera.zoom,
                        rotate_deg: info.rotate_deg,
                    }),
                    content_bounds: Some(FlowRect::new(
                        0.0,
                        0.0,
                        info.rect.w / info.scale - 2.0 * pad,
                        info.rect.h / info.scale - 2.0 * pad,
                    )),
                })
            }
        }
    }
}
