//! Page scrollbar rendering, thumb dragging, track clicks, and root pointer dispatch.

use blocksuite_editor::database;
use blocksuite_playground_doc::read::BlockContent;
use ui::{
    AnyElement, Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Window, prelude::*,
};

use crate::{PlaygroundMode, PlaygroundView, theme::Palette};

use super::{OverlayEvent, ScrollbarDrag, ScrollbarMetrics};

impl PlaygroundView {
    pub(crate) fn root_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = self.mouse_image_resize() {
            let scale = self
                .active_overlay_target()
                .and_then(|(_, _, transform)| transform)
                .map_or(1.0, |t| t.scale.max(0.1));
            let x = drag.start_x + (f32::from(event.position.x) - drag.start_x) / scale;
            if self.update_image_resize_drag(x, event.pressed_button == Some(MouseButton::Left), cx)
            {
                return;
            }
        }
        let active_note = self.mode == PlaygroundMode::Edgeless
            && self
                .edgeless
                .authoring
                .editing_spatial_block()
                .is_some_and(|(_, n)| n);
        if self.mode == PlaygroundMode::Page || active_note {
            if self.database_authoring_mouse_move(event, window, cx) {
                return;
            }
            if event.pressed_button.is_none() && self.database_layer_shields_point() {
                if self.overlays.hovered_block().is_some() {
                    self.overlays.hide_hover();
                    cx.notify();
                }
                return;
            }
        }
        if self.handle_audio_scrub_move(
            f32::from(event.position.x),
            f32::from(event.position.y),
            event.pressed_button == Some(MouseButton::Left),
            cx,
        ) {
            return;
        }
        if self.mode == PlaygroundMode::Page {
            if event.pressed_button != Some(MouseButton::Left) {
                if self.scrollbar_drag.take().is_some() {
                    cx.notify();
                }
            } else if self.update_scrollbar_drag(f32::from(event.position.y), window, cx) {
                return;
            }
        }
        let (mx, my, pressed) = (
            f32::from(event.position.x),
            f32::from(event.position.y),
            event.pressed_button == Some(MouseButton::Left),
        );
        let (lx, ly) = self.window_to_canvas_local(event.position);
        self.dispatch_overlay(
            OverlayEvent::PointerMoved {
                x: lx,
                y: ly + self.topbar_height(),
                pressed,
            },
            window,
            cx,
        );
        if self.overlays.is_hscroll_dragging() {
            return;
        }
        self.sync_link_popup_for_hover(mx, my, pressed, window, cx);
        if self.caption_editor.as_ref().is_some_and(|ed| ed.dragging) {
            self.caption_editor_mouse_move(event, window, cx);
            return;
        }
        if self.mode == PlaygroundMode::Edgeless {
            // An Active Note block drag moves through `PointerMoved` above, which resolves the
            // drop slot through the Note's camera transform; the canvas must not see it.
            if self.overlays.dragged_block().is_some() {
                return;
            }
            if self.overlays.table_hover.add_drag.is_some()
                || self.table_cell.as_ref().is_some_and(|c| {
                    c.dragging || c.col_resize_drag.is_some() || c.axis_drag.is_some()
                })
            {
                self.table_cell_mouse_move(event, window, cx);
                return;
            }
            self.on_edgeless_pointer_move(event, window, cx);
            return;
        }
        if self.mode == PlaygroundMode::Page
            && self.overlays.dragged_block().is_none()
            && !self.overlays.marquee_active()
        {
            if self.overlays.table_hover.add_drag.is_some()
                || self.table_cell.as_ref().is_some_and(|c| {
                    c.dragging || c.col_resize_drag.is_some() || c.axis_drag.is_some()
                })
            {
                self.table_cell_mouse_move(event, window, cx);
                return;
            }
            let selecting = self.editor.dragging;
            self.editor_mouse_move(event, window, cx);
            if selecting && !self.editor.dragging {
                cx.notify();
            }
        }
    }

    /// Whether any database popover or record peek is open, shielding underlying Page blocks from
    /// hover handles anywhere in the viewport. It tests the conditions under which
    /// `database_popover_overlay` lays out a popover, without that layout.
    fn database_layer_shields_point(&self) -> bool {
        if self.database_record_sheet.is_some() {
            return true;
        }
        let Some((_, layout, _)) = self.active_overlay_target() else {
            return false;
        };
        let Some(block_id) = self.active_database_authoring_block() else {
            return false;
        };
        let Some(ui_state) = self.flow.database_state.ui_state(&block_id) else {
            return false;
        };
        let data = self
            .snapshot
            .as_ref()
            .and_then(|snap| match &snap.block(&block_id)?.content {
                BlockContent::Database(db) => Some(db),
                _ => None,
            });
        layout.block(&block_id).is_some()
            && data.is_some_and(|data| {
                database::database_popover_open(
                    data,
                    ui_state,
                    self.flow.database_overflow_tabs(&block_id),
                    self.form_factor,
                    self.is_database_write_readonly(),
                )
            })
    }

    pub(crate) fn root_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrollbar_drag.take().is_some() {
            cx.notify();
        }
        let _ = self.handle_audio_scrub_up(cx);
        let _ = self.database_authoring_mouse_up(window, cx);
        if self.mouse_image_resize().is_some() {
            self.finish_image_resize_drag(window, cx);
        }
        self.finish_table_axis_drag(window, cx);
        self.finish_table_add_drag(window, cx);
        self.finish_table_col_resize_drag(window, cx);
        if let Some(cell) = self.table_cell.as_mut() {
            cell.dragging = false;
        }
        if let Some(ed) = self.caption_editor.as_mut() {
            ed.dragging = false;
        }
        if self.mode == PlaygroundMode::Edgeless && self.overlays.dragged_block().is_none() {
            self.on_edgeless_left_up(event, window, cx);
        }
        self.release_comment(event.position, window, cx);
        self.editor.drag_moved = false;
        self.editor.drag_mode = crate::editor_session::DragSelectionMode::Character;
        // The selection is finished: the formatting toolbar may open over it.
        if std::mem::take(&mut self.editor.dragging) {
            cx.notify();
        }
        self.dispatch_overlay(OverlayEvent::PointerUp, window, cx);
    }
    /// Handle left mouse-down on the desktop Page scrollbar (thumb drag or track page-jump).
    pub(crate) fn on_scrollbar_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let now_ms = self.now_ms(cx);
        self.overlays.close_context_menu(now_ms);
        let (origin, canvas_size) = self.canvas_rect(window);
        let vp_w = f32::from(canvas_size.width);
        let vp_h = f32::from(canvas_size.height).max(0.0);
        let Some(metrics) = ScrollbarMetrics::compute(
            vp_w,
            vp_h,
            self.scroll_y,
            self.max_scroll,
            window.layout_direction(),
            self.form_factor.is_touch_form_factor() || self.edgeless_readonly,
        ) else {
            return;
        };
        let local_y = f32::from(event.position.y) - f32::from(origin.y);
        if metrics.hits_thumb(local_y) {
            self.scrollbar_drag = Some(ScrollbarDrag {
                grab_offset_y: local_y - metrics.thumb_top,
            });
            self.editor.dragging = false;
        } else {
            self.scroll_y =
                metrics.scroll_y_for_track_click(local_y, self.scroll_y, vp_h, self.max_scroll);
        }
        cx.notify();
    }

    /// Update `scroll_y` while dragging the desktop Page scrollbar thumb.
    pub(crate) fn update_scrollbar_drag(
        &mut self,
        y: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.scrollbar_drag else {
            return false;
        };
        let (origin, canvas_size) = self.canvas_rect(window);
        let vp_w = f32::from(canvas_size.width);
        let vp_h = f32::from(canvas_size.height).max(0.0);
        let Some(metrics) = ScrollbarMetrics::compute(
            vp_w,
            vp_h,
            self.scroll_y,
            self.max_scroll,
            window.layout_direction(),
            self.form_factor.is_touch_form_factor() || self.edgeless_readonly,
        ) else {
            self.scrollbar_drag = None;
            return false;
        };
        let local_y = y - f32::from(origin.y);
        let next = metrics.scroll_y_for_thumb_drag(local_y, drag.grab_offset_y, self.max_scroll);
        if (next - self.scroll_y).abs() > 0.5 {
            self.scroll_y = next;
            cx.notify();
        }
        true
    }

    /// Screen-space popovers of the Page view (plus desktop context overlays in any mode),
    /// drawn above the whole window.
    pub(crate) fn overlay_popovers(
        &mut self,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let cached_page_selection = self.page_frame_selection_format.take();
        let now_ms = self.now_ms(cx);
        let local_collapsed = self.flow.local_collapsed.clone();
        let mut elements = if let Some((snapshot, layout, transform)) = self.active_overlay_target()
        {
            if self.mode == PlaygroundMode::Edgeless {
                let selection = (!self.edgeless_readonly && !self.editor.dragging)
                    .then(|| self.selection_format(&layout))
                    .flatten();
                let scene = self.overlay_scene_with_transform(
                    &snapshot,
                    &layout,
                    window.layout_direction(),
                    selection.as_ref(),
                    transform,
                    &local_collapsed,
                );
                let input = self.link_input_state();
                self.overlays.reconcile_edgeless(&scene, now_ms, window);
                self.notify_link_input_change(
                    input.as_ref(),
                    self.link_input_state().as_ref(),
                    window,
                );
                if self.overlays.slash_menu().is_none() {
                    self.editor.slash_trigger = None;
                }
                let mut els = self.overlays.popovers(&scene, palette, now_ms, window, cx);
                els.extend(self.overlays.render_lightbox(
                    &scene,
                    &self.images,
                    palette,
                    now_ms,
                    cx,
                ));
                els.extend(self.render_edgeless_table_toolbar(&layout, transform, palette, cx));
                els
            } else {
                let selection = cached_page_selection
                    .unwrap_or_else(|| self.page_overlay_selection_format(&layout, window, cx));
                let scene = self.overlay_scene_with_transform(
                    &snapshot,
                    &layout,
                    window.layout_direction(),
                    selection.as_ref(),
                    transform,
                    &local_collapsed,
                );
                let mut out = self.overlays.popovers(&scene, palette, now_ms, window, cx);
                out.extend(self.overlays.render_lightbox(
                    &scene,
                    &self.images,
                    palette,
                    now_ms,
                    cx,
                ));
                out
            }
        } else if self.mode == PlaygroundMode::Edgeless
            && (self.overlays.image_lightbox().is_some()
                || self.overlays.linked_doc_title_prompt_painted()
                || self.overlays.painted_card_alias_id().is_some())
            && let Some(snapshot) = self.snapshot.clone()
        {
            let empty_layout = std::rc::Rc::new(crate::block_flow::FlowLayout {
                blocks: Vec::new(),
                width: 0.0,
                height: 0.0,
                direction: window.layout_direction(),
                stats: Default::default(),
                lookup: Default::default(),
            });
            let scene = self.overlay_scene_with_transform(
                &snapshot,
                &empty_layout,
                window.layout_direction(),
                None,
                None,
                &local_collapsed,
            );
            let alias_anchor = self.overlays.painted_card_alias_id().and_then(|id| {
                let card = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| item.id == id)?;
                let rect = card.rect;
                let camera = self.edgeless.camera;
                let origin = camera.world_to_screen(
                    ui::point(ui::px(rect.x), ui::px(rect.y)),
                    ui::point(ui::px(0.0), ui::px(self.topbar_height())),
                );
                Some(crate::block_flow::FlowRect::new(
                    origin.x.into(),
                    origin.y.into(),
                    rect.w * camera.zoom,
                    rect.h * camera.zoom,
                ))
            });
            let input = self.link_input_state();
            let card_alias = if let Some(anchor) = alias_anchor {
                self.overlays.render_card_alias_prompt(
                    &scene,
                    Some(anchor),
                    palette,
                    now_ms,
                    window,
                    cx,
                )
            } else {
                if self.overlays.painted_card_alias_id().is_some() {
                    self.overlays.close_bookmark_prompt();
                }
                None
            };
            if input != self.link_input_state() {
                window.notify_text_input_changed(&self.editor_focus);
                window.notify_text_selection_changed(&self.editor_focus);
            }
            self.overlays
                .render_lightbox(&scene, &self.images, palette, now_ms, cx)
                .into_iter()
                .chain(
                    self.overlays
                        .render_linked_doc_title_prompt(&scene, palette, now_ms, window, cx),
                )
                .chain(card_alias)
                .collect()
        } else {
            Vec::new()
        };
        elements.extend(self.overlays.context_overlays(
            self.window_size,
            Some(&self.context_menu_focus),
            palette,
            self.locale,
            now_ms,
            window,
            cx,
        ));
        elements.push(Self::image_resize_pointer_capture(cx));
        if self.has_desktop_link_hover_watch() {
            // Put the hitbox above the popup menus and below the modal layers.
            elements.push(self.desktop_link_hover_watch(cx));
        }
        elements
    }

    fn mouse_image_resize(&self) -> Option<&crate::ImageResizeDrag> {
        self.image_resize_drag
            .as_ref()
            .filter(|drag| !drag.via_touch)
    }

    fn image_resize_pointer_capture(cx: &Context<Self>) -> AnyElement {
        let on_move = cx.listener(|this, event: &MouseMoveEvent, window, cx| {
            if this.mouse_image_resize().is_some() {
                this.root_mouse_move(event, window, cx);
                cx.stop_propagation();
            }
        });
        let on_up = cx.listener(|this, event: &MouseUpEvent, window, cx| {
            if this.mouse_image_resize().is_some() {
                this.root_mouse_up(event, window, cx);
                cx.stop_propagation();
            }
        });
        // Listen before the resize starts so the current frame can route the next event.
        ui::canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        on_move(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        on_up(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::BlockSpec;
    use ui::{
        Modifiers, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchEvent, TouchId,
        TouchPhase, point, px,
    };
    use y_octo::{Any, SessionValue};

    use crate::{
        FormFactor, HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme,
        overlays::tests::{Session, open_with_options},
        room_client::DocState,
    };

    fn open_code(form_factor: FormFactor, text: &str, wrap: bool) -> Session {
        let session = open_with_options(
            390,
            844,
            PlaygroundOptions {
                form_factor,
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
        );
        let mut state = DocState::new("code-scrollbar", 42).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Code sample", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        for (id, spec, parent) in [
            (
                "root",
                BlockSpec::Page {
                    title: "Code sample".into(),
                },
                None,
            ),
            ("note", BlockSpec::Note { xywh: None }, Some("root")),
            (
                "code",
                BlockSpec::Code {
                    text: text.into(),
                    language: Some("rust".into()),
                    caption: String::new(),
                },
                Some("note"),
            ),
        ] {
            page.add_block(id, spec, parent, None, 2).unwrap();
        }
        page.set_block_prop("code", "prop:wrap", SessionValue::Any(Any::from(wrap)), 3)
            .unwrap();
        session.view(|view, cx| view.set_document(state, cx));
        session.settle();
        session
    }

    #[test]
    fn narrow_code_overflow_scrolls_and_paints_thumb_below_text() {
        const LONG_LINE: &str = "let drafts = ComposerDraftStore::in_memory(workspace_id, current_document, initial_selection);";
        for form_factor in [FormFactor::Desktop, FormFactor::Phone] {
            let session = open_code(form_factor, LONG_LINE, false);
            let scroll = session.view(|view, _| {
                view.flow_layout()
                    .unwrap()
                    .block("code")
                    .unwrap()
                    .body
                    .code_scroll
                    .unwrap()
            });
            let bounds = session.settle().elements["page.block.code"].bounds;
            let position = point(
                px(bounds.x + bounds.width * 0.5),
                px(bounds.y + scroll.area.y + 5.0),
            );
            if form_factor == FormFactor::Phone {
                for (phase, dx) in [
                    (TouchPhase::Started, 0.0),
                    (TouchPhase::Moved, -45.0),
                    (TouchPhase::Moved, -90.0),
                ] {
                    session
                        .headless
                        .dispatch_input(PlatformInput::Touch(TouchEvent {
                            id: TouchId(1),
                            phase,
                            position: point(position.x + px(dx), position.y),
                            ..Default::default()
                        }));
                    session.platform.run_until_parked();
                }
            } else {
                session.pointer(position.x.into(), position.y.into(), false);
                session
                    .headless
                    .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta: ScrollDelta::Pixels(point(px(-90.0), px(0.0))),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                        source: ScrollSource::Pointer,
                    }));
            }
            session.settle();
            let offset = session.view(|view, _| view.overlays.code_scroll_x("code"));
            if form_factor == FormFactor::Desktop {
                assert_eq!(offset, 90.0_f32.min(scroll.max_x));
            } else {
                assert!(offset > 0.0 && offset <= scroll.max_x, "{offset}");
            }
            let render = || {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |_, window, _| window.render_to_image().unwrap())
                        .unwrap()
                })
            };
            let desktop = form_factor == FormFactor::Desktop;
            let hovered = desktop.then(render);
            if let Some(image) = &hovered
                && let Some(path) = std::env::var_os("TAIL_CODE_HOVER_PNG")
            {
                image.save(path).unwrap();
            }
            if desktop {
                session.pointer(1.0, 1.0, false);
                session
                    .platform
                    .advance_clock(std::time::Duration::from_millis(400));
            }
            let frame = session.settle();
            let idle = render();
            if desktop {
                if let Some(path) = std::env::var_os("TAIL_CODE_PNG") {
                    idle.save(path).unwrap();
                }
                assert_eq!(
                    frame.elements["page.block.code.hscrollbar"].bounds.height,
                    24.0
                );
            }
            let left = (bounds.x + scroll.area.x) as u32;
            let right = (bounds.x + scroll.area.right()) as u32;
            let y = (bounds.y + scroll.area.bottom() + 4.0) as u32;
            let background = idle.get_pixel(left, y);
            assert_eq!(background, idle.get_pixel((left + right) / 2, y + 4));
            let painted = (left..right)
                .filter(|x| idle.get_pixel(*x, y) != background)
                .count();
            let track = scroll.area.w - 8.0;
            let thumb_w = (scroll.area.w / (scroll.area.w + scroll.max_x) * track).max(32.0);
            assert!(
                (painted as f32 - thumb_w).abs() <= 2.0,
                "{form_factor:?}: {painted} vs {thumb_w}"
            );
            if let Some(hovered) = hovered {
                assert!((left..right).all(|x| hovered.get_pixel(x, y) == idle.get_pixel(x, y)));
            }
        }
        for (text, wrap) in [("let x = 1;", false), (LONG_LINE, true)] {
            let session = open_code(FormFactor::Desktop, text, wrap);
            session.view(|view, _| {
                assert!(
                    view.flow_layout()
                        .unwrap()
                        .block("code")
                        .unwrap()
                        .body
                        .code_scroll
                        .is_none()
                );
            });
        }
    }
}
