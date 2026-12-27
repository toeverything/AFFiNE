//! The layer between the content of the editor and everything that floats over it. It records on
//! finger-down which touch strokes belong to this editor and whether each stroke belongs to the
//! content, without consuming gestures outside `render`.

use ui::{
    AnyElement, Context, DispatchPhase, HitboxBehavior, IntoElement as _, MouseDownEvent,
    Styled as _, TouchEvent, TouchGesture, TouchStrokeId, Window, canvas,
};

use crate::{PlaygroundView, overlays::OverlayEvent};

/// What the first finger of a touch stroke came down on. It holds until the next stroke starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TouchStart {
    #[default]
    Content,
    /// A bar that asks for scrolls to go through it, or content next to an open menu.
    Covered,
    /// Anything else over the content. It takes the whole stroke.
    Blocked,
}

/// Per-editor stroke ownership map recorded on finger-down and drained during `render`.
#[derive(Clone, Debug, Default)]
pub(crate) struct TouchStrokes {
    current: TouchStart,
    pending: Vec<(TouchStrokeId, TouchStart)>,
}

impl TouchStrokes {
    pub(crate) fn current(&self) -> TouchStart {
        self.current
    }

    pub(crate) fn set_outside(&mut self) {
        self.current = TouchStart::Blocked;
    }

    pub(crate) fn record(&mut self, id: TouchStrokeId, start: TouchStart) {
        self.current = start;
        if let Some(slot) = self.pending.iter_mut().find(|(stroke, _)| *stroke == id) {
            slot.1 = start;
        } else {
            if self.pending.len() >= 16 {
                self.pending.remove(0);
            }
            self.pending.push((id, start));
        }
    }

    pub(crate) fn owns(&self, id: TouchStrokeId) -> bool {
        self.pending.iter().any(|(stroke, _)| *stroke == id)
    }

    pub(crate) fn take_gestures(
        &mut self,
        active_touches: usize,
        window: &mut Window,
    ) -> Vec<(TouchStart, TouchGesture)> {
        let mut out = Vec::new();
        for &(id, start) in &self.pending {
            for gesture in window.take_touch_gestures_where(|stroke| stroke == id) {
                out.push((start, gesture));
            }
        }
        if active_touches > 0 {
            let active = window.touch_stroke();
            self.pending.retain(|(stroke, _)| *stroke == active);
        } else {
            self.pending.clear();
        }
        out
    }
}

impl PlaygroundView {
    /// Put this over all content and below all toolbars, menus, and dialogs.
    pub(crate) fn content_marker(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal).id,
            move |bounds, marker, window, _| {
                let start_view = view.clone();
                window.on_mouse_event(move |event: &TouchEvent, phase, window, cx| match phase {
                    DispatchPhase::Capture => {
                        start_view.update(cx, |this, _| {
                            this.touch_strokes.set_outside();
                        });
                    }
                    DispatchPhase::Bubble => {
                        if !bounds.contains(&event.position) {
                            return;
                        }
                        cx.stop_propagation();
                        start_view.update(cx, |this, cx| {
                            let hover_watch = this.has_desktop_link_hover_watch();
                            let topmost = marker.is_topmost(window)
                                || (hover_watch && marker.is_hovered(window));
                            if hover_watch {
                                this.dismiss_desktop_link_hover(cx);
                            }
                            let through_bar =
                                marker.should_handle_scroll(window) && !marker.is_hovered(window);
                            let unmasked_input = this.overlays.bookmark_prompt().is_some()
                                || this.overlays.equation_editor().is_some()
                                || this.overlays.link_field().is_some();
                            let start = if unmasked_input {
                                TouchStart::Blocked
                            } else if topmost && !this.overlays.has_block_submenu() {
                                TouchStart::Content
                            } else if topmost || through_bar {
                                TouchStart::Covered
                            } else {
                                TouchStart::Blocked
                            };
                            this.touch_strokes.record(window.touch_stroke(), start);
                        });
                    }
                });
                // A press that is not for the content ends here. Next to an open menu it closes
                // the menu. A host can have controls of its own outside the editor.
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && bounds.contains(&event.position)
                        && window.last_input_was_touch()
                        && view.read(cx).touch_strokes.current() != TouchStart::Content
                    {
                        cx.stop_propagation();
                        if marker.is_topmost(window) && view.read(cx).overlays.has_block_submenu() {
                            view.update(cx, |this, cx| {
                                this.dispatch_overlay(OverlayEvent::CloseBlockSubmenu, window, cx);
                            });
                        }
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }
}
