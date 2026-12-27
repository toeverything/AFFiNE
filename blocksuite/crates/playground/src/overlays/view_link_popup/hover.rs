//! The desktop pointer watch of the link popup and the timer of its hover delays.

use ui::{
    AnyElement, Context, DispatchPhase, HitboxBehavior, MouseButton, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, prelude::*,
};

use crate::{FormFactor, PlaygroundView};

use super::{
    LinkPopupTarget,
    memo::{LinkHoverTransition, kept},
};

impl PlaygroundView {
    pub(crate) fn has_desktop_link_hover_watch(&self) -> bool {
        self.form_factor == FormFactor::Desktop
            && (self
                .overlays
                .link_popup()
                .is_some_and(|popup| popup.from_hover)
                || self
                    .link_hover_pending
                    .as_ref()
                    .is_some_and(|state| state.transition.is_some() || state.underline.is_some())
                || self.edgeless.authoring.active_note_hover.is_some())
    }

    pub(crate) fn dismiss_desktop_link_hover(&mut self, cx: &mut Context<Self>) {
        let underlined = self
            .link_hover_pending
            .as_mut()
            .and_then(|state| state.underline.take())
            .is_some();
        let active_hover_cleared = self.edgeless.authoring.active_note_hover.take().is_some();
        let pending = self
            .link_hover_pending
            .as_mut()
            .and_then(|state| state.transition.take())
            .is_some();
        if pending {
            self.link_hover_timer = None;
        }
        let closed = self
            .overlays
            .link_popup()
            .is_some_and(|popup| popup.from_hover)
            && self.overlays.close_link_popup(self.now_ms(cx));
        if underlined || active_hover_cleared || pending || closed {
            cx.notify();
        }
    }

    pub(in crate::overlays) fn desktop_link_hover_watch(&self, cx: &Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        let (pointer, watch_hitbox) = self
            .link_hover_pending
            .as_ref()
            .map_or((None, None), |state| {
                (state.pointer, Some(state.hitbox.clone()))
            });
        let reference_press = cx.listener(|this, event: &MouseDownEvent, window, cx| {
            let (x, y) = this.window_to_canvas_local(event.position);
            let y = y + this.topbar_height();
            let over_popup = this.overlays.link_popup().is_some_and(|popup| {
                [popup.rect, popup.submenu_rect]
                    .into_iter()
                    .flatten()
                    .any(|r| r.contains(x, y))
            });
            if !over_popup
                && matches!(
                    this.hit_link_popup_target_at(
                        event.position.x.into(),
                        event.position.y.into(),
                        window
                    ),
                    Some((LinkPopupTarget::Reference { .. }, _))
                )
            {
                this.dismiss_desktop_link_hover(cx);
            }
        });
        ui::canvas(
            move |bounds, window, _| {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                if let Some(watch_hitbox) = watch_hitbox {
                    watch_hitbox.set(Some(hitbox.id));
                }
                hitbox
            },
            move |_, hitbox, window, cx| {
                // A modal can cover the editor while the mouse stays in place.
                let hovered = hitbox.is_hovered(window);
                if !hovered && pointer == Some(window.mouse_position()) {
                    let deferred_view = view.clone();
                    cx.defer(move |cx| {
                        let _ = deferred_view
                            .update(cx, |this, cx| this.dismiss_desktop_link_hover(cx));
                    });
                }
                let move_hit = hitbox.id;
                let move_view = view.clone();
                window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && !move_hit.is_hovered(window) {
                        let _ =
                            move_view.update(cx, |this, cx| this.dismiss_desktop_link_hover(cx));
                    }
                });
                let down_view = view.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if !hitbox.is_hovered(window) {
                        let _ =
                            down_view.update(cx, |this, cx| this.dismiss_desktop_link_hover(cx));
                    } else if event.button == MouseButton::Left
                        && event.click_count == 1
                        && !event.modifiers.alt
                    {
                        reference_press(event, window, cx);
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = view.update(cx, |this, cx| this.dismiss_desktop_link_hover(cx));
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full()
        .into_any_element()
    }

    pub(super) fn schedule_link_hover(&mut self, delay_ms: f64, cx: &mut Context<Self>) {
        let mode = self.mode;
        let note_id = self.active_link_note_id().map(str::to_owned);
        // Replacing the task cancels the previous transition.
        self.link_hover_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(delay_ms as u64))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let state = this.link_hover_state();
                let transition = state.transition.take();
                let pointer = state.pointer;
                let hitbox = state.hitbox.get();
                cx.notify();
                if this.mode != mode || this.active_link_note_id() != note_id.as_deref() {
                    return;
                }
                let now_ms = this.now_ms(cx);
                match transition {
                    Some(LinkHoverTransition::Enter(target, anchor)) => {
                        let mouse = window.mouse_position();
                        if pointer.is_some_and(|p| {
                            p != mouse || hitbox.is_some_and(|id| !id.is_hovered(window))
                        }) {
                            return;
                        }
                        let (target, anchor) = if pointer.is_some() || note_id.is_some() {
                            // Scroll and camera moves can move the target under a stationary pointer.
                            let key = this.link_read_key();
                            let known = this
                                .link_hover_pending
                                .as_ref()
                                .and_then(|state| kept(&state.hover, key.as_ref()));
                            let (Some((current, anchor, _)), _) =
                                this.hover_target_at(mouse.x.into(), mouse.y.into(), window, known)
                            else {
                                return;
                            };
                            if current != target {
                                return;
                            }
                            (current, anchor)
                        } else {
                            (target, anchor)
                        };
                        this.open_link_popup(target, anchor, true, now_ms);
                    }
                    Some(LinkHoverTransition::Leave)
                        if this.overlays.link_popup().is_some_and(|p| p.from_hover) =>
                    {
                        this.overlays.close_link_popup(now_ms);
                    }
                    _ => {}
                }
            });
        }));
    }
}
