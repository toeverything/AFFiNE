use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::{
    DocError, DocResult,
    fractional_index::{generate_key_between, generate_n_keys_between},
    read::PageSnapshot,
};
use ui::{AnyElement, Context, Pixels, Size, Window, div, prelude::*, px};
use y_octo::{Any, SessionValue};

use super::{
    EdgelessTool, NavigatorMode, PresentationFrame, presentation_frames, presentation_mask,
};
use crate::{PlaygroundMode, PlaygroundView, theme::Palette};

pub(super) const FRAME_ORDER_ROW_HEIGHT: f32 = 30.0;
const FRAME_DRAG_THRESHOLD_PX: f32 = 4.0;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct FrameOrderDrag {
    pub(super) source_id: String,
    pub(super) start_y: f32,
    pub(super) last_x: f32,
    pub(super) last_y: f32,
    pub(super) active: bool,
    pub(super) target_slot: Option<usize>,
}

#[derive(Default)]
pub(crate) struct Presentation {
    pub(super) frames: Vec<PresentationFrame>,
    pub(super) index: usize,
    fullscreen: bool,
    on_fullscreen_change: Option<Box<dyn FnMut(bool)>>,
    revision: Option<u64>,
    viewport: Option<Size<Pixels>>,
    pub(super) mode: NavigatorMode,
    pub(super) black_background: bool,
    pub(super) hide_toolbar: bool,
    pub(super) menu: Option<Menu>,
    pub(super) frame_scroll_y: f32,
    pub(super) frame_drag: Option<FrameOrderDrag>,
    pub(super) suppress_frame_click: bool,
    pub(super) frame_list_bounds: std::rc::Rc<std::cell::Cell<Option<(f32, f32, f32, f32)>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Menu {
    Frames,
    Settings,
}

impl Presentation {
    fn update_fullscreen(&mut self, fullscreen: bool) -> bool {
        if self.fullscreen == fullscreen {
            return false;
        }
        self.fullscreen = fullscreen;
        if let Some(callback) = &mut self.on_fullscreen_change {
            callback(fullscreen);
        }
        true
    }

    pub(super) fn current(&self) -> Option<&PresentationFrame> {
        self.frames.get(self.index)
    }
}

impl PlaygroundView {
    /// Start or stop frame presentation in this Edgeless editor.
    pub fn toggle_presentation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != PlaygroundMode::Edgeless || self.snapshot.is_none() {
            return;
        }
        self.editor_focus.focus(window, cx);
        if self.edgeless.authoring.tool == EdgelessTool::Present {
            self.stop_presentation(cx);
            return;
        }

        let selected = (self.edgeless.authoring.selection.len() == 1)
            .then(|| self.edgeless.authoring.selection.first().cloned())
            .flatten();
        self.finish_inline_targets(
            crate::overlays::InlineTargetEnd::CommitPreedit,
            Some(window),
            Some(cx),
        );
        self.edgeless_commit_inline_edit(window, cx);
        self.dismiss_all_database_authoring(None, cx);
        self.reset_canvas_tool_panels();
        self.doc_panel_tab = None;
        self.overlays.close_context_menu(self.now_ms(cx));
        self.edgeless.authoring.reset_transient();
        self.edgeless.authoring.selection.clear();
        self.edgeless.authoring.quick_connect_hover = None;
        self.edgeless_readonly_selection_target = None;
        self.edgeless.drag_pan_anchor = None;
        self.edgeless_camera_transition = None;
        self.edgeless_pan_fling = None;

        let state = &mut self.edgeless_presentation;
        state.index = 0;
        state.revision = None;
        state.viewport = None;
        state.menu = None;
        self.edgeless.authoring.tool = EdgelessTool::Present;
        self.sync_presentation_frames();
        let state = &mut self.edgeless_presentation;
        if let Some(index) =
            selected.and_then(|id| state.frames.iter().position(|frame| frame.id == id))
        {
            state.index = index;
        }
        self.center_presentation_frame(self.canvas_rect(window).1);
        if self.edgeless_presentation.frames.is_empty() {
            let message = Key::EditorEdgelessPresentNoFrames.t(self.locale);
            self.show_timed_context_toast(message, cx);
        }
        cx.notify();
    }

    pub fn is_presentation_fullscreen(&self) -> bool {
        self.edgeless_presentation.fullscreen
    }

    pub fn set_on_presentation_fullscreen_change(&mut self, callback: impl FnMut(bool) + 'static) {
        self.edgeless_presentation.on_fullscreen_change = Some(Box::new(callback));
    }

    pub fn set_presentation_fullscreen(&mut self, fullscreen: bool, cx: &mut Context<Self>) {
        if (!fullscreen || self.edgeless.authoring.tool == EdgelessTool::Present)
            && self.edgeless_presentation.update_fullscreen(fullscreen)
        {
            cx.notify();
        }
    }

    /// Current presentation settings `(fill_screen, black_background, hide_toolbar)`.
    pub fn presentation_settings(&self) -> (bool, bool, bool) {
        let state = &self.edgeless_presentation;
        (
            state.mode == NavigatorMode::Fill,
            state.black_background,
            state.hide_toolbar,
        )
    }

    /// Update presentation settings and recenter immediately when presenting and mode changes.
    pub fn set_presentation_settings(
        &mut self,
        fill_screen: bool,
        black_background: bool,
        hide_toolbar: bool,
        cx: &mut Context<Self>,
    ) {
        let next_mode = if fill_screen {
            NavigatorMode::Fill
        } else {
            NavigatorMode::Fit
        };
        let state = &mut self.edgeless_presentation;
        let mode_changed = state.mode != next_mode;
        let changed = mode_changed
            || state.black_background != black_background
            || state.hide_toolbar != hide_toolbar;
        state.mode = next_mode;
        state.black_background = black_background;
        state.hide_toolbar = hide_toolbar;
        if mode_changed && self.edgeless.authoring.tool == EdgelessTool::Present {
            self.center_presentation_frame(self.canvas_rect_cached().1);
        }
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn set_edgeless_authoring_tool(&mut self, tool: EdgelessTool) {
        if self.edgeless.authoring.tool == EdgelessTool::Present {
            self.reset_presentation();
        }
        if tool != EdgelessTool::Select {
            self.edgeless.authoring.auto_complete_panel = None;
        }
        self.edgeless.authoring.tool = tool;
    }

    pub(crate) fn reset_presentation(&mut self) {
        if self.edgeless.authoring.tool == EdgelessTool::Present {
            self.edgeless.authoring.tool = if self.edgeless_readonly {
                EdgelessTool::Hand
            } else {
                EdgelessTool::Select
            };
        }
        let state = &mut self.edgeless_presentation;
        state.frames.clear();
        state.update_fullscreen(false);
        state.index = 0;
        state.revision = None;
        state.viewport = None;
        state.menu = None;
        state.frame_drag = None;
        state.suppress_frame_click = false;
    }

    pub(super) fn stop_presentation(&mut self, cx: &mut Context<Self>) {
        self.reset_presentation();
        self.edgeless.authoring.reset_transient();
        self.edgeless.drag_pan_anchor = None;
        self.edgeless_pan_fling = None;
        cx.notify();
    }

    pub(super) fn dismiss_presentation(&mut self, cx: &mut Context<Self>) -> bool {
        if self.edgeless.authoring.tool != EdgelessTool::Present {
            return false;
        }
        if self.edgeless_presentation.frame_drag.take().is_some() {
            self.edgeless_presentation.suppress_frame_click = true;
            cx.notify();
            return true;
        }
        if self.is_presentation_fullscreen() || self.edgeless_presentation.menu.is_none() {
            self.stop_presentation(cx);
        } else {
            self.close_presentation_menu(cx);
        }
        true
    }

    pub(super) fn presentation_key_down(&mut self, key: &str, cx: &mut Context<Self>) {
        match key {
            "left" => self.step_presentation(false, cx),
            "right" => self.step_presentation(true, cx),
            "space" => self.edgeless.authoring.space_pan = true,
            _ => {}
        }
    }

    fn sync_presentation_frames(&mut self) {
        let state = &mut self.edgeless_presentation;
        if state.revision == Some(self.doc_rev) {
            return;
        }
        let frames = self
            .snapshot
            .as_deref()
            .map(presentation_frames)
            .unwrap_or_default();
        let next = state
            .current()
            .and_then(|current| frames.iter().position(|frame| frame.id == current.id))
            .unwrap_or_else(|| state.index.min(frames.len().saturating_sub(1)));
        if state.current() != frames.get(next) {
            state.viewport = None;
        }
        state.index = next;
        state.frames = frames;
        state.revision = Some(self.doc_rev);
    }

    pub(crate) fn update_presentation_camera(&mut self, viewport: Size<Pixels>) {
        self.sync_presentation_frames();
        if !self.edgeless.camera_initialized
            || self.edgeless_presentation.viewport != Some(viewport)
        {
            self.center_presentation_frame(viewport);
        }
    }

    pub(super) fn center_presentation_frame(&mut self, viewport: Size<Pixels>) {
        let state = &mut self.edgeless_presentation;
        if let Some(camera) = state
            .current()
            .and_then(|frame| state.mode.camera(frame.bounds?, viewport))
        {
            self.edgeless.camera = camera;
            self.edgeless.camera_initialized = true;
            self.edgeless_camera_transition = None;
            self.edgeless_pan_fling = None;
        }
        state.viewport = Some(viewport);
    }

    pub(super) fn step_presentation(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.sync_presentation_frames();
        let state = &self.edgeless_presentation;
        if state.frames.is_empty() {
            return;
        }
        let next = if forward {
            (state.index + 1 < state.frames.len()).then_some(state.index + 1)
        } else {
            state.index.checked_sub(1)
        };
        if let Some(index) = next {
            self.jump_to_presentation_frame(index, cx);
        } else {
            let message = if forward {
                Key::EditorEdgelessPresentLastFrame
            } else {
                Key::EditorEdgelessPresentFirstFrame
            }
            .t(self.locale);
            self.show_timed_context_toast(message, cx);
            cx.notify();
        }
    }

    pub(super) fn select_presentation_frame(&mut self, id: &str, cx: &mut Context<Self>) {
        self.sync_presentation_frames();
        if let Some(index) = self
            .edgeless_presentation
            .frames
            .iter()
            .position(|frame| frame.id == id)
        {
            self.jump_to_presentation_frame(index, cx);
        }
    }

    fn jump_to_presentation_frame(&mut self, index: usize, cx: &mut Context<Self>) {
        self.sync_presentation_frames();
        if index < self.edgeless_presentation.frames.len() {
            self.edgeless_presentation.index = index;
            self.edgeless_presentation.menu = None;
            self.center_presentation_frame(self.canvas_rect_cached().1);
            cx.notify();
        }
    }

    pub(crate) fn close_presentation_menu(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.edgeless_presentation;
        let cleared_drag = state.frame_drag.take().is_some();
        state.suppress_frame_click = false;
        if state.menu.take().is_some() || cleared_drag {
            cx.notify();
        }
    }

    fn presentation_frame_drop_slot(&self, x: f32, y: f32) -> Option<usize> {
        let (left, top, width, height) = self.edgeless_presentation.frame_list_bounds.get()?;
        let inside_x = x >= left - 24.0 && x <= left + width + 24.0;
        let inside_y = y >= top && y <= top + height;
        if !(inside_x && inside_y) {
            return None;
        }
        let frame_count = self.edgeless_presentation.frames.len();
        let max_scroll = (frame_count as f32 * FRAME_ORDER_ROW_HEIGHT - height).max(0.0);
        let scroll_y = self
            .edgeless_presentation
            .frame_scroll_y
            .clamp(0.0, max_scroll);
        let rel_y = (y - top + scroll_y).max(0.0);
        Some(((rel_y / FRAME_ORDER_ROW_HEIGHT).round() as usize).min(frame_count))
    }

    pub(super) fn start_presentation_frame_drag(&mut self, source_id: &str, x: f32, y: f32) {
        if self.is_edgeless_write_readonly() {
            return;
        }
        self.edgeless_presentation.suppress_frame_click = false;
        self.edgeless_presentation.frame_drag = Some(FrameOrderDrag {
            source_id: source_id.to_string(),
            start_y: y,
            last_x: x,
            last_y: y,
            active: false,
            target_slot: None,
        });
    }

    pub(super) fn update_presentation_frame_drag(
        &mut self,
        x: f32,
        y: f32,
        cx: &mut Context<Self>,
    ) {
        let (was_active, prev_slot, now_active) = {
            let Some(drag) = self.edgeless_presentation.frame_drag.as_mut() else {
                return;
            };
            let was_active = drag.active;
            let prev_slot = drag.target_slot;
            drag.last_x = x;
            drag.last_y = y;
            if !drag.active && (y - drag.start_y).abs() >= FRAME_DRAG_THRESHOLD_PX {
                drag.active = true;
            }
            (was_active, prev_slot, drag.active)
        };
        let next_slot = now_active
            .then(|| self.presentation_frame_drop_slot(x, y))
            .flatten();
        if let Some(drag) = self.edgeless_presentation.frame_drag.as_mut() {
            drag.target_slot = next_slot;
        }
        if now_active != was_active || next_slot != prev_slot {
            cx.notify();
        }
    }

    pub(super) fn refresh_presentation_frame_drag_on_scroll(&mut self) {
        let Some((x, y)) = self
            .edgeless_presentation
            .frame_drag
            .as_ref()
            .filter(|drag| drag.active)
            .map(|drag| (drag.last_x, drag.last_y))
        else {
            return;
        };
        let slot = self.presentation_frame_drop_slot(x, y);
        if let Some(drag) = self.edgeless_presentation.frame_drag.as_mut() {
            drag.target_slot = slot;
        }
    }

    pub(super) fn finish_presentation_frame_drag(
        &mut self,
        release_pos: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.edgeless_presentation.frame_drag.take() else {
            self.edgeless_presentation.suppress_frame_click = false;
            return;
        };
        if !drag.active {
            return;
        }
        if let Some((x, y)) = release_pos
            && let Some(slot) = self.presentation_frame_drop_slot(x, y)
        {
            self.reorder_presentation_frame(&drag.source_id, slot, cx);
        }
        cx.notify();
    }

    pub(super) fn reorder_presentation_frame(
        &mut self,
        source_id: &str,
        target_slot: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_edgeless_write_readonly() {
            return false;
        }
        let Some(snapshot) = self.snapshot.as_deref() else {
            return false;
        };
        let Ok(Some(updates)) = frame_order_updates_by_slot(snapshot, source_id, target_slot)
        else {
            return false;
        };
        let now_ms = self.now_ms(cx).max(0.0) as u64;
        let commit = self
            .page_mut()
            .ok()
            .and_then(|page| {
                page.structural_edit(now_ms, |page| {
                    for (id, index) in &updates {
                        page.set_block_prop(
                            id,
                            "prop:presentationIndex",
                            SessionValue::Any(Any::String(index.clone())),
                            now_ms,
                        )?;
                    }
                    Ok(())
                })
                .ok()
            })
            .flatten();
        let Some(commit) = commit else {
            return false;
        };
        self.did_edgeless_doc_commit(commit, cx);
        self.sync_presentation_frames();
        true
    }

    pub(crate) fn presentation_controls(
        &self,
        viewport: Size<Pixels>,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let state = &self.edgeless_presentation;
        let mask = state
            .black_background
            .then(|| state.current()?.bounds)
            .flatten();
        let masks = mask
            .into_iter()
            .flat_map(|frame| presentation_mask(frame, self.edgeless.camera, viewport))
            .filter(|rect| !rect.is_empty())
            .map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.w))
                    .h(px(rect.h))
                    .bg(ui::black())
            });
        (
            div()
                .absolute()
                .inset_0()
                .children(masks)
                .into_any_element(),
            Some(self.presentation_toolbar(viewport, palette, cx)),
        )
    }
}

// Source: PresentationIcon in @blocksuite/icons 2.2.17.
pub const PRESENTATION_ICON: &[u8] = crate::theme::icons::PRESENTATION.svg.as_bytes();

fn frame_order_updates_by_slot(
    snapshot: &PageSnapshot,
    source_id: &str,
    target_slot: usize,
) -> DocResult<Option<Vec<(String, String)>>> {
    let mut frames = presentation_frames(snapshot);
    let Some(from) = frames.iter().position(|frame| frame.id == source_id) else {
        return Ok(None);
    };
    if target_slot > frames.len() || target_slot == from || target_slot == from + 1 {
        return Ok(None);
    }
    let to = target_slot - usize::from(from < target_slot);
    let frame = frames.remove(from);
    let key = |frame: &PresentationFrame| {
        snapshot
            .block(&frame.id)?
            .props
            .get("prop:presentationIndex")?
            .as_str()
            .filter(|key| !key.is_empty() && key.is_ascii())
    };
    let lower = to.checked_sub(1).and_then(|index| frames.get(index));
    let upper = frames.get(to);
    let lo = lower.and_then(key);
    let hi = upper.and_then(key);
    let updates = if (lower.is_none() || lo.is_some())
        && (upper.is_none() || hi.is_some())
        && let Ok(index) = generate_key_between(lo, hi)
    {
        vec![(frame.id, index)]
    } else {
        frames.insert(to, frame);
        generate_n_keys_between(None, None, frames.len())
            .map_err(DocError::InvalidState)?
            .into_iter()
            .zip(frames)
            .map(|(index, frame)| (frame.id, index))
            .collect()
    };
    Ok(Some(updates))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        HOME_PAGE_ID,
        edgeless::{EdgelessCamera, WorldRect},
    };
    use blocksuite_playground_doc::schema::BlockSpec;
    use ui::{KeyDownEvent, Keystroke, size};

    #[test]
    fn presentation_fit_uses_full_viewport_without_padding() {
        let bounds = WorldRect::new(0.0, 0.0, 500.0, 200.0);
        let viewport = size(px(500.0), px(200.0));
        let expected = NavigatorMode::Fit.camera(bounds, viewport).unwrap();
        assert_eq!(expected, EdgelessCamera::new(0.0, 0.0, 1.0));
        assert!(
            presentation_mask(bounds, expected, viewport)
                .into_iter()
                .all(|rect| rect.is_empty())
        );

        let (_, app, handle, hw) =
            super::super::edgeless_toolbar_tests::start_edgeless_toolbar_view();
        app.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    view.edgeless_set_selection(["frame-outer".into()], cx);
                    view.toggle_presentation(window, cx);
                    let (_, canvas_viewport) = view.canvas_rect(window);
                    let frame = view
                        .edgeless_presentation
                        .current()
                        .and_then(|frame| frame.bounds)
                        .unwrap();
                    assert_eq!(
                        view.edgeless_camera(),
                        NavigatorMode::Fit.camera(frame, canvas_viewport).unwrap()
                    );
                })
                .unwrap();
        });
        hw.request_frame();
        app.update(|cx| {
            handle
                .update(cx, |view, window, _| {
                    let (_, canvas_viewport) = view.canvas_rect(window);
                    let frame = view
                        .edgeless_presentation
                        .current()
                        .and_then(|frame| frame.bounds)
                        .unwrap();
                    assert_eq!(
                        view.edgeless_camera(),
                        NavigatorMode::Fit.camera(frame, canvas_viewport).unwrap()
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn presentation_exits_fullscreen_when_readonly_tool_or_view_changes() {
        use std::{cell::RefCell, rc::Rc};

        type Exit = fn(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>);
        let cases: [(_, _, Exit); 7] = [
            ("host read-only", EdgelessTool::Hand, |view, _, cx| {
                view.set_readonly_immediate(true, cx);
            }),
            (
                "Edgeless read-only",
                EdgelessTool::Hand,
                |view, window, cx| {
                    view.set_edgeless_readonly(true, window, cx);
                },
            ),
            (
                "Tablet form factor",
                EdgelessTool::Hand,
                |view, window, cx| {
                    view.set_form_factor(crate::FormFactor::Tablet, window, cx);
                },
            ),
            ("Select tool", EdgelessTool::Select, |view, window, cx| {
                view.edgeless_select_tool(EdgelessTool::Select, window, cx);
            }),
            ("Draw Connector", EdgelessTool::Connector, |view, _, cx| {
                view.apply_edgeless_element_action(
                    super::super::EdgelessElementAction::DrawConnector,
                    cx,
                );
            }),
            ("Page switch", EdgelessTool::Select, |view, window, cx| {
                view.switch_active_page(HOME_PAGE_ID, Some(window), false, cx);
            }),
            ("Page mode", EdgelessTool::Select, |view, _, cx| {
                view.set_mode_immediate(PlaygroundMode::Page, cx);
                assert_eq!(view.mode, PlaygroundMode::Page);
            }),
        ];
        let (_, app, handle, _) =
            super::super::edgeless_toolbar_tests::start_edgeless_toolbar_view();
        assert!(
            app.update(|cx| {
                handle.update(cx, |view, window, cx| {
                    let events = Rc::new(RefCell::new(Vec::new()));
                    let captured = Rc::clone(&events);
                    view.set_on_presentation_fullscreen_change(move |fullscreen| {
                        captured.borrow_mut().push(fullscreen);
                    });
                    for (name, tool, exit) in cases {
                        view.set_readonly_immediate(false, cx);
                        view.set_form_factor(crate::FormFactor::Desktop, window, cx);
                        view.toggle_presentation(window, cx);
                        view.set_presentation_fullscreen(true, cx);
                        assert!(view.is_presentation_fullscreen(), "{name}");
                        exit(view, window, cx);
                        assert_eq!(view.edgeless.authoring.tool, tool, "{name}");
                        assert!(!view.is_presentation_fullscreen(), "{name}");
                        assert_eq!(*events.borrow(), [true, false], "{name}");
                        events.borrow_mut().clear();
                    }
                })
            })
            .is_ok()
        );
    }

    #[test]
    fn presentation_uses_selected_frame_and_navigates_in_order_without_writes() {
        let (_, app, handle, hw) =
            super::super::edgeless_toolbar_tests::start_edgeless_toolbar_view();
        app.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    view.edit_document(cx, |doc| {
                        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
                        for (id, title, index, geometry) in [
                            ("later", "Later", Some("a1"), "[1200,0,600,400]"),
                            ("earlier", "Earlier", Some("Zz"), "[0,500,800,300]"),
                            (
                                "legacy-first",
                                "First legacy",
                                Some(""),
                                "[1000,500,600,400]",
                            ),
                            ("legacy-last", "Last legacy", None, "[1000,1000,600,400]"),
                        ] {
                            page.add_block(
                                id,
                                BlockSpec::Frame {
                                    title: title.into(),
                                    xywh: Some(geometry.into()),
                                    presentation_index: index.map(str::to_string),
                                },
                                Some("surf"),
                                None,
                                100,
                            )
                            .unwrap();
                            if index.is_none() {
                                page.set_block_prop(
                                    id,
                                    "prop:presentationIndex",
                                    y_octo::SessionValue::Any(y_octo::Any::Null),
                                    101,
                                )
                                .unwrap();
                            }
                        }
                    });
                    view.edgeless_set_selection(["later".to_string()], cx);
                    view.toggle_presentation(window, cx);
                    let revision = view.doc_rev;
                    let state = &view.edgeless_presentation;
                    let ids: Vec<_> = state.frames.iter().map(|frame| frame.id.as_str()).collect();
                    assert_eq!(
                        ids,
                        [
                            "earlier",
                            "frame-outer",
                            "later",
                            "frame-empty",
                            "legacy-first",
                            "legacy-last"
                        ]
                    );
                    assert_eq!(state.index, 2);
                    let (_, viewport) = view.canvas_rect(window);
                    assert_eq!(
                        view.edgeless_camera().viewport_center_world(viewport),
                        (1500.0, 200.0)
                    );
                    let key = |name| KeyDownEvent {
                        keystroke: Keystroke::parse(name).unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    for (name, index, toast) in [
                        ("right", 3, None),
                        ("right", 4, None),
                        ("right", 5, None),
                        ("right", 5, Some("You have reached the last frame")),
                        ("left", 4, None),
                        ("left", 3, None),
                        ("left", 2, None),
                        ("left", 1, None),
                        ("left", 0, None),
                        ("left", 0, Some("You have reached the first frame")),
                    ] {
                        assert!(view.edgeless_key_down(&key(name), window, cx));
                        let state = &view.edgeless_presentation;
                        assert_eq!(state.index, index);
                        if let Some(message) = toast {
                            assert_eq!(view.overlays.context_toast_message(), Some(message));
                        }
                        let bounds = state.current().unwrap().bounds.unwrap();
                        let (actual_x, actual_y) =
                            view.edgeless_camera().viewport_center_world(viewport);
                        let (x, y) = bounds.center();
                        assert!((actual_x - x).abs() < 0.001 && (actual_y - y).abs() < 0.001);
                    }
                    view.edgeless_presentation.menu = Some(Menu::Settings);
                    assert!(view.dismiss_transient_on_escape(&key("escape"), window, cx));
                    assert_eq!(view.edgeless.authoring.tool, EdgelessTool::Present);
                    assert!(view.edgeless_presentation.menu.is_none());
                    assert!(view.dismiss_transient_on_escape(&key("escape"), window, cx));
                    assert_eq!(view.edgeless.authoring.tool, EdgelessTool::Select);
                    assert_eq!(view.doc_rev, revision);
                })
                .unwrap();
        });
        hw.request_frame();
    }

    #[test]
    fn legacy_indices_control_the_starting_camera_and_right_arrow() {
        let (_, app, handle, _) =
            super::super::edgeless_toolbar_tests::start_edgeless_toolbar_view();
        app.update(|cx| {
            handle
                .update(cx, |view, window, cx| {
                    view.edit_document(cx, |doc| {
                        let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
                        for id in ["frame-outer", "frame-empty"] {
                            page.delete_block_subtree("surf", id, 100).unwrap();
                        }
                        for (id, xywh, index) in [
                            ("A", "[1000,500,600,400]", "a2"),
                            ("B", "[0,0,200,200]", "a1"),
                        ] {
                            page.add_block(
                                id,
                                BlockSpec::Frame {
                                    title: id.into(),
                                    xywh: Some(xywh.into()),
                                    presentation_index: None,
                                },
                                Some("surf"),
                                None,
                                101,
                            )
                            .unwrap();
                            page.set_block_index(id, index, 102).unwrap();
                            page.set_block_prop(
                                id,
                                "prop:presentationIndex",
                                y_octo::SessionValue::Any(y_octo::Any::Null),
                                102,
                            )
                            .unwrap();
                        }
                        let snapshot = page.read_page_snapshot().unwrap();
                        let traversal: Vec<_> = snapshot
                            .root
                            .iter()
                            .flat_map(|root| root.walk())
                            .filter(|node| node.id == "A" || node.id == "B")
                            .map(|node| node.id.as_str())
                            .collect();
                        assert_eq!(traversal, ["A", "B"]);
                    });

                    view.toggle_presentation(window, cx);
                    let (_, viewport) = view.canvas_rect(window);
                    let right = KeyDownEvent {
                        keystroke: Keystroke::parse("right").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    for (id, (x, y)) in [("B", (100.0, 100.0)), ("A", (1300.0, 700.0))] {
                        if id == "A" {
                            assert!(view.edgeless_key_down(&right, window, cx));
                        }
                        assert_eq!(view.edgeless_presentation.current().unwrap().id, id);
                        let (cx, cy) = view.edgeless_camera().viewport_center_world(viewport);
                        assert!((cx - x).abs() < 0.001 && (cy - y).abs() < 0.001);
                    }
                })
                .unwrap();
        });
    }

    #[test]
    fn readonly_empty_presentation_keeps_camera_and_exits_to_hand() {
        let (_, app, handle, _) =
            super::super::edgeless_toolbar_tests::start_edgeless_toolbar_view();
        app.update(|cx| {
            handle.update(cx, |view, window, cx| {
                view.edit_document(cx, |doc| {
                    let page = doc.workspace.page_mut(HOME_PAGE_ID).unwrap();
                    for id in ["frame-outer", "frame-empty"] {
                        page.delete_block_subtree("surf", id, 100).unwrap();
                    }
                });
                view.set_edgeless_readonly(true, window, cx);
                let camera = view.edgeless_camera();
                view.toggle_presentation(window, cx);
                assert!(view.edgeless_presentation.frames.is_empty());
                assert_eq!(view.overlays.context_toast_message(), Some(
                    "The presentation requires at least 1 frame. You can firstly create a frame."
                ));
                assert_eq!(view.edgeless_camera(), camera);
                assert_eq!(view.edgeless.authoring.tool, EdgelessTool::Present);
                view.toggle_presentation(window, cx);
                assert_eq!(view.edgeless.authoring.tool, EdgelessTool::Hand);
            }).unwrap();
        });
    }

    #[test]
    fn presentation_toolbar_bounds_buttons_and_fullscreen_lifecycle() {
        use std::{cell::RefCell, rc::Rc};
        use ui::{PlatformInput, point};

        use super::super::edgeless_toolbar_tests::{
            build_edgeless_toolbar_test_doc, maybe_save_png,
        };
        use crate::PlaygroundOptions;
        use ui::AppContext;

        const STRIP: &str = "chrome.edgeless_toolbar.presentation";
        for width in [226, 260, 300, 1280] {
            let platform = ui::HeadlessPlatform::new(width, 800, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let win = app
                .update(|cx| {
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|cx| {
                            let mut view = PlaygroundView::with_options(
                                PlaygroundOptions {
                                    mode: PlaygroundMode::Edgeless,
                                    ..Default::default()
                                },
                                cx,
                            );
                            view.set_document(build_edgeless_toolbar_test_doc(), cx);
                            view.set_edgeless_camera(-20.0, -40.0, 1.0, cx);
                            view
                        })
                    })
                })
                .unwrap();
            let hw = platform.windows().into_iter().next().unwrap();
            hw.request_frame();
            let events = Rc::new(RefCell::new(Vec::new()));
            let callback = events.clone();
            app.update(|cx| {
                win.update(cx, |view, window, cx| {
                    view.set_on_presentation_fullscreen_change(move |value| {
                        callback.borrow_mut().push(value);
                    });
                    view.toggle_presentation(window, cx);
                })
            })
            .unwrap();
            hw.request_frame();
            let snapshot = || {
                app.update(|cx| win.update(cx, |_, window, _| window.frame_snapshot().clone()))
                    .unwrap()
            };
            let frame = snapshot();
            let toolbar = frame.elements[STRIP].bounds;
            assert!(toolbar.x >= 8.0 && toolbar.x + toolbar.width <= width as f32 - 8.0);
            assert!(toolbar.y >= 0.0 && toolbar.y + toolbar.height <= 800.0);
            let bounds = |name: &str| frame.elements[&format!("{STRIP}.{name}")].bounds;
            let names = [
                "previous",
                "current",
                "next",
                "settings",
                "stop",
                "fullscreen",
            ];
            for (i, first) in names.iter().enumerate() {
                let a = bounds(first);
                assert!(a.x >= toolbar.x && a.x + a.width <= toolbar.x + toolbar.width);
                for second in &names[i + 1..] {
                    let b = bounds(second);
                    assert!(
                        a.x + a.width <= b.x || b.x + b.width <= a.x,
                        "{first}, {second}"
                    );
                }
            }

            let click = |name| {
                let rect = bounds(name);
                let position = point(
                    px(rect.x + rect.width / 2.0),
                    px(rect.y + rect.height / 2.0),
                );
                hw.simulate_click(position);
                platform.run_until_parked();
                hw.request_frame();
            };
            let state = || {
                app.update(|cx| {
                    win.update(cx, |view, _, _| {
                        let state = &view.edgeless_presentation;
                        (
                            state.index,
                            state.menu,
                            view.is_presentation_fullscreen(),
                            view.edgeless.authoring.tool,
                        )
                    })
                })
                .unwrap()
            };
            click("next");
            assert_eq!(state().0, 1);
            click("previous");
            assert_eq!(state().0, 0);
            click("fullscreen");
            assert!(state().2);
            if width == 1280 {
                maybe_save_png(&app, win, "present-toolbar-full-1280-light.png");
            }
            if width == 226 {
                maybe_save_png(&app, win, "present-toolbar-narrow-226-light.png");
            }
            click("fullscreen");
            assert_eq!(state().3, EdgelessTool::Present);
            assert_eq!(*events.borrow(), [true, false]);
            events.borrow_mut().clear();
            click("fullscreen");
            assert!(state().2);
            click("stop");
            assert!(!state().2);
            assert_eq!(state().3, EdgelessTool::Select);
            assert_eq!(*events.borrow(), [true, false]);
            events.borrow_mut().clear();

            app.update(|cx| {
                win.update(cx, |view, window, cx| view.toggle_presentation(window, cx))
            })
            .unwrap();
            hw.request_frame();
            click("fullscreen");
            click("settings");
            assert!(state().1 == Some(Menu::Settings));
            hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse("escape").unwrap(),
                is_held: false,
                prefer_character_input: false,
            }));
            platform.run_until_parked();
            assert!(!state().2);
            assert_eq!(state().3, EdgelessTool::Select);
            assert_eq!(*events.borrow(), [true, false]);
        }
    }

    #[test]
    fn presentation_production_code_has_no_inline_svg_and_matches_legacy_mask() {
        use crate::edgeless::present_toolbar::tests::{
            assert_alpha_mask_close, rasterize_alpha_mask,
        };
        use ui::HeadlessPlatform;

        let source = include_str!("present.rs");
        let (production, _) = source
            .split_once("\n#[cfg(test)]\n")
            .expect("present.rs must contain #[cfg(test)] module");
        assert!(
            !production.contains("<svg"),
            "production code in present.rs must not contain inline <svg"
        );

        const LEGACY_PRESENTATION: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path fill="currentColor" fill-rule="evenodd" d="M3.174 3.952c0-.426.346-.772.772-.772h15.957a.772.772 0 0 1 0 1.544h-.368v9.853h.367a.772.772 0 0 1 0 1.545h-7.206v1.661l3.942 2.252a.772.772 0 1 1-.766 1.341l-3.176-1.815v1.487a.772.772 0 0 1-1.544 0v-1.421l-3.062 1.75a.772.772 0 1 1-.766-1.341l3.828-2.188v-1.726H3.946a.772.772 0 1 1 0-1.545h.368V4.724h-.368a.77.77 0 0 1-.772-.772m2.684.772h12.133v9.853H5.858zm3.42 4.357a.772.772 0 0 0-1.545 0v2.28a.772.772 0 0 0 1.544 0zm2.646-2.482c.427 0 .772.346.772.772v3.99a.772.772 0 0 1-1.544 0V7.37c0-.426.346-.772.772-.772m4.192 3.622a.772.772 0 0 0-1.545 0v1.14a.772.772 0 1 0 1.545 0z" clip-rule="evenodd"/></svg>"#;
        let platform = HeadlessPlatform::new(64, 64, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|_| {});
        let renderer = app.update(|cx| cx.svg_renderer());
        let token_mask = rasterize_alpha_mask(&renderer, PRESENTATION_ICON, 48);
        let legacy_mask = rasterize_alpha_mask(&renderer, LEGACY_PRESENTATION, 48);
        assert_alpha_mask_close("PresentationIcon", &token_mask, &legacy_mask, 64, 31, 751);
    }
}
