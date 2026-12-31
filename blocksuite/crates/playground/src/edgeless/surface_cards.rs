//! PlaygroundView wiring for domain-neutral Edgeless [`SurfaceCardRenderer`] slots.

use std::collections::BTreeSet;
use std::rc::Rc;

use ui::{Bounds, Context, Pixels, Window, bounds, point, px, size};

use crate::PlaygroundView;

use super::SurfaceCardRegistry;

/// Domain-neutral post-filter exclusions for offscreen Edgeless rasterization.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EdgelessRasterizeExclusions {
    pub exclude_flavours: BTreeSet<String>,
    pub exclude_ids: BTreeSet<String>,
}

impl EdgelessRasterizeExclusions {
    pub fn is_empty(&self) -> bool {
        self.exclude_flavours.is_empty() && self.exclude_ids.is_empty()
    }
}

/// Window-space action dispatch payload for a registered Edgeless surface card.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceCardActionDispatch {
    pub doc_id: String,
    pub page_generation: u64,
    pub doc_rev: u64,
    pub block_id: String,
    pub flavour: String,
    pub action_id: String,
    pub anchor: Bounds<Pixels>,
    pub readonly: bool,
}

/// Deferred host callback invoked after releasing [`PlaygroundView`] borrows.
pub type SurfaceCardActionHandler =
    Rc<dyn Fn(SurfaceCardActionDispatch, &mut Window, &mut ui::App)>;

impl PlaygroundView {
    pub fn surface_cards(&self) -> &Rc<SurfaceCardRegistry> {
        &self.edgeless_runtime.surface_cards
    }

    pub fn set_surface_cards(
        &mut self,
        registry: Rc<SurfaceCardRegistry>,
        cx: &mut Context<Self>,
    ) -> bool {
        let runtime_changed = !Rc::ptr_eq(&self.edgeless_runtime.surface_cards, &registry)
            || self.edgeless_runtime.surface_cards.generation() != registry.generation();
        if runtime_changed {
            self.edgeless_runtime.surface_cards = Rc::clone(&registry);
        }
        let canvas_changed = self.edgeless.set_surface_cards(registry);
        if runtime_changed || canvas_changed {
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn set_surface_card_action_handler(&mut self, handler: Option<SurfaceCardActionHandler>) {
        self.edgeless_runtime.surface_card_action_handler = handler;
    }

    fn surface_card_window_anchor(&self, block_id: &str, window: &Window) -> Bounds<Pixels> {
        let (vp_origin, vp_size) = self.canvas_rect(window);
        if let Some(item) = self.edgeless.authoring.painted_item(block_id) {
            let tl = self
                .edgeless
                .camera
                .world_to_screen(point(px(item.rect.x), px(item.rect.y)), vp_origin);
            let br = self.edgeless.camera.world_to_screen(
                point(px(item.rect.right()), px(item.rect.bottom())),
                vp_origin,
            );
            let w = (f32::from(br.x) - f32::from(tl.x)).max(1.0);
            let h = (f32::from(br.y) - f32::from(tl.y)).max(1.0);
            return bounds(tl, size(px(w), px(h)));
        }
        bounds(vp_origin, vp_size)
    }

    /// Dispatch a surface card action via `window.defer` after releasing the current
    /// [`PlaygroundView`] borrow so host callbacks can safely read or update the view.
    pub(super) fn dispatch_surface_card_action_deferred(
        &self,
        block_id: &str,
        flavour: &str,
        action_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handler) = self
            .edgeless_runtime
            .surface_card_action_handler
            .as_ref()
            .cloned()
        else {
            return false;
        };
        let Some(doc_id) = self.active_doc_id().map(str::to_owned) else {
            return false;
        };
        let dispatch = SurfaceCardActionDispatch {
            doc_id,
            page_generation: self.page_generation(),
            doc_rev: self.doc_revision(),
            block_id: block_id.to_owned(),
            flavour: flavour.to_owned(),
            action_id: action_id.to_owned(),
            anchor: self.surface_card_window_anchor(block_id, window),
            readonly: self.is_edgeless_write_readonly(),
        };
        window.defer(cx, move |window, cx| {
            handler(dispatch, window, cx);
        });
        true
    }

    pub(super) fn try_dispatch_surface_card_dblclick(
        &self,
        item_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(snapshot) = self.snapshot.as_deref() else {
            return false;
        };
        let Some(node) = snapshot.block(item_id) else {
            return false;
        };
        let Some(renderer) = self.edgeless_runtime.surface_cards.get(&node.flavour) else {
            return false;
        };
        let Some(action_id) = renderer.double_click_action(node, self.is_edgeless_write_readonly())
        else {
            return false;
        };
        self.dispatch_surface_card_action_deferred(item_id, &node.flavour, &action_id, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};

    use super::*;
    use crate::{
        PlaygroundMode,
        edgeless::{
            EdgelessElementAction, EdgelessElementToolbarHost,
            edgeless_toolbar_tests::start_edgeless_toolbar_view,
            surface_card_slot_tests::{
                CUSTOM_FLAVOUR, TestCardRenderer, add_custom_card, surface_id_of,
            },
        },
    };

    fn click_card_at(
        v: &mut crate::PlaygroundView,
        pos: ui::Point<ui::Pixels>,
        click_count: usize,
        drag_dx: f32,
        window: &mut ui::Window,
        cx: &mut ui::Context<crate::PlaygroundView>,
    ) {
        v.on_edgeless_left_down(
            &MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Default::default(),
                click_count,
                first_mouse: false,
            },
            window,
            cx,
        );
        let end = point(pos.x + px(drag_dx), pos.y);
        if drag_dx != 0.0 {
            v.on_edgeless_pointer_move(
                &MouseMoveEvent {
                    position: end,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Default::default(),
                },
                window,
                cx,
            );
        }
        v.on_edgeless_left_up(
            &MouseUpEvent {
                button: MouseButton::Left,
                position: end,
                modifiers: Default::default(),
                click_count,
            },
            window,
            cx,
        );
    }

    #[test]
    fn surface_card_deferred_dispatch_guards_and_select_only() {
        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        let mut reg = SurfaceCardRegistry::new();
        reg.register(CUSTOM_FLAVOUR, Rc::new(TestCardRenderer::new()))
            .unwrap();
        let reg = Rc::new(reg);
        let events: Rc<RefCell<Vec<SurfaceCardActionDispatch>>> = Rc::new(RefCell::new(Vec::new()));
        let events_cb = Rc::clone(&events);

        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let view_weak = cx.entity().downgrade();
                v.set_surface_cards(Rc::clone(&reg), cx);
                v.set_surface_card_action_handler(Some(Rc::new(move |dispatch, _window, cx| {
                    if let Some(ent) = view_weak.upgrade() {
                        let _ = ent.update(cx, |view, cx| {
                            view.edgeless_select_only(std::slice::from_ref(&dispatch.block_id), cx)
                        });
                    }
                    events_cb.borrow_mut().push(dispatch);
                })));
                let surf_id = surface_id_of(v);
                v.page_mut()
                    .unwrap()
                    .structural_edit(100, |p| {
                        add_custom_card(
                            p,
                            "card-d",
                            &surf_id,
                            "[100,100,240,160]",
                            "aZ",
                            Some(1.0),
                            100,
                        );
                        Ok(())
                    })
                    .unwrap();
                v.refresh_document();
                cx.notify();
            })
            .unwrap();
        });
        hw.request_frame();
        platform.run_until_parked();

        // 1. edgeless_select_only selects card without moving camera and clears pending_edgeless_focus.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.set_edgeless_camera(123.0, -45.0, 1.25, cx);
                v.pending_edgeless_focus = Some(("doc".into(), "ws".into(), vec!["card-d".into()]));
                let before = v.edgeless_camera();
                assert!(v.edgeless_select_only(&["card-d".into()], cx));
                assert!(v.pending_edgeless_focus.is_none());
                let after = v.edgeless_camera();
                assert_eq!(
                    (before.pan_x, before.pan_y, before.zoom),
                    (after.pan_x, after.pan_y, after.zoom)
                );
                assert!(v.edgeless.authoring.selection.contains("card-d"));
                assert!(!v.edgeless_select_only(&[], cx));
                assert!(!v.edgeless_select_only(&["missing-id".into()], cx));
            })
            .unwrap();
        });

        // 2. Floating toolbar action dispatches deferred without re-entrancy panic.
        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                v.edgeless_element_action(
                    EdgelessElementAction::SurfaceCardAction {
                        block_id: "card-d".into(),
                        flavour: CUSTOM_FLAVOUR.into(),
                        action_id: "open-card".into(),
                    },
                    window,
                    cx,
                );
            })
            .unwrap();
        });
        platform.run_until_parked();
        assert_eq!(events.borrow().len(), 1);
        assert_eq!(events.borrow()[0].action_id, "open-card");
        assert!(!events.borrow()[0].readonly);

        // 3. Single-click on already-selected card and >3px drag on click_count == 2 must NOT fire;
        //    true double-click in readonly mode DOES fire with readonly == true.
        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                let (origin, _) = v.canvas_rect(window);
                let center = v
                    .edgeless
                    .camera
                    .world_to_screen(point(px(220.0), px(180.0)), origin);
                click_card_at(v, center, 1, 0.0, window, cx);
                click_card_at(v, center, 2, 12.0, window, cx);
            })
            .unwrap();
        });
        platform.run_until_parked();
        assert_eq!(
            events.borrow().len(),
            1,
            "single click or >3px drag must not fire card action"
        );

        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                v.set_edgeless_readonly(true, window, cx);
                let (origin, _) = v.canvas_rect(window);
                let item = v.edgeless.authoring.painted_item("card-d").unwrap();
                let center = v.edgeless.camera.world_to_screen(
                    point(
                        px(item.rect.x + item.rect.w * 0.5),
                        px(item.rect.y + item.rect.h * 0.5),
                    ),
                    origin,
                );
                click_card_at(v, center, 2, 0.0, window, cx);
            })
            .unwrap();
        });
        platform.run_until_parked();
        assert_eq!(events.borrow().len(), 2);
        assert_eq!(events.borrow()[1].action_id, "inspect");
        assert!(events.borrow()[1].readonly);

        // Page mode rejects edgeless_select_only.
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.set_mode_immediate(PlaygroundMode::Page, cx);
                assert!(!v.edgeless_select_only(&["card-d".into()], cx));
            })
            .unwrap();
        });
    }
}
