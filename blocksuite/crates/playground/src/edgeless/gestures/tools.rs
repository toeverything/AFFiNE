//! Canvas tools that act on one press or one key: the eraser release, mind map placement, the
//! linked document picker, and the shared move of items by a world delta.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use blocksuite_editor::{edgeless::LinkPickerRow, inline_input::Utf16ImeBuffer};
use blocksuite_playground_doc::{
    DocError, DocResult,
    fractional_index::generate_key_between,
    read::{MindmapLayoutType, MindmapNodeDetail, MindmapStyle, SurfaceMindmap},
    schema::{ConnectorEndpointSpec, MindmapNodeSpec, SurfaceElementSpec},
    session::PageDocSession,
};
use ui::{AnyElement, Bounds, ClipboardItem, Context, Pixels, Point, Size, UTF16Selection, Window};
use y_octo::{Any, SessionValue};

use crate::{PlaygroundView, block_flow::FlowRect, directory::DocQueryRequest, theme::Palette};

use super::{
    DragItemInitial, EdgelessLinkPickerHost, EdgelessTool, LINK_PICKER_LIMIT, LinkPicker,
    SpatialItemKind, build_link_picker, next_index_after, next_spatial_index,
};

/// Write `item` moved by `(dx, dy)`: blocks and plain elements move their frame, a connector
/// moves its free ends and its label, and a group follows its members.
pub(in crate::edgeless) fn write_item_delta(
    page: &mut PageDocSession,
    item: &DragItemInitial,
    (dx, dy): (f64, f64),
    now_ms: u64,
) -> DocResult {
    let r = item.rect;
    let xywh = [
        f64::from(r.x) + dx,
        f64::from(r.y) + dy,
        f64::from(r.w),
        f64::from(r.h),
    ];
    if item.kind.is_block() {
        return page.set_block_xywh(&item.id, xywh, now_ms).map(drop);
    }
    let Some(surface_id) = &item.surface_id else {
        return Ok(());
    };
    match item.kind {
        SpatialItemKind::Group => Ok(()),
        SpatialItemKind::Connector => {
            for (_, end) in [
                ("source", &item.connector_source),
                ("target", &item.connector_target),
            ] {
                if let Some((None, Some([x, y]))) = end
                    && (!(x + dx).is_finite() || !(y + dy).is_finite())
                {
                    return Err(blocksuite_playground_doc::DocError::InvalidState(
                        "non-finite connector endpoint coordinate".into(),
                    ));
                }
            }
            if let Some([lx, ly, lw, lh]) = item.connector_label_xywh
                && ![lx + dx, ly + dy, lw, lh].iter().all(|v| v.is_finite())
            {
                return Err(blocksuite_playground_doc::DocError::InvalidState(
                    "non-finite connector label xywh".into(),
                ));
            }
            for (field, end) in [
                ("source", &item.connector_source),
                ("target", &item.connector_target),
            ] {
                if let Some((None, Some([x, y]))) = end {
                    let point = ConnectorEndpointSpec::point(x + dx, y + dy).to_any();
                    page.set_surface_element_field(
                        surface_id,
                        &item.id,
                        field,
                        SessionValue::Any(point),
                        now_ms,
                    )?;
                }
            }
            if let Some([lx, ly, lw, lh]) = item.connector_label_xywh {
                let label = [lx + dx, ly + dy, lw, lh].map(|v| Any::Float64(v.into()));
                page.set_surface_element_field(
                    surface_id,
                    &item.id,
                    "labelXYWH",
                    SessionValue::Any(Any::Array(label.to_vec())),
                    now_ms,
                )?;
            }
            Ok(())
        }
        _ => {
            let formatted = PageDocSession::try_format_xywh(xywh)?;
            page.set_surface_element_field(
                surface_id,
                &item.id,
                "xywh",
                SessionValue::Any(Any::String(formatted)),
                now_ms,
            )
            .map(drop)
        }
    }
}

impl PlaygroundView {
    /// Release of an eraser drag: delete what it crossed in one undo step.
    pub(in crate::edgeless) fn edgeless_commit_erase(
        &mut self,
        targets: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let targets: BTreeSet<String> = targets.into_iter().collect();
        self.edgeless_delete_ids(&targets, cx);
        self.edgeless
            .authoring
            .selection
            .retain(|id| !targets.contains(id));
        cx.notify();
    }

    /// Place the `0.27.5` toolbar mind map (`getMindmapRender`): a `Mind Map` root and three
    /// `Text` children, the root centered on the press, in one undo step. The root becomes the
    /// selection and the tool goes back to Select.
    pub(super) fn edgeless_place_mindmap(
        &mut self,
        style: MindmapStyle,
        (wx, wy): (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() {
            return;
        }
        let (x, center_y) = (f64::from(wx), f64::from(wy));
        let ids: [String; 5] = std::array::from_fn(|_| self.fresh_block_id());
        let Ok(first_index) = self.snapshot.as_deref().map_or_else(
            || next_index_after(None),
            |s| next_spatial_index(s, &self.edgeless_runtime.surface_cards),
        ) else {
            return;
        };
        let child_w = super::measure_mindmap_child_width("Text", window.text_system());
        let layout_type = self.edgeless.authoring.props.resolved().mindmap.layout_type;
        let now = self.now_ms(cx) as u64;
        let Ok(page) = self.page_mut() else {
            return;
        };
        let [mindmap_id, root_id, c1, c2, c3] = &ids;
        let edit = |page: &mut PageDocSession| -> DocResult {
            let surface = page.ensure_surface_block(now)?;
            let key = |prev: Option<&str>| {
                generate_key_between(prev, None).map_err(DocError::InvalidState)
            };
            let mut index = first_index.clone();
            let mut next_shape_index = || -> DocResult<String> {
                let current = index.clone();
                index = key(Some(&current))?;
                Ok(current)
            };
            let frames = super::add_default_mindmap_shapes(
                page,
                &surface,
                [root_id.as_str(), c1.as_str(), c2.as_str(), c3.as_str()],
                (x, center_y),
                child_w,
                style,
                &mut next_shape_index,
                now,
            )?;
            let k0 = key(None)?;
            let k1 = key(Some(&k0))?;
            let k2 = key(Some(&k1))?;
            let children = [
                (root_id, &k0, None),
                (c1, &k0, Some(root_id)),
                (c2, &k1, Some(root_id)),
                (c3, &k2, Some(root_id)),
            ]
            .map(|(id, index, parent)| {
                let spec = MindmapNodeSpec {
                    index: index.clone(),
                    parent: parent.cloned(),
                    collapsed: false,
                };
                (id.clone(), spec)
            });
            page.add_surface_element(
                &surface,
                mindmap_id.as_str(),
                &index,
                SurfaceElementSpec::Mindmap {
                    seed: 23,
                    layout_type: layout_type as i32,
                    style: style as i32,
                    children: children.to_vec(),
                },
                now,
            )?;
            if layout_type == MindmapLayoutType::Right {
                return Ok(());
            }
            let tree = SurfaceMindmap {
                layout_type,
                style,
                nodes: children
                    .iter()
                    .map(|(id, spec)| {
                        let detail = MindmapNodeDetail {
                            index: spec.index.clone(),
                            parent: spec.parent.clone(),
                            collapsed: false,
                        };
                        (id.clone(), detail)
                    })
                    .collect(),
            };
            let rects = children
                .iter()
                .zip(frames)
                .map(|((id, _), frame)| (id.clone(), frame))
                .collect();
            for (id, xywh) in super::compute_relayout_xywh(&tree, &rects, &BTreeMap::new()) {
                let formatted = PageDocSession::try_format_xywh(xywh)?;
                page.set_surface_element_field(
                    &surface,
                    &id,
                    "xywh",
                    SessionValue::Any(Any::String(formatted)),
                    now,
                )?;
            }
            Ok(())
        };
        if let Ok(Some(commit)) = page.structural_edit(now, edit) {
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless.authoring.selection = BTreeSet::from([root_id.clone()]);
        }
        self.edgeless_select_tool(EdgelessTool::Select, window, cx);
    }

    pub(crate) fn has_edgeless_link_picker(&self) -> bool {
        self.mode == crate::PlaygroundMode::Edgeless
            && self.edgeless.authoring.link_picker.is_some()
    }

    pub(in crate::edgeless) fn edgeless_open_link_picker_with_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() {
            return;
        }
        self.edgeless_commit_inline_edit(window, cx);
        self.edgeless_open_link_picker(cx);
        self.editor_focus.focus(window, cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
    }

    pub(crate) fn edgeless_close_link_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.edgeless.authoring.link_picker.take().is_none() {
            return false;
        }
        self.editor_focus.focus(window, cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        true
    }

    /// Open the linked document picker (`Link` tool or the canvas `@` key).
    pub(in crate::edgeless) fn edgeless_open_link_picker(&mut self, cx: &mut Context<Self>) {
        if self.is_edgeless_write_readonly() {
            return;
        }
        self.dismiss_edgeless_element_popovers();
        let now_ms = self.now_ms(cx);
        self.edgeless.authoring.shape_picker_open = false;
        if let Some(presence) = self.edgeless_shape_picker_presence.as_mut() {
            presence.close(now_ms);
        }
        if matches!(
            self.edgeless.authoring.tool,
            EdgelessTool::Shape(_) | EdgelessTool::Mindmap(_)
        ) {
            self.set_edgeless_authoring_tool(EdgelessTool::Select);
        }
        let intent_id = loop {
            let candidate = format!("edgeless-at-{}", self.fresh_block_id());
            if !self.doc_directory().has_create_intent(&candidate) {
                break candidate;
            }
        };
        self.edgeless.authoring.link_picker = Some(LinkPicker {
            can_create: !self.is_edgeless_write_readonly(),
            intent_id: Some(intent_id),
            ..LinkPicker::default()
        });
        self.edgeless_query_link_picker(cx);
    }

    /// Run the picker filter again through the document directory, leaving out this document.
    pub(super) fn edgeless_query_link_picker(&mut self, cx: &mut Context<Self>) {
        let Some(query) = self
            .edgeless
            .authoring
            .link_picker
            .as_ref()
            .map(LinkPicker::query)
        else {
            return;
        };
        let current = self.page_id.clone();
        let docs = self
            .query_linked_docs(&DocQueryRequest::new(query, LINK_PICKER_LIMIT + 1))
            .map(|page| page.items)
            .unwrap_or_default()
            .into_iter()
            .filter(|m| current.as_deref() != Some(m.doc.id.as_str()))
            .take(LINK_PICKER_LIMIT)
            .map(|m| m.doc)
            .collect();
        let can_create = !self.is_edgeless_write_readonly();
        if let Some(picker) = self.edgeless.authoring.link_picker.as_mut() {
            picker.docs = docs;
            picker.can_create = can_create;
            picker.selected = 0;
            picker.clamp_selection();
            picker.scroll_y = 0.0;
        }
        cx.notify();
    }

    /// Edit the filter field of the open link picker, and filter the list again when the text
    /// it shows changed (a composition included).
    pub(crate) fn edgeless_link_picker_input<R>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Utf16ImeBuffer) -> R,
    ) {
        let Some(picker) = self.edgeless.authoring.link_picker.as_mut() else {
            return;
        };
        let before = picker.query();
        f(&mut picker.input);
        if picker.query() != before {
            self.edgeless_query_link_picker(cx);
        }
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
    }

    /// Paste into the filter field: the lines of the text join into one line.
    pub(crate) fn edgeless_link_picker_paste(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(text) = item.text() {
            let line = text.lines().map(str::trim).collect::<Vec<_>>().join(" ");
            self.edgeless_link_picker_input(window, cx, |q| q.replace(None, line.trim()));
        }
    }

    /// The filter field of the open link picker, as the platform input handler reads it.
    pub(crate) fn edgeless_link_picker_query(&self) -> Option<&Utf16ImeBuffer> {
        self.edgeless
            .authoring
            .link_picker
            .as_ref()
            .map(|p| &p.input)
    }

    pub(crate) fn edgeless_link_picker_len(&self) -> Option<usize> {
        Some(
            self.edgeless_link_picker_query()?
                .display_text()
                .encode_utf16()
                .count(),
        )
    }

    pub(crate) fn edgeless_link_picker_text_for_range(
        &self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
    ) -> Option<String> {
        let (text, covered) = self.edgeless_link_picker_query()?.text_for_range(range);
        *adjusted = Some(covered);
        Some(text)
    }

    pub(crate) fn edgeless_link_picker_selection(&self) -> Option<UTF16Selection> {
        let (range, reversed) = self.edgeless_link_picker_query()?.shown_selection();
        Some(UTF16Selection { range, reversed })
    }

    /// The filter field in window coordinates: input method candidates open under it.
    pub(crate) fn edgeless_link_picker_field(&self, window: &Window) -> Option<Bounds<Pixels>> {
        self.edgeless.authoring.link_picker.as_ref()?;
        let (origin, size) = self.canvas_rect(window);
        Some(LinkPicker::query_rect(f32::from(size.width)).bounds(origin))
    }

    /// The caret of the filter field for a point inside the field, `None` elsewhere.
    pub(crate) fn edgeless_link_picker_index_for_point(
        &self,
        point: Point<Pixels>,
        window: &Window,
    ) -> Option<usize> {
        let field = self.edgeless_link_picker_field(window)?;
        if !field.contains(&point) {
            return None;
        }
        let (range, reversed) = self.edgeless_link_picker_query()?.shown_selection();
        Some(if reversed { range.start } else { range.end })
    }

    /// The open picker and its screen rectangle, laid over the creation toolbar.
    pub(in crate::edgeless) fn edgeless_link_picker_layer(
        &self,
        viewport: Size<Pixels>,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, FlowRect)> {
        let picker = self.edgeless.authoring.link_picker.as_ref()?;
        Some(build_link_picker(
            picker,
            f32::from(viewport.width),
            f32::from(viewport.height),
            palette,
            self.theme,
            self.locale,
            cx,
        ))
    }
}

impl EdgelessLinkPickerHost for PlaygroundView {
    fn edgeless_link_picker_scroll(&mut self, scroll_y: f32, cx: &mut Context<Self>) {
        if let Some(picker) = self.edgeless.authoring.link_picker.as_mut() {
            picker.scroll_y = scroll_y;
            picker.reveal_selected = false;
            cx.notify();
        }
    }

    /// Insert a card of the canvas card view for the chosen row at the viewport center
    /// (`insertEmbedCard`) in one undo step, creating a new Page or Edgeless document first
    /// when a creation row is picked, select it, and close the picker.
    fn edgeless_link_picker_choose(
        &mut self,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_edgeless_write_readonly() {
            self.edgeless_close_link_picker(window, cx);
            return;
        }
        let Some((picked_row, can_create, query, intent_id)) =
            self.edgeless.authoring.link_picker.as_ref().map(|picker| {
                (
                    picker.rows().get(row).cloned(),
                    picker.can_create,
                    picker.query(),
                    picker.intent_id.clone(),
                )
            })
        else {
            return;
        };
        let (doc_id, created_intent) = match picked_row {
            Some(LinkPickerRow::Doc { id, .. }) => (id, None),
            Some(ref mode_row @ (LinkPickerRow::CreatePage | LinkPickerRow::CreateEdgeless)) => {
                if !can_create {
                    self.edgeless_close_link_picker(window, cx);
                    return;
                }
                let (mode, intent) = if *mode_row == LinkPickerRow::CreateEdgeless {
                    (
                        crate::directory::EditorDocMode::Edgeless,
                        intent_id.map(|id| format!("{id}-edgeless")),
                    )
                } else {
                    (crate::directory::EditorDocMode::Page, intent_id)
                };
                let trimmed = query.trim();
                let title = if trimmed.is_empty() {
                    "Untitled"
                } else {
                    trimmed
                };
                if intent
                    .as_deref()
                    .is_some_and(|id| self.doc_directory().is_create_intent_linked(id))
                {
                    self.edgeless_close_link_picker(window, cx);
                    return;
                }
                let Ok(summary) = self.create_linked_doc(title, mode, intent.as_deref()) else {
                    return;
                };
                (summary.id.as_str().to_owned(), intent)
            }
            None => {
                self.edgeless_close_link_picker(window, cx);
                return;
            }
        };
        let (vp_w, vp_h) = self.edgeless_viewport_size();
        let visible = self
            .edgeless
            .camera
            .visible_world_bounds(ui::size(ui::px(vp_w), ui::px(vp_h)));
        let (cx_w, cy_w) = visible.center();
        let (spec, (w, h)) = self.doc_canvas_view().card(&doc_id);
        let (w, h) = (f64::from(w), f64::from(h));
        let xywh = [f64::from(cx_w) - w / 2.0, f64::from(cy_w) - h / 2.0, w, h];
        let Ok(index) = self.snapshot.as_deref().map_or_else(
            || next_index_after(None),
            |s| next_spatial_index(s, &self.edgeless_runtime.surface_cards),
        ) else {
            return;
        };
        let card = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        let Ok(page) = self.page_mut() else {
            return;
        };
        let edit = |page: &mut PageDocSession| -> DocResult {
            let surface = page.ensure_surface_block(now)?;
            page.add_block(&card, spec.clone(), Some(&surface), None, now)?;
            page.set_block_xywh(&card, xywh, now)?;
            page.set_block_index(&card, &index, now).map(drop)
        };
        if let Ok(Some(commit)) = page.structural_edit(now, edit) {
            if let Some(id) = created_intent.as_deref() {
                self.doc_directory_mut().mark_create_intent_linked(id);
            }
            self.did_edgeless_doc_commit(commit, cx);
            self.edgeless.authoring.selection = BTreeSet::from([card]);
            self.edgeless_close_link_picker(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use blocksuite_playground_doc::read::SurfaceElementKind;
    use ui::{Context, Modifiers, PlatformInputHandler, PlatformWindow, Window};

    use crate::{
        PlaygroundMode, PlaygroundView,
        edgeless::{
            edgeless_canvas_media_tests::{click, keystroke},
            edgeless_toolbar_tests::{ToolbarView, start_edgeless_toolbar_view},
            find_surface_element,
        },
    };

    const LINK_BUTTON: &str = "chrome.edgeless_toolbar.link";

    fn update<R>(
        (platform, app, win, hw): &ToolbarView,
        f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> R,
    ) -> R {
        let result = app.update(|cx| win.update(cx, f)).unwrap();
        platform.run_until_parked();
        hw.request_frame();
        result
    }

    fn toolbar_click((platform, app, win, hw): &ToolbarView, id: &str) {
        click(app, *win, hw, platform, id);
    }

    fn ime((platform, _, _, hw): &ToolbarView, f: impl FnOnce(&mut PlatformInputHandler)) {
        hw.request_frame();
        let mut window = hw.clone();
        let mut handler = window.take_input_handler().expect("editor input handler");
        f(&mut handler);
        window.set_input_handler(handler);
        platform.run_until_parked();
        hw.request_frame();
    }

    #[test]
    fn link_picker_replaces_the_platform_utf16_selection() {
        let view = start_edgeless_toolbar_view();
        toolbar_click(&view, LINK_BUTTON);
        ime(&view, |input| {
            input.replace_text_in_range(None, "东京都");
            input.set_selected_text_range(1..2);
            assert_eq!(input.selected_text_range(false).unwrap().range, 1..2);
            input.replace_and_mark_text_in_range(None, "海", None);
            assert_eq!(input.marked_text_range(), Some(1..2));
            input.unmark_text();
            assert_eq!(
                input.text_for_range(0..3, &mut None).as_deref(),
                Some("东海都")
            );
        });
    }

    #[test]
    fn leaving_edgeless_closes_the_picker_and_restores_page_ime_input() {
        let view = start_edgeless_toolbar_view();
        toolbar_click(&view, LINK_BUTTON);
        ime(&view, |input| {
            input.replace_and_mark_text_in_range(None, "query", None);
        });
        update(&view, |v, _, cx| {
            v.set_mode_immediate(PlaygroundMode::Page, cx);
            assert!(v.edgeless.authoring.link_picker.is_none());
        });
        toolbar_click(&view, "page.block.note-p2");
        ime(&view, |input| {
            input.set_selected_text_range(0..0);
            input.replace_and_mark_text_in_range(None, "海", None);
            assert_eq!(input.marked_text_range(), Some(0..1));
            input.replace_text_in_range(None, "海");
            assert_eq!(
                input.text_for_range(0..6, &mut None).as_deref(),
                Some("海First")
            );
        });
    }

    #[test]
    fn window_escape_cancels_picker_composition_then_closes_without_deselecting() {
        let view = start_edgeless_toolbar_view();
        let selection = BTreeSet::from(["shape-a".to_owned(), "shape-b".to_owned()]);
        update(&view, |v, w, cx| {
            v.edgeless_set_selection(selection.clone(), cx);
            v.editor_focus.focus(w, cx);
        });
        let (platform, app, win, hw) = &view;
        keystroke(app, *win, hw, platform, "@", Modifiers::default());
        ime(&view, |input| {
            input.replace_and_mark_text_in_range(None, "nihon", None);
            assert_eq!(input.marked_text_range(), Some(0..5));
        });
        for picker_open in [true, false] {
            keystroke(app, *win, hw, platform, "escape", Modifiers::default());
            update(&view, |v, _, _| {
                assert_eq!(v.edgeless.authoring.link_picker.is_some(), picker_open);
                assert_eq!(v.edgeless.authoring.selection, selection);
            });
            if picker_open {
                ime(&view, |input| {
                    assert_eq!(input.marked_text_range(), None);
                    assert_eq!(input.text_length_utf16(), Some(0));
                });
            }
        }
    }

    #[test]
    fn toolbar_link_commits_inline_composition_and_focuses_picker_input() {
        let view = start_edgeless_toolbar_view();
        update(&view, |v, w, cx| {
            assert!(v.edgeless_begin_inline_edit("shape-a", w, cx));
        });
        ime(&view, |input| {
            input.set_selected_text_range(0..7);
            input.replace_and_mark_text_in_range(None, "海", None);
            assert_eq!(input.marked_text_range(), Some(0..1));
        });
        toolbar_click(&view, LINK_BUTTON);
        update(&view, |v, w, _| {
            assert!(v.edgeless.authoring.inline_edit.is_none());
            assert!(v.editor_focus.is_focused(w));
            let snapshot = v.snapshot.as_deref().unwrap();
            let (_, shape) = find_surface_element(snapshot, "shape-a").unwrap();
            let SurfaceElementKind::Shape(shape) = &shape.kind else {
                panic!("expected shape-a to be a shape");
            };
            assert_eq!(shape.text.plain, "海");
        });
        ime(&view, |input| {
            input.replace_text_in_range(None, "日本");
            assert_eq!(
                input.text_for_range(0..2, &mut None).as_deref(),
                Some("日本")
            );
        });
    }
}
