//! Desktop contribution tests for Edgeless `SurfaceCardRenderer` wiring across panes, peek view,
//! readonly views, and `EditorHandle::edgeless_select_only`.

use std::{cell::RefCell, rc::Rc};

use ui::{Hsla, px};
use ui_tokens::ThemeMode;
use y_octo::{Any, SessionValue};

use super::{
    PreparedSurfaceCard, SurfaceCardPrepareContext, SurfaceCardRegistrationErrorKind,
    SurfaceCardRenderer, WindowContributions,
};
use crate::{DesktopAppState, DocViewMode, editor_host::tests::open_test_shell};

const TEST_CARD_FLAVOUR: &str = "custom:surface-card";

struct DesktopTestCard;

impl SurfaceCardRenderer for DesktopTestCard {
    fn double_click_action(
        &self,
        _block: &blocksuite_playground_doc::read::BlockNode,
        readonly: bool,
    ) -> Option<String> {
        Some(if readonly { "inspect" } else { "open" }.into())
    }

    fn prepare(
        &self,
        _ctx: &SurfaceCardPrepareContext<'_>,
        _window: &ui::Window,
    ) -> PreparedSurfaceCard {
        PreparedSurfaceCard {
            corner_radius: px(8.0),
            shadows: Default::default(),
            background: Some(Hsla::white()),
            border: None,
            paint: Rc::new(|bounds, window, _| {
                window.paint_quad(ui::fill(bounds, Hsla::white()));
            }),
        }
    }
}

fn configure_cards_only(slots: &mut WindowContributions<'_>) {
    assert_eq!(
        slots.register_surface_card_renderer(TEST_CARD_FLAVOUR, Rc::new(DesktopTestCard)),
        Ok(())
    );
    assert_eq!(
        slots
            .register_surface_card_renderer(TEST_CARD_FLAVOUR, Rc::new(DesktopTestCard))
            .unwrap_err()
            .reason,
        SurfaceCardRegistrationErrorKind::DuplicateFlavour
    );
}

#[test]
fn surface_cards_sync_without_editor_actions_across_panes_and_peek_and_select_only() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
    let dispatched: Rc<RefCell<Vec<(String, bool)>>> = Rc::new(RefCell::new(Vec::new()));
    let dispatched_cb = Rc::clone(&dispatched);

    let (doc_id, card_id) = app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.configure(configure_cards_only);
                // Contributions must NOT be considered empty when only surface cards are registered.
                assert!(!shell.contributions.is_empty());
                assert!(shell.contributions.actions.is_empty());
                let cb = Rc::clone(&dispatched_cb);
                shell.contributions.surface_card_action_handler =
                    Some(Rc::new(move |event, _, cx| {
                        if let Some(editor) = &event.editor {
                            let _ = editor
                                .edgeless_select_only(std::slice::from_ref(&event.block_id), cx);
                        }
                        cb.borrow_mut()
                            .push((event.action_id.clone(), event.readonly));
                    }));
                shell.contributions.surface_cards_version += 1;

                let pane = shell.state.split.active_mut();
                pane.set_mode(DocViewMode::Edgeless);
                let doc_id = pane.active_route().doc_id().unwrap().to_owned();
                let card_id = "desktop-card-1".to_owned();
                cx.notify();
                (doc_id, card_id)
            })
            .unwrap()
    });
    window.request_frame();
    platform.run_until_parked();

    // Insert the custom surface card into the mounted Edgeless pane doc.
    app.update(|cx| {
        let editor_ent = handle
            .update(cx, |shell, _, _| {
                let pane_id = shell.state.split.active().id;
                shell.editor_host().pane_entity(pane_id).unwrap()
            })
            .unwrap();
        editor_ent.update(cx, |view, cx| {
            let page_id = view
                .active_page_id()
                .map(str::to_owned)
                .unwrap_or_else(|| playground::HOME_PAGE_ID.to_owned());
            let _ = view.edit_document(cx, |doc| {
                let page = doc.workspace.ensure_page(&page_id)?;
                let snap = page.read_page_snapshot()?;
                let surf_id = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|c| c.flavour == "affine:surface")
                    .unwrap()
                    .id
                    .clone();
                page.structural_edit(100, |p| {
                    p.add_raw_block(
                        &card_id,
                        TEST_CARD_FLAVOUR,
                        1,
                        vec![
                            (
                                "prop:xywh".into(),
                                SessionValue::Any(Any::String("[50,50,240,160]".into())),
                            ),
                            (
                                "prop:index".into(),
                                SessionValue::Any(Any::String("a0".into())),
                            ),
                        ],
                        Some(&surf_id),
                        None,
                        100,
                    )?;
                    Ok(())
                })?;
                Ok::<(), blocksuite_playground_doc::DocError>(())
            });
            cx.notify();
        });
    });
    window.request_frame();
    platform.run_until_parked();

    // Verify mounted pane received surface_cards AND EditorHandle::edgeless_select_only works
    // without moving the camera.
    app.update(|cx| {
        let (pane_id, editor_ent, editors) = handle
            .update(cx, |shell, _, cx| {
                let pane_id = shell.state.split.active().id;
                let editor_ent = shell.editor_host().pane_entity(pane_id).unwrap();
                let editors = super::ShellEditors::new(
                    cx.entity().downgrade(),
                    shell.contributions.live.clone(),
                );
                (pane_id, editor_ent, editors)
            })
            .unwrap();
        assert!(
            editor_ent
                .read(cx)
                .surface_cards()
                .contains(TEST_CARD_FLAVOUR)
        );
        let editor_handle = editors.pane(pane_id, cx).expect("pane handle");
        let cam_before = editor_ent.read(cx).edgeless_camera();
        assert!(
            editor_handle
                .edgeless_select_only(std::slice::from_ref(&card_id), cx)
                .unwrap()
        );
        let cam_after = editor_ent.read(cx).edgeless_camera();
        assert_eq!(cam_before.pan_x, cam_after.pan_x);
        assert_eq!(cam_before.pan_y, cam_after.pan_y);
        assert_eq!(cam_before.zoom, cam_after.zoom);
    });

    // Trigger deferred surface card action on live Edgeless pane -> must hit callback.
    app.update(|cx| {
        let editor_ent = handle
            .update(cx, |shell, _, _| {
                let pane_id = shell.state.split.active().id;
                shell.editor_host().pane_entity(pane_id).unwrap()
            })
            .unwrap();
        let _ = handle.update(cx, |_, window, cx| {
            editor_ent.update(cx, |view, cx| {
                use playground::edgeless::{EdgelessElementAction, EdgelessElementToolbarHost};
                view.edgeless_element_action(
                    EdgelessElementAction::SurfaceCardAction {
                        block_id: card_id.clone(),
                        flavour: TEST_CARD_FLAVOUR.into(),
                        action_id: "open".into(),
                    },
                    window,
                    cx,
                );
            });
        });
    });
    platform.run_until_parked();
    assert_eq!(
        dispatched.borrow().as_slice(),
        &[("open".to_owned(), false)]
    );

    // Defer action then switch pane to Page mode before defer runs -> must be dropped.
    app.update(|cx| {
        let editor_ent = handle
            .update(cx, |shell, _, _| {
                let pane_id = shell.state.split.active().id;
                shell.editor_host().pane_entity(pane_id).unwrap()
            })
            .unwrap();
        let _ = handle.update(cx, |shell, window, cx| {
            editor_ent.update(cx, |view, cx| {
                use playground::edgeless::{EdgelessElementAction, EdgelessElementToolbarHost};
                view.edgeless_element_action(
                    EdgelessElementAction::SurfaceCardAction {
                        block_id: card_id.clone(),
                        flavour: TEST_CARD_FLAVOUR.into(),
                        action_id: "stale-mode".into(),
                    },
                    window,
                    cx,
                );
            });
            shell.state.split.active_mut().set_mode(DocViewMode::Page);
            cx.notify();
        });
    });
    platform.run_until_parked();
    assert_eq!(dispatched.borrow().len(), 1);

    // Switch back to Edgeless for readonly lock + peek view assertions.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell
                    .state
                    .split
                    .active_mut()
                    .set_mode(DocViewMode::Edgeless);
                cx.notify();
            })
            .unwrap();
    });
    window.request_frame();
    platform.run_until_parked();

    // Lock the active pane so it becomes readonly (with zero writable EditorActions registered)
    // and verify the readonly Edgeless pane STILL retains surface_cards.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let pane = shell.state.split.active();
                let pane_id = pane.id;
                let tab_id = pane.active_tab().id;
                assert!(shell.toggle_pane_lock(pane_id, tab_id, &doc_id));
                cx.notify();
            })
            .unwrap();
    });
    window.request_frame();
    platform.run_until_parked();
    app.update(|cx| {
        let editor_ent = handle
            .update(cx, |shell, _, _| {
                let pane_id = shell.state.split.active().id;
                shell.editor_host().pane_entity(pane_id).unwrap()
            })
            .unwrap();
        let view = editor_ent.read(cx);
        assert!(view.edgeless_readonly());
        assert!(view.surface_cards().contains(TEST_CARD_FLAVOUR));
    });

    // Open peek view on the same doc and verify peek_editor also received surface_cards on Frame 1,
    // dispatches while unobstructed, and drops when Quick Search opens over Peek before defer runs.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell
                    .state
                    .open_peek_view_with_mode(&doc_id, Some(DocViewMode::Edgeless));
                cx.notify();
            })
            .unwrap();
    });
    window.request_frame();
    platform.run_until_parked();
    app.update(|cx| {
        let peek_ent = handle
            .update(cx, |shell, _, _| {
                assert!(
                    shell
                        .contributions
                        .surface_cards()
                        .contains(TEST_CARD_FLAVOUR)
                );
                shell.editor_host().peek_entity().expect("peek editor")
            })
            .unwrap();
        assert!(
            peek_ent
                .read(cx)
                .surface_cards()
                .contains(TEST_CARD_FLAVOUR)
        );
        let _ = handle.update(cx, |_, window, cx| {
            peek_ent.update(cx, |view, cx| {
                use playground::edgeless::{EdgelessElementAction, EdgelessElementToolbarHost};
                view.edgeless_element_action(
                    EdgelessElementAction::SurfaceCardAction {
                        block_id: card_id.clone(),
                        flavour: TEST_CARD_FLAVOUR.into(),
                        action_id: "peek-ok".into(),
                    },
                    window,
                    cx,
                );
            });
        });
    });
    platform.run_until_parked();
    assert_eq!(dispatched.borrow().len(), 2);
    assert_eq!(dispatched.borrow()[1].0, "peek-ok");

    // Defer on Peek then open Quick Search modal before defer runs -> must be dropped.
    app.update(|cx| {
        let peek_ent = handle
            .update(cx, |shell, _, _| {
                shell.editor_host().peek_entity().expect("peek editor")
            })
            .unwrap();
        let _ = handle.update(cx, |shell, window, cx| {
            peek_ent.update(cx, |view, cx| {
                use playground::edgeless::{EdgelessElementAction, EdgelessElementToolbarHost};
                view.edgeless_element_action(
                    EdgelessElementAction::SurfaceCardAction {
                        block_id: card_id.clone(),
                        flavour: TEST_CARD_FLAVOUR.into(),
                        action_id: "peek-blocked".into(),
                    },
                    window,
                    cx,
                );
            });
            shell.state.quick_search.open = true;
            cx.notify();
        });
    });
    platform.run_until_parked();
    assert_eq!(dispatched.borrow().len(), 2);
}
