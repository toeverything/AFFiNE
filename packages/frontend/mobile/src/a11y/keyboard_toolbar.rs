//! Accessibility nodes for the software keyboard toolbar, its built-in controls, and host actions.

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
    AccessibilityTree,
};
use playground::PlaygroundView;

use super::SafeAreaMetrics;
use crate::state::MobileAppState;

/// Stable prefix for every built-in keyboard toolbar strip button and docked tool panel tile.
pub(crate) const KEYBOARD_TOOLBAR_PREFIX: &str = "mobile.keyboard_toolbar.";

/// Whether built-in keyboard toolbar accessibility nodes are live and interactive for `doc_id`.
/// Shared by `measure_page_content`, `focus_editor_a11y_control`, and
/// `activate_keyboard_toolbar_a11y_control` so tree publication and action dispatch never diverge.
pub(crate) fn is_enabled_for_doc(state: &MobileAppState, doc_id: &str) -> bool {
    !state.active_sheet_isolates_background()
        && state.doc_by_id(doc_id).is_some_and(|doc| !doc.trashed)
        && !state.page_readonly(doc_id)
        && state.page_view_mode(doc_id) == crate::state::DocMode::Page
}

pub(super) fn insert_nodes(
    state: &MobileAppState,
    (left, width, viewport_height): (f32, f32, f32),
    safe: SafeAreaMetrics,
    rtl: bool,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    children: &mut Vec<String>,
) {
    let toolbar_y = (viewport_height
        - safe.keyboard.max(safe.bottom)
        - playground::overlays::KEYBOARD_TOOLBAR_HEIGHT)
        .max(safe.top);
    for (editor_slot, actions) in [
        (false, &state.contrib_keyboard_toolbar_a11y),
        (true, &state.contrib_editor_keyboard_a11y),
    ] {
        for (index, &(id, label)) in actions.iter().enumerate() {
            let inset = if editor_slot {
                5.0 + index as f32 * 46.0
            } else {
                8.0 + index as f32 * 48.0
            };
            let x = if rtl == editor_slot {
                (width - inset - 44.0).max(0.0)
            } else {
                inset
            };
            let y = if editor_slot {
                toolbar_y + 4.0
            } else {
                (toolbar_y - 48.0).max(safe.top)
            };
            nodes.insert(
                id.to_owned(),
                AccessibilityNode {
                    id: id.to_owned(),
                    role: AccessibilityRole::Button,
                    name: label.to_owned(),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: left + x,
                        y,
                        width: 44.0,
                        height: 44.0,
                    },
                    children: Vec::new(),
                },
            );
            children.push(id.to_owned());
        }
    }
}

/// Measures keyboard toolbar host-action and built-in nodes, returning the top edge of the
/// visible keyboard toolbar chrome (if any) so page blocks occluded below it can be clipped.
pub(super) fn measure_nodes(
    tree: &mut AccessibilityTree,
    editor: &PlaygroundView,
    enabled: bool,
    focused: Option<&str>,
) -> Option<f32> {
    for (index, action) in editor
        .overlays()
        .keyboard_toolbar_host_actions()
        .iter()
        .enumerate()
    {
        if let Some(node) = tree.nodes.get_mut(action.id)
            && let Some(bounds) = editor.keyboard_toolbar_host_action_bounds(index)
        {
            node.bounds = AccessibilityBounds {
                x: bounds.origin.x.into(),
                y: bounds.origin.y.into(),
                width: bounds.size.width.into(),
                height: bounds.size.height.into(),
            };
        }
    }

    let stale: Vec<String> = tree
        .nodes
        .keys()
        .filter(|id| id.starts_with(KEYBOARD_TOOLBAR_PREFIX))
        .cloned()
        .collect();
    for id in &stale {
        tree.nodes.remove(id);
    }
    if let Some(main) = tree.nodes.get_mut("app.main") {
        main.children
            .retain(|id| !id.starts_with(KEYBOARD_TOOLBAR_PREFIX));
    }

    if !enabled || !tree.nodes.contains_key("app.main") {
        return None;
    }

    let mut added = Vec::new();
    let mut focus_in_toolbar = false;
    for item in editor.keyboard_toolbar_a11y_items() {
        if item.rect.w <= 0.0 || item.rect.h <= 0.0 {
            continue;
        }
        let id = format!("{KEYBOARD_TOOLBAR_PREFIX}{}", item.id);
        let is_focused = focused == Some(id.as_str());
        focus_in_toolbar |= is_focused;
        tree.nodes.insert(
            id.clone(),
            AccessibilityNode {
                id: id.clone(),
                role: AccessibilityRole::Button,
                name: item.name,
                value: None,
                state: AccessibilityState {
                    disabled: item.disabled,
                    selected: item.selected,
                    expanded: item.expanded,
                    ..AccessibilityState::default()
                },
                focused: is_focused,
                bounds: AccessibilityBounds {
                    x: item.rect.x,
                    y: item.rect.y,
                    width: item.rect.w,
                    height: item.rect.h,
                },
                children: Vec::new(),
            },
        );
        added.push(id);
    }

    if let Some(main) = tree.nodes.get_mut("app.main") {
        main.children.extend(added);
        if focus_in_toolbar {
            main.focused = false;
        }
    }
    editor.keyboard_toolbar_top()
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use playground::overlays::{ActiveSelection, OverlayEvent};
    use ui::{Application, HeadlessPlatform, WindowInsets, WindowOptions, prelude::*, px};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        Locale, MobileA11yAction, MobileRoute, MobileShellView, register_mobile_fonts,
        seed_showcase_state, state::DocMode, validate_accessibility_tree,
    };

    struct KeyboardA11yHarness {
        platform: Rc<HeadlessPlatform>,
        app: ui::ApplicationHandle,
        window: ui::WindowHandle<MobileShellView>,
        block_id: String,
    }

    impl KeyboardA11yHarness {
        fn open(locale: Locale) -> Self {
            let mut state = seed_showcase_state(locale, ThemeMode::Light, "2026-12-25");
            let doc_id = state.active_workspace().docs()[0].id.clone();
            state.route = MobileRoute::Page(doc_id.clone());
            state.set_page_view_mode(&doc_id, DocMode::Page, 0.0);

            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let opened = Rc::new(RefCell::new(None));
            let slot = opened.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                register_mobile_fonts(cx).unwrap();
                let window = cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                });
                *slot.borrow_mut() = Some(window.unwrap());
            });
            let window = opened.borrow_mut().take().unwrap();
            let mut harness = Self {
                platform,
                app,
                window,
                block_id: String::new(),
            };
            harness.set_keyboard_inset(290.0);
            harness.pump();
            let block_id = harness.app.update(|cx| {
                harness.window.update(cx, |shell, window, cx| {
                    let editor = shell.page_editor_entity().expect("editor").clone();
                    let block_id = editor
                        .read(cx)
                        .shared_page_snapshot()
                        .expect("snapshot")
                        .root
                        .as_ref()
                        .expect("root")
                        .children[0]
                        .children[0]
                        .id
                        .clone();
                    editor.update(cx, |view, cx| {
                        view.dispatch_overlay(
                            OverlayEvent::SetSelection(Some(ActiveSelection::caret(&block_id, 0))),
                            window,
                            cx,
                        );
                    });
                    block_id
                })
            });
            harness.block_id = block_id.unwrap();
            harness.pump();
            harness
        }

        fn set_keyboard_inset(&self, height: f32) {
            let mut insets = WindowInsets::default();
            insets.ime.bottom = px(height);
            let _ = self.app.update(|cx| {
                let _ = self.window.update(cx, |shell, _, cx| {
                    shell.set_insets_override(Some(insets));
                    cx.notify();
                });
            });
        }

        fn pump(&self) {
            for _ in 0..3 {
                self.platform.windows()[0].request_frame();
                self.platform.run_until_parked();
            }
        }

        fn tree(&self) -> AccessibilityTree {
            let tree = self
                .app
                .update(|cx| {
                    self.window
                        .read_with(cx, |shell, _| shell.published_a11y_tree().clone())
                })
                .unwrap();
            assert!(
                validate_accessibility_tree(&tree).is_empty(),
                "tree errors: {:?}",
                validate_accessibility_tree(&tree)
            );
            tree
        }

        fn perform(&self, node_id: &str, action: MobileA11yAction) -> Option<bool> {
            let result = self
                .app
                .update(|cx| {
                    self.window.update(cx, |shell, window, cx| {
                        shell.perform_platform_a11y_action(node_id, action, window, cx)
                    })
                })
                .unwrap();
            self.pump();
            result
        }
    }

    #[test]
    fn keyboard_toolbar_a11y_publishes_buttons_states_panels_and_dispatches_actions() {
        let harness = KeyboardA11yHarness::open(Locale::En);
        let tree = harness.tree();

        // Main strip table: visible buttons have localized labels, 44x44 targets, and accurate disabled/expanded state.
        let expected_main = [
            (
                "mobile.keyboard_toolbar.more_panel",
                "More",
                false,
                Some(false),
            ),
            ("mobile.keyboard_toolbar.text_style", "Aa", false, None),
            ("mobile.keyboard_toolbar.undo", "Undo", true, None),
            ("mobile.keyboard_toolbar.redo", "Redo", true, None),
            ("mobile.keyboard_toolbar.dismiss", "Dismiss", false, None),
        ];
        for (id, label, disabled, expanded) in expected_main {
            let node = tree.node(id).unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(node.role, AccessibilityRole::Button, "{id}");
            assert_eq!(node.name, label, "{id}");
            assert_eq!(node.state.disabled, disabled, "{id} disabled");
            assert_eq!(node.state.expanded, expanded, "{id} expanded");
            assert_eq!(node.bounds.width, 44.0, "{id} width");
            assert_eq!(node.bounds.height, 44.0, "{id} height");
            assert!(
                node.bounds.y > 400.0 && node.bounds.y < 600.0,
                "{id} y={}",
                node.bounds.y
            );
        }
        // Horizontally scrolled-out button (`delete`) is omitted and cannot be activated.
        assert!(tree.node("mobile.keyboard_toolbar.delete").is_none());
        assert_eq!(
            harness.perform("mobile.keyboard_toolbar.delete", MobileA11yAction::Activate),
            Some(false)
        );
        // Disabled button (`undo`) refuses activation.
        assert_eq!(
            harness.perform("mobile.keyboard_toolbar.undo", MobileA11yAction::Activate),
            Some(false)
        );
        // Focus sets focused_a11y_id on the toolbar button.
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Focus
            ),
            Some(true)
        );
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.more_panel")
                .unwrap()
                .focused
        );

        // Activating `more_panel` opens the docked panel, marks `more_panel` selected + expanded, and publishes tiles.
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Activate
            ),
            Some(true)
        );
        let panel_tree = harness.tree();
        let more = panel_tree
            .node("mobile.keyboard_toolbar.more_panel")
            .unwrap();
        assert!(more.state.selected);
        assert_eq!(more.state.expanded, Some(true));
        let h1 = panel_tree
            .node("mobile.keyboard_toolbar.panel.basic.h1")
            .expect("H1 tile in More panel");
        assert_eq!(h1.name, "Heading 1");
        assert!(!h1.state.disabled);
        assert!(h1.bounds.y > more.bounds.y);

        // Activating a panel tile (`panel.basic.h1`) converts the block and closes the panel.
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.panel.basic.h1",
                MobileA11yAction::Activate
            ),
            Some(true)
        );
        let after_h1 = harness.tree();
        assert!(
            after_h1
                .node("mobile.keyboard_toolbar.panel.basic.h1")
                .is_none()
        );
        // Undo is now enabled after the heading edit!
        assert!(
            !after_h1
                .node("mobile.keyboard_toolbar.undo")
                .unwrap()
                .state
                .disabled
        );

        // Non-collapsed selection opens `Aa` sub-toolbar; activating `bold` toggles selected state.
        let block_id = harness.block_id.clone();
        let _ = harness.app.update(|cx| {
            let _ = harness.window.update(cx, |shell, window, cx| {
                let editor = shell.page_editor_entity().expect("editor").clone();
                editor.update(cx, |view, cx| {
                    view.dispatch_overlay(
                        OverlayEvent::SetSelection(Some(ActiveSelection {
                            block_id: block_id.clone(),
                            start_utf16: 0,
                            end_utf16: 4,
                        })),
                        window,
                        cx,
                    );
                });
            });
        });
        harness.pump();
        let aa_tree = harness.tree();
        assert!(aa_tree.node("mobile.keyboard_toolbar.back").is_some());
        assert!(
            !aa_tree
                .node("mobile.keyboard_toolbar.bold")
                .unwrap()
                .state
                .selected
        );
        assert_eq!(
            harness.perform("mobile.keyboard_toolbar.bold", MobileA11yAction::Activate),
            Some(true)
        );
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.bold")
                .unwrap()
                .state
                .selected
        );

        // Activating `back` returns to the main strip.
        assert_eq!(
            harness.perform("mobile.keyboard_toolbar.back", MobileA11yAction::Activate),
            Some(true)
        );
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.more_panel")
                .is_some()
        );

        // Scrolling horizontally exposes `delete` and hides `more_panel`.
        let _ = harness.app.update(|cx| {
            let _ = harness.window.update(cx, |shell, window, cx| {
                let editor = shell.page_editor_entity().expect("editor").clone();
                editor.update(cx, |view, cx| {
                    view.dispatch_overlay(OverlayEvent::KeyboardToolbarScroll(-400.0), window, cx);
                });
            });
        });
        harness.pump();
        let scrolled = harness.tree();
        assert!(
            scrolled
                .node("mobile.keyboard_toolbar.more_panel")
                .is_none()
        );
        assert!(scrolled.node("mobile.keyboard_toolbar.delete").is_some());
        assert!(scrolled.node("mobile.keyboard_toolbar.dismiss").is_some());

        // Activating `dismiss` asks the host to hide the software keyboard (`wants_software_keyboard == false`).
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.dismiss",
                MobileA11yAction::Activate
            ),
            Some(true)
        );
        let wants_kb_after_dismiss = harness
            .app
            .update(|cx| {
                harness.window.read_with(cx, |shell, cx| {
                    shell
                        .page_editor_entity()
                        .unwrap()
                        .read(cx)
                        .wants_software_keyboard()
                })
            })
            .unwrap();
        assert!(!wants_kb_after_dismiss);

        // Once the keyboard closes and selection ends, toolbar a11y nodes leave the tree.
        harness.set_keyboard_inset(0.0);
        let _ = harness.app.update(|cx| {
            let _ = harness.window.update(cx, |shell, window, cx| {
                let editor = shell.page_editor_entity().expect("editor").clone();
                editor.update(cx, |view, cx| {
                    view.dispatch_overlay(OverlayEvent::SetSelection(None), window, cx);
                });
            });
        });
        harness.pump();
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.dismiss")
                .is_none()
        );
    }

    #[test]
    fn keyboard_toolbar_a11y_mirrors_geometry_in_rtl_locale() {
        let harness = KeyboardA11yHarness::open(Locale::Ar);
        let tree = harness.tree();
        let more = tree
            .node("mobile.keyboard_toolbar.more_panel")
            .expect("more_panel");
        let dismiss = tree
            .node("mobile.keyboard_toolbar.dismiss")
            .expect("dismiss");
        assert!(
            more.bounds.x > dismiss.bounds.x,
            "RTL must place more_panel ({}) to the right of dismiss ({})",
            more.bounds.x,
            dismiss.bounds.x
        );
    }

    #[test]
    fn keyboard_toolbar_a11y_hides_in_edgeless_and_recovers_in_page_mode() {
        let harness = KeyboardA11yHarness::open(Locale::En);
        let doc_id = harness
            .app
            .update(|cx| {
                harness.window.update(cx, |shell, _, cx| {
                    let doc_id = shell.state.page_doc_id().expect("page doc").to_owned();
                    shell.state.settings.enable_mobile_edgeless_editing = false;
                    shell
                        .state
                        .set_page_view_mode(&doc_id, DocMode::Edgeless, 0.0);
                    cx.notify();
                    doc_id
                })
            })
            .unwrap();
        harness.pump();
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.more_panel")
                .is_none()
        );
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Focus
            ),
            Some(false)
        );
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Activate
            ),
            Some(false)
        );

        // Even with experimental mobile Edgeless editing enabled, the keyboard toolbar is
        // Page-mode-only (`PlaygroundView::sync_keyboard_toolbar_visible`), so no toolbar AX nodes
        // are published or dispatchable in Edgeless mode.
        let _ = harness.app.update(|cx| {
            let _ = harness.window.update(cx, |shell, _, cx| {
                shell.state.settings.enable_mobile_edgeless_editing = true;
                cx.notify();
            });
        });
        harness.pump();
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.more_panel")
                .is_none()
        );
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Activate
            ),
            Some(false)
        );

        // Returning to Page mode restores the toolbar nodes and Focus/Activate dispatch.
        let block_id = harness.block_id.clone();
        let _ = harness.app.update(|cx| {
            let _ = harness.window.update(cx, |shell, _, cx| {
                shell.state.set_page_view_mode(&doc_id, DocMode::Page, 0.0);
                cx.notify();
            });
        });
        harness.pump();
        let _ = harness.app.update(|cx| {
            let _ = harness.window.update(cx, |shell, window, cx| {
                let editor = shell.page_editor_entity().expect("editor").clone();
                editor.update(cx, |view, cx| {
                    view.dispatch_overlay(
                        OverlayEvent::SetSelection(Some(ActiveSelection::caret(&block_id, 0))),
                        window,
                        cx,
                    );
                });
            });
        });
        harness.pump();
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.more_panel")
                .is_some()
        );
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Focus
            ),
            Some(true)
        );
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.more_panel")
                .unwrap()
                .focused
        );
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Activate
            ),
            Some(true)
        );
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.panel.basic.h1")
                .is_some()
        );
    }

    #[test]
    fn keyboard_toolbar_a11y_suppresses_under_bottom_dock_and_recovers_on_close() {
        let harness = KeyboardA11yHarness::open(Locale::En);
        let _ = harness.app.update(|cx| {
            let _ = harness.window.update(cx, |shell, _, cx| {
                let doc_id = shell.state.page_doc_id().map(str::to_owned);
                shell.state.open_contributed_sheet(
                    crate::contributions::ContributedPresentation::BottomDock {
                        captures_input: false,
                    },
                    doc_id,
                    false,
                    0.0,
                );
                cx.notify();
            });
        });
        harness.pump();
        // `shell_render` suppresses the keyboard toolbar while a BottomDock is open so both never
        // compete for the bottom edge; no stale toolbar AX nodes may remain published or active.
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.more_panel")
                .is_none()
        );
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Focus
            ),
            Some(false)
        );
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Activate
            ),
            Some(false)
        );

        // Closing the dock restores toolbar publication and Focus/Activate.
        let _ = harness.app.update(|cx| {
            let _ = harness.window.update(cx, |shell, _, cx| {
                shell.state.close_contributed_sheet(false, 0.0);
                cx.notify();
            });
        });
        harness.pump();
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.more_panel")
                .is_some()
        );
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Focus
            ),
            Some(true)
        );
        assert_eq!(
            harness.perform(
                "mobile.keyboard_toolbar.more_panel",
                MobileA11yAction::Activate
            ),
            Some(true)
        );
        assert!(
            harness
                .tree()
                .node("mobile.keyboard_toolbar.panel.basic.h1")
                .is_some()
        );
    }

    #[test]
    fn surface_ref_block_is_measured_in_a11y_tree_and_removed_after_undo() {
        use blocksuite_playground_doc::schema::BlockSpec;

        let harness = KeyboardA11yHarness::open(Locale::En);
        // Hide the software keyboard so the full page canvas is visible without toolbar clipping.
        harness.set_keyboard_inset(0.0);

        let inserted_id = harness
            .app
            .update(|cx| {
                harness.window.update(cx, |shell, _, cx| {
                    let doc_id = shell.state.page_doc_id().expect("page doc").to_owned();
                    let editor = shell.page_editor_entity().expect("editor").clone();
                    editor.update(cx, |view, cx| {
                        view.edit_document(cx, |doc_state| {
                            let page = doc_state.workspace.page_mut(&doc_id).expect("active page");
                            let snap = page.read_page_snapshot().expect("snapshot");
                            let root = snap.root.as_ref().expect("root");
                            let surface_id = match root
                                .children
                                .iter()
                                .find(|c| c.flavour == "affine:surface")
                                .map(|c| c.id.clone())
                            {
                                Some(id) => id,
                                None => {
                                    page.add_block(
                                        "surface-a11y",
                                        BlockSpec::Surface,
                                        Some(&root.id),
                                        None,
                                        500,
                                    )
                                    .expect("add surface");
                                    "surface-a11y".to_owned()
                                }
                            };
                            let note_id = root
                                .children
                                .iter()
                                .find(|c| c.flavour == "affine:note")
                                .map(|c| c.id.clone())
                                .expect("note");
                            page.add_block(
                                "frame-a11y",
                                BlockSpec::Frame {
                                    title: "Roadmap Frame".into(),
                                    xywh: Some("[0,0,400,300]".into()),
                                    presentation_index: None,
                                },
                                Some(&surface_id),
                                None,
                                1_000,
                            )
                            .expect("add frame");
                            page.add_block(
                                "sref-a11y",
                                BlockSpec::SurfaceRef {
                                    reference: "frame-a11y".into(),
                                    ref_flavour: "affine:frame".into(),
                                    caption: String::new(),
                                },
                                Some(&note_id),
                                None,
                                2_000,
                            )
                            .expect("add surface-ref");
                        });
                    });
                    "sref-a11y".to_owned()
                })
            })
            .unwrap();
        harness.pump();

        let node_id = format!("mobile.page.block.{inserted_id}");
        let tree = harness.tree();
        let node = tree
            .node(&node_id)
            .expect("inserted SurfaceRef must appear in measured page accessibility tree");
        assert_eq!(node.role, AccessibilityRole::Region);
        assert_eq!(node.value.as_deref(), Some("affine:frame"));
        assert_eq!(node.name, "Roadmap Frame");
        assert!(
            node.bounds.width > 0.0 && node.bounds.height > 0.0,
            "SurfaceRef node must have real measured screen bounds: {:?}",
            node.bounds
        );

        // Undo removes the SurfaceRef block from the CRDT and the measured accessibility tree.
        let _ = harness.app.update(|cx| {
            let _ = harness.window.update(cx, |shell, _, cx| {
                let doc_id = shell.state.page_doc_id().expect("page doc").to_owned();
                let editor = shell.page_editor_entity().expect("editor").clone();
                editor.update(cx, |view, cx| {
                    view.edit_document(cx, |doc_state| {
                        let page = doc_state.workspace.page_mut(&doc_id).expect("active page");
                        let _ = page.undo();
                    });
                });
            });
        });
        harness.pump();
        assert!(
            harness.tree().node(&node_id).is_none(),
            "undone SurfaceRef must be removed from the accessibility tree"
        );
    }
}
